use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result};
use async_trait::async_trait;
use bip0039::{English, Mnemonic};
use rand_chacha::ChaCha20Rng;
use rusqlite::{Connection as SqliteConnection, OpenFlags, params};
use secrecy08::Secret;
use tokio::sync::{mpsc, oneshot};
use zcash_client_backend::{
    data_api::{
        AccountBirthday, WalletRead, WalletWrite,
        chain::{BlockCache, BlockSource, error::Error as ChainError},
        scanning::ScanRange,
        wallet::ConfirmationsPolicy,
    },
    proto::{
        compact_formats::CompactBlock,
        service::{BlockId, Empty, TreeState, compact_tx_streamer_client::CompactTxStreamerClient},
    },
    sync,
    util::SystemClock,
};
use zcash_client_sqlite::{AccountUuid, WalletDb, wallet::init::init_wallet_db};
use zcash_keys::{address::Address, keys::UnifiedAddressRequest};
use zcash_protocol::{
    TxId,
    consensus::{BlockHeight, Network},
};
use zip32::DiversifierIndex;

use super::{BlockchainInfo, ReceivedNote, WalletBalanceInfo, ZATOSHI_PER_ZEC, ZcashClient};

type ZcashWalletDb = WalletDb<SqliteConnection, Network, SystemClock, ChaCha20Rng>;

const WALLET_DB_FILE: &str = "wallet.sqlite";
const SYNC_BATCH_SIZE: u32 = 1000;
const INDEXER_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const INDEXER_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

const SCAN_NOTES_SQL: &str = "
SELECT o.txid, o.to_address, o.value, o.tx_mined_height
FROM v_tx_outputs o
LEFT JOIN (
    SELECT txid, MAX(block_time) AS block_time
    FROM v_transactions
    GROUP BY txid
) v ON v.txid = o.txid
WHERE o.to_account_uuid IS NOT NULL
  AND o.is_change = 0
  AND o.to_address IS NOT NULL
  AND (v.block_time IS NULL OR v.block_time >= ?1)
ORDER BY COALESCE(v.block_time, 9223372036854775807), o.txid, o.output_pool, o.output_index
";

#[derive(Debug, thiserror::Error)]
enum BlockCacheError {
    #[error("block cache lock poisoned")]
    Poisoned,
    #[error("invalid block height {0}")]
    InvalidHeight(u64),
}

struct MemoryBlockCache {
    blocks: Mutex<BTreeMap<BlockHeight, CompactBlock>>,
}

impl MemoryBlockCache {
    fn new() -> Self {
        Self {
            blocks: Mutex::new(BTreeMap::new()),
        }
    }
}

#[async_trait]
impl BlockCache for MemoryBlockCache {
    fn get_tip_height(
        &self,
        range: Option<&ScanRange>,
    ) -> Result<Option<BlockHeight>, BlockCacheError> {
        let blocks = self.blocks.lock().map_err(|_| BlockCacheError::Poisoned)?;
        let found = blocks
            .keys()
            .rfind(|height| range.is_none_or(|range| range.block_range().contains(height)))
            .copied();
        Ok(found)
    }

    async fn read(&self, range: &ScanRange) -> Result<Vec<CompactBlock>, BlockCacheError> {
        let blocks = self.blocks.lock().map_err(|_| BlockCacheError::Poisoned)?;
        Ok(blocks
            .range(range.block_range().clone())
            .map(|(_, block)| block.clone())
            .collect())
    }

    async fn insert(&self, compact_blocks: Vec<CompactBlock>) -> Result<(), BlockCacheError> {
        let mut blocks = self.blocks.lock().map_err(|_| BlockCacheError::Poisoned)?;
        for block in compact_blocks {
            let height = u32::try_from(block.height)
                .map(BlockHeight::from)
                .map_err(|_| BlockCacheError::InvalidHeight(block.height))?;
            blocks.insert(height, block);
        }
        Ok(())
    }

    async fn delete(&self, range: ScanRange) -> Result<(), BlockCacheError> {
        let mut blocks = self.blocks.lock().map_err(|_| BlockCacheError::Poisoned)?;
        blocks.retain(|height, _| !range.block_range().contains(height));
        Ok(())
    }
}

impl BlockSource for MemoryBlockCache {
    type Error = BlockCacheError;

    fn with_blocks<F, WalletErrT>(
        &self,
        from_height: Option<BlockHeight>,
        limit: Option<usize>,
        mut with_block: F,
    ) -> Result<(), ChainError<WalletErrT, Self::Error>>
    where
        F: FnMut(CompactBlock) -> Result<(), ChainError<WalletErrT, Self::Error>>,
    {
        let blocks = self
            .blocks
            .lock()
            .map_err(|_| ChainError::BlockSource(BlockCacheError::Poisoned))?;
        let start = from_height.unwrap_or_else(|| BlockHeight::from_u32(0));
        let max = limit.unwrap_or(usize::MAX);
        for block in blocks.range(start..).map(|(_, block)| block).take(max) {
            with_block(block.clone())?;
        }
        Ok(())
    }
}

struct RetryPolicy {
    max_retries: u8,
    delay: Duration,
}

impl RetryPolicy {
    fn new(max_retries: u8, delay_ms: u64) -> Self {
        Self {
            max_retries,
            delay: Duration::from_millis(delay_ms),
        }
    }
}

struct WorkerConfig {
    indexer_uri: String,
    wallet_dir: PathBuf,
    seed_file: PathBuf,
    network: crate::config::ZcashNetwork,
    wallet_birthday: u32,
    retry_policy: RetryPolicy,
    bootstrapping: bool,
}

enum WalletCommand {
    Sync(oneshot::Sender<Result<()>>),
    SaveWallet(oneshot::Sender<Result<()>>),
    BlockchainInfo(oneshot::Sender<Result<BlockchainInfo>>),
    GenerateTransparentAddress(oneshot::Sender<Result<String>>),
    GenerateShieldedAddress(oneshot::Sender<Result<String>>),
    ScanPayments {
        since_timestamp: u32,
        reply: oneshot::Sender<Result<Vec<ReceivedNote>>>,
    },
    WalletBalance(oneshot::Sender<Result<WalletBalanceInfo>>),
    HealthCheck(oneshot::Sender<Result<()>>),
    ShieldedAddressCount(oneshot::Sender<Result<u32>>),
    ListShieldedAddresses(oneshot::Sender<Result<Vec<String>>>),
}

pub struct LibrustzcashClient {
    sender: mpsc::UnboundedSender<WalletCommand>,
}

impl LibrustzcashClient {
    pub async fn new(
        indexer_uri: &str,
        wallet_dir: &str,
        seed_file: &str,
        network: crate::config::ZcashNetwork,
        wallet_birthday: u32,
        sync_retries: u8,
        sync_retry_delay_ms: u64,
    ) -> Result<Self> {
        Self::start(WorkerConfig {
            indexer_uri: indexer_uri.to_owned(),
            wallet_dir: PathBuf::from(wallet_dir),
            seed_file: PathBuf::from(seed_file),
            network,
            wallet_birthday,
            retry_policy: RetryPolicy::new(sync_retries, sync_retry_delay_ms),
            bootstrapping: false,
        })
        .await
    }

    pub async fn bootstrap(
        indexer_uri: &str,
        wallet_dir: &str,
        seed_file: &str,
        network: crate::config::ZcashNetwork,
        wallet_birthday: u32,
        sync_retries: u8,
        sync_retry_delay_ms: u64,
    ) -> Result<Self> {
        Self::start(WorkerConfig {
            indexer_uri: indexer_uri.to_owned(),
            wallet_dir: PathBuf::from(wallet_dir),
            seed_file: PathBuf::from(seed_file),
            network,
            wallet_birthday,
            retry_policy: RetryPolicy::new(sync_retries, sync_retry_delay_ms),
            bootstrapping: true,
        })
        .await
    }

    async fn start(worker_config: WorkerConfig) -> Result<Self> {
        let (init_tx, init_rx) = oneshot::channel();
        let (sender, receiver) = mpsc::unbounded_channel();

        std::thread::Builder::new()
            .name(String::from("librustzcash-wallet"))
            .spawn(move || {
                let result = run_worker(worker_config, receiver, init_tx);
                if let Err(error) = result {
                    tracing::error!(error = %error, "librustzcash wallet worker exited");
                }
            })
            .context("failed to spawn librustzcash wallet worker")?;

        let _initial_tip = init_rx
            .await
            .context("librustzcash wallet worker stopped during initialization")??;

        Ok(Self { sender })
    }

    async fn request<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T>>) -> WalletCommand,
    ) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.sender
            .send(make(tx))
            .map_err(|_| anyhow::anyhow!("librustzcash wallet worker is unavailable"))?;
        rx.await
            .map_err(|_| anyhow::anyhow!("librustzcash wallet worker stopped"))?
    }
}

impl LibrustzcashClient {
    pub async fn shielded_address_count(&self) -> Result<u32> {
        self.request(WalletCommand::ShieldedAddressCount).await
    }

    pub async fn list_shielded_addresses(&self) -> Result<Vec<String>> {
        self.request(WalletCommand::ListShieldedAddresses).await
    }
}

fn run_worker(
    config: WorkerConfig,
    receiver: mpsc::UnboundedReceiver<WalletCommand>,
    init_tx: oneshot::Sender<Result<u64>>,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("failed to build librustzcash wallet runtime")?;

    runtime.block_on(async move {
        match WalletWorker::open(config).await {
            Ok((mut worker, initial_tip)) => {
                if init_tx.send(Ok(initial_tip)).is_err() {
                    return Ok(());
                }
                worker.run(receiver).await;
                Ok(())
            }
            Err(error) => {
                let _ = init_tx.send(Err(error));
                Ok(())
            }
        }
    })
}

struct WalletWorker {
    db: ZcashWalletDb,
    db_path: PathBuf,
    network: Network,
    indexer_uri: String,
    account_id: AccountUuid,
    next_address_index: u32,
    retry_policy: RetryPolicy,
}

impl WalletWorker {
    async fn open(config: WorkerConfig) -> Result<(Self, u64)> {
        let network = to_zcash_network(&config.network);
        let wallet_dir = config.wallet_dir.join(network_name(network));
        let existed = wallet_dir.exists();
        if !config.bootstrapping && !existed {
            anyhow::bail!(
                "librustzcash wallet directory {} does not exist; run wallet bootstrap first",
                wallet_dir.display()
            );
        }
        std::fs::create_dir_all(&wallet_dir).with_context(|| {
            format!(
                "failed to create librustzcash wallet directory {}",
                wallet_dir.display()
            )
        })?;
        if !existed {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(&wallet_dir, std::fs::Permissions::from_mode(0o700));
            }
        }

        let db_path = wallet_dir.join(WALLET_DB_FILE);
        if !config.bootstrapping && !db_path.exists() {
            anyhow::bail!(
                "librustzcash wallet database {} does not exist; run wallet bootstrap first",
                db_path.display()
            );
        }
        let seed_bytes = read_seed(&config.seed_file)?;
        let rng: ChaCha20Rng = rand::make_rng();
        let mut db =
            ZcashWalletDb::for_path(&db_path, network, SystemClock, rng).map_err(|error| {
                anyhow::anyhow!("failed to open librustzcash wallet database: {error}")
            })?;
        init_wallet_db(&mut db, Some(Secret::new(seed_bytes.to_vec()))).map_err(|error| {
            anyhow::anyhow!("failed to initialize librustzcash wallet database: {error:?}")
        })?;

        let account_ids = db
            .get_account_ids()
            .map_err(|error| anyhow::anyhow!("failed to list librustzcash accounts: {error}"))?;
        let account_id = match account_ids.first().copied() {
            Some(account_id) => account_id,
            None => {
                if !config.bootstrapping {
                    anyhow::bail!(
                        "librustzcash wallet database {} has no account; run wallet bootstrap first",
                        db_path.display()
                    );
                }
                let birthday =
                    fetch_account_birthday(&config.indexer_uri, network, config.wallet_birthday)
                        .await?;
                let seed = Secret::new(seed_bytes.to_vec());
                let (account_id, _usk) = db
                    .create_account("Zutility", &seed, &birthday, None)
                    .map_err(|error| {
                        anyhow::anyhow!("failed to create librustzcash account: {error}")
                    })?;
                account_id
            }
        };

        if config.bootstrapping && count_shielded_addresses(&db, account_id)? == 0 {
            clear_wallet_addresses(&db_path)?;
        }

        let bootstrapping = config.bootstrapping;
        let next_address_index = count_wallet_addresses(&db, account_id)?;
        let mut worker = Self {
            db,
            db_path,
            network,
            indexer_uri: config.indexer_uri,
            account_id,
            next_address_index,
            retry_policy: config.retry_policy,
        };
        let tip = if bootstrapping {
            update_chain_tip_from_indexer(&mut worker.db, worker.network, &worker.indexer_uri)
                .await?
        } else {
            worker.sync_with_retry().await?;
            worker.chain_height()?
        };
        Ok((worker, tip))
    }

    async fn run(&mut self, mut receiver: mpsc::UnboundedReceiver<WalletCommand>) {
        while let Some(command) = receiver.recv().await {
            match command {
                WalletCommand::Sync(reply) => {
                    let _ = reply.send(self.sync_with_retry().await);
                }
                WalletCommand::SaveWallet(reply) => {
                    let _ = reply.send(Ok(()));
                }
                WalletCommand::BlockchainInfo(reply) => {
                    let _ = reply.send(self.get_blockchain_info().await);
                }
                WalletCommand::GenerateTransparentAddress(reply) => {
                    let _ = reply.send(self.generate_transparent_address());
                }
                WalletCommand::GenerateShieldedAddress(reply) => {
                    let _ = reply.send(self.generate_shielded_address());
                }
                WalletCommand::ScanPayments {
                    since_timestamp,
                    reply,
                } => {
                    let _ = reply.send(self.scan_payments(since_timestamp).await);
                }
                WalletCommand::WalletBalance(reply) => {
                    let _ = reply.send(self.get_wallet_balance());
                }
                WalletCommand::HealthCheck(reply) => {
                    let _ = reply.send(self.health_check().await);
                }
                WalletCommand::ShieldedAddressCount(reply) => {
                    let _ = reply.send(count_shielded_addresses(&self.db, self.account_id));
                }
                WalletCommand::ListShieldedAddresses(reply) => {
                    let _ = reply.send(self.list_shielded_addresses());
                }
            }
        }
    }

    fn chain_height(&self) -> Result<u64> {
        self.db
            .chain_height()
            .map_err(|error| anyhow::anyhow!("failed to read wallet chain height: {error}"))
            .map(|height| height.map(u64::from).unwrap_or(0))
    }

    async fn sync_with_retry(&mut self) -> Result<()> {
        let mut last_error = None;
        for attempt in 0..=self.retry_policy.max_retries {
            match sync_once(&mut self.db, self.network, &self.indexer_uri).await {
                Ok(()) => return Ok(()),
                Err(error) => {
                    let is_last = attempt == self.retry_policy.max_retries;
                    if is_last {
                        last_error = Some(error);
                    } else {
                        tracing::warn!(
                            attempt,
                            max_retries = self.retry_policy.max_retries,
                            delay_ms = self.retry_policy.delay.as_millis(),
                            error = %error,
                            "librustzcash sync failed, retrying"
                        );
                        tokio::time::sleep(self.retry_policy.delay).await;
                    }
                }
            }
        }
        Err(last_error
            .unwrap_or_else(|| anyhow::anyhow!("librustzcash sync failed without explicit error")))
    }

    async fn get_blockchain_info(&self) -> Result<BlockchainInfo> {
        let info = fetch_lightd_info(&self.indexer_uri).await?;
        let blocks = info.block_height;
        Ok(BlockchainInfo {
            chain: info.chain_name,
            blocks,
            headers: blocks,
            verification_progress: if blocks > 0 { 1.0 } else { 0.0 },
        })
    }

    fn generate_transparent_address(&mut self) -> Result<String> {
        let address = generate_transparent_address_for(
            &mut self.db,
            self.account_id,
            self.network,
            self.next_address_index,
        )?;
        self.next_address_index = self
            .next_address_index
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("librustzcash address index overflow"))?;
        Ok(address)
    }

    fn generate_shielded_address(&mut self) -> Result<String> {
        let address = generate_shielded_address_at(
            &mut self.db,
            self.account_id,
            self.network,
            self.next_address_index,
        )?;
        self.next_address_index = self
            .next_address_index
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("librustzcash shielded address index overflow"))?;
        Ok(address)
    }

    async fn scan_payments(&self, since_timestamp: u32) -> Result<Vec<ReceivedNote>> {
        let chain_tip = self.chain_height()?;
        scan_notes_from_path(&self.db_path, since_timestamp, chain_tip)
    }

    fn get_wallet_balance(&self) -> Result<WalletBalanceInfo> {
        wallet_balance_for(&self.db, self.account_id)
    }

    async fn health_check(&self) -> Result<()> {
        let info = self.get_blockchain_info().await?;
        if info.blocks > 0 {
            tracing::debug!(chain_tip = info.blocks, "librustzcash health check passed");
            Ok(())
        } else {
            anyhow::bail!("librustzcash health check failed, indexer returned no block height")
        }
    }

    fn list_shielded_addresses(&self) -> Result<Vec<String>> {
        let addresses = self
            .db
            .list_addresses(self.account_id)
            .map_err(|error| anyhow::anyhow!("failed to list wallet addresses: {error}"))?;
        let mut result = addresses
            .iter()
            .filter_map(|info| match info.address() {
                Address::Unified(unified)
                    if unified.orchard().is_some()
                        && unified.sapling().is_none()
                        && unified.transparent().is_none() =>
                {
                    Some(unified.encode(&self.network))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        result.sort();
        Ok(result)
    }
}

#[async_trait]
impl ZcashClient for LibrustzcashClient {
    async fn sync(&self) -> Result<()> {
        self.request(WalletCommand::Sync).await
    }

    async fn save_wallet(&self) -> Result<()> {
        self.request(WalletCommand::SaveWallet).await
    }

    async fn get_blockchain_info(&self) -> Result<BlockchainInfo> {
        self.request(WalletCommand::BlockchainInfo).await
    }

    async fn generate_transparent_address(&self) -> Result<String> {
        self.request(WalletCommand::GenerateTransparentAddress)
            .await
    }

    async fn generate_shielded_address(&self) -> Result<String> {
        self.request(WalletCommand::GenerateShieldedAddress).await
    }

    async fn scan_payments(&self, since_timestamp: u32) -> Result<Vec<ReceivedNote>> {
        self.request(|reply| WalletCommand::ScanPayments {
            since_timestamp,
            reply,
        })
        .await
    }

    async fn get_wallet_balance(&self) -> Result<WalletBalanceInfo> {
        self.request(WalletCommand::WalletBalance).await
    }

    async fn health_check(&self) -> Result<()> {
        self.request(WalletCommand::HealthCheck).await
    }
}

fn to_zcash_network(network: &crate::config::ZcashNetwork) -> Network {
    match network {
        crate::config::ZcashNetwork::Mainnet => Network::MainNetwork,
        crate::config::ZcashNetwork::Testnet => Network::TestNetwork,
    }
}

fn network_name(network: Network) -> &'static str {
    match network {
        Network::MainNetwork => "mainnet",
        Network::TestNetwork => "testnet",
    }
}

fn expected_chain(network: Network) -> &'static str {
    match network {
        Network::MainNetwork => "main",
        Network::TestNetwork => "test",
    }
}

fn read_seed(path: &Path) -> Result<[u8; 64]> {
    let contents = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read wallet seed file {}", path.display()))?;
    let mnemonic = Mnemonic::<English>::from_phrase(contents.trim())
        .map_err(|_| anyhow::anyhow!("invalid wallet seed phrase in {}", path.display()))?;
    Ok(mnemonic.to_seed(""))
}

fn count_shielded_addresses(db: &ZcashWalletDb, account_id: AccountUuid) -> Result<u32> {
    let addresses = db
        .list_addresses(account_id)
        .map_err(|error| anyhow::anyhow!("failed to list wallet addresses: {error}"))?;
    let count = addresses
        .iter()
        .filter(|info| match info.address() {
            Address::Unified(unified) => {
                unified.orchard().is_some()
                    && unified.sapling().is_none()
                    && unified.transparent().is_none()
            }
            _ => false,
        })
        .count();
    u32::try_from(count).context("wallet address count exceeds supported index range")
}

fn count_wallet_addresses(db: &ZcashWalletDb, account_id: AccountUuid) -> Result<u32> {
    let addresses = db
        .list_addresses(account_id)
        .map_err(|error| anyhow::anyhow!("failed to list wallet addresses: {error}"))?;
    u32::try_from(addresses.len()).context("wallet address count exceeds supported index range")
}

fn clear_wallet_addresses(db_path: &Path) -> Result<()> {
    let conn = SqliteConnection::open(db_path).with_context(|| {
        format!(
            "failed to open wallet database {} for initialization",
            db_path.display()
        )
    })?;
    conn.busy_timeout(Duration::from_secs(5))
        .context("failed to set wallet initialization timeout")?;
    conn.execute("DELETE FROM addresses", [])
        .context("failed to clear freshly generated wallet addresses")?;
    Ok(())
}

fn wallet_balance_for(db: &ZcashWalletDb, account_id: AccountUuid) -> Result<WalletBalanceInfo> {
    let snapshot = db
        .get_wallet_snapshot(ConfirmationsPolicy::default())
        .map_err(|error| anyhow::anyhow!("librustzcash wallet snapshot failed: {error}"))?
        .ok_or_else(|| anyhow::anyhow!("librustzcash wallet snapshot is unavailable"))?;
    let balance = snapshot
        .account_balances()
        .get(&account_id)
        .copied()
        .ok_or_else(|| anyhow::anyhow!("librustzcash account balance is unavailable"))?;

    let transparent_zats = checked_add_zats(&[
        balance.unshielded_regular_balance().total().into_u64(),
        balance.unshielded_coinbase_balance().total().into_u64(),
        balance.pq_balance().total().into_u64(),
    ])?;
    let shielded_zats = checked_add_zats(&[
        balance.sapling_balance().total().into_u64(),
        balance.orchard_balance().total().into_u64(),
        balance.ironwood_balance().total().into_u64(),
    ])?;
    let total_zats = checked_add_zats(&[transparent_zats, shielded_zats])?;

    Ok(WalletBalanceInfo {
        transparent: zatoshis_to_zec_string(transparent_zats),
        shielded: zatoshis_to_zec_string(shielded_zats),
        total: zatoshis_to_zec_string(total_zats),
    })
}

fn generate_transparent_address_for(
    db: &mut ZcashWalletDb,
    account_id: AccountUuid,
    network: Network,
    address_index: u32,
) -> Result<String> {
    let index = DiversifierIndex::from(address_index);
    let unified_address = db
        .get_address_for_index(account_id, index, UnifiedAddressRequest::TRANSPARENT_ONLY)
        .map_err(|error| {
            anyhow::anyhow!("librustzcash transparent address generation failed: {error}")
        })?
        .ok_or_else(|| {
            anyhow::anyhow!("librustzcash returned no transparent address at index {address_index}")
        })?;
    let legacy = unified_address
        .transparent()
        .and_then(|receiver| receiver.legacy())
        .copied()
        .ok_or_else(|| {
            anyhow::anyhow!("librustzcash returned an address without a transparent receiver")
        })?;
    Ok(Address::Transparent(legacy).encode(&network))
}

fn generate_shielded_address_at(
    db: &mut ZcashWalletDb,
    account_id: AccountUuid,
    network: Network,
    address_index: u32,
) -> Result<String> {
    let index = DiversifierIndex::from(address_index);
    let unified_address = db
        .get_address_for_index(account_id, index, UnifiedAddressRequest::ORCHARD)
        .map_err(|error| {
            anyhow::anyhow!("librustzcash shielded address generation failed: {error}")
        })?
        .ok_or_else(|| {
            anyhow::anyhow!("librustzcash returned no shielded address at index {address_index}")
        })?;
    Ok(unified_address.encode(&network))
}

fn checked_add_zats(values: &[u64]) -> Result<u64> {
    values.iter().try_fold(0u64, |total, value| {
        total
            .checked_add(*value)
            .ok_or_else(|| anyhow::anyhow!("wallet balance overflow"))
    })
}

fn zatoshis_to_zec_string(zats: u64) -> String {
    (rust_decimal::Decimal::from(zats) / rust_decimal::Decimal::from(ZATOSHI_PER_ZEC))
        .round_dp(8)
        .to_string()
}

async fn connect_indexer(
    indexer_uri: &str,
) -> Result<CompactTxStreamerClient<tonic::transport::Channel>> {
    let endpoint = tonic::transport::Endpoint::from_shared(indexer_uri.to_owned())
        .with_context(|| format!("invalid indexer URI {indexer_uri}"))?
        .connect_timeout(INDEXER_CONNECT_TIMEOUT)
        .timeout(INDEXER_REQUEST_TIMEOUT);
    let channel = endpoint
        .connect()
        .await
        .with_context(|| format!("failed to connect to indexer {indexer_uri}"))?;
    Ok(CompactTxStreamerClient::new(channel))
}

async fn fetch_lightd_info(
    indexer_uri: &str,
) -> Result<zcash_client_backend::proto::service::LightdInfo> {
    let mut client = connect_indexer(indexer_uri).await?;
    client
        .get_lightd_info(Empty {})
        .await
        .map(|response| response.into_inner())
        .context("failed to read indexer lightwalletd info")
}

async fn update_chain_tip_from_indexer(
    db: &mut ZcashWalletDb,
    network: Network,
    indexer_uri: &str,
) -> Result<u64> {
    let info = fetch_lightd_info(indexer_uri).await?;
    if info.chain_name != expected_chain(network) {
        anyhow::bail!(
            "indexer reports chain '{}' but '{}' was expected",
            info.chain_name,
            expected_chain(network)
        );
    }
    let height = BlockHeight::try_from(info.block_height).map_err(|_| {
        anyhow::anyhow!(
            "indexer returned an invalid block height {}",
            info.block_height
        )
    })?;
    db.update_chain_tip(height)
        .map_err(|error| anyhow::anyhow!("failed to update wallet chain tip: {error}"))?;
    Ok(info.block_height)
}

async fn fetch_account_birthday(
    indexer_uri: &str,
    network: Network,
    wallet_birthday: u32,
) -> Result<AccountBirthday> {
    if wallet_birthday == 0 {
        anyhow::bail!("ZCASH_WALLET_BIRTHDAY must be greater than 0");
    }
    let prior_height = wallet_birthday - 1;
    let tree_state = fetch_tree_state(indexer_uri, prior_height).await?;
    if !tree_state.network.is_empty() && tree_state.network != expected_chain(network) {
        anyhow::bail!(
            "indexer birthday tree state is for chain '{}' but '{}' was expected",
            tree_state.network,
            expected_chain(network)
        );
    }
    let birthday =
        AccountBirthday::from_treestate(tree_state, None).context("invalid birthday tree state")?;
    if birthday.height() != BlockHeight::from_u32(wallet_birthday) {
        anyhow::bail!(
            "birthday tree state yielded height {} instead of {}",
            birthday.height(),
            wallet_birthday
        );
    }
    Ok(birthday)
}

async fn fetch_tree_state(indexer_uri: &str, height: u32) -> Result<TreeState> {
    let mut client = connect_indexer(indexer_uri).await?;
    client
        .get_tree_state(BlockId {
            height: u64::from(height),
            hash: Vec::new(),
        })
        .await
        .map(|response| response.into_inner())
        .with_context(|| format!("failed to fetch tree state at height {height}"))
}

async fn sync_once(db: &mut ZcashWalletDb, network: Network, indexer_uri: &str) -> Result<()> {
    let mut client = connect_indexer(indexer_uri).await?;
    let info = client
        .get_lightd_info(Empty {})
        .await
        .context("failed to read indexer lightwalletd info")?
        .into_inner();
    if info.chain_name != expected_chain(network) {
        anyhow::bail!(
            "indexer reports chain '{}' but '{}' was expected",
            info.chain_name,
            expected_chain(network)
        );
    }
    let cache = MemoryBlockCache::new();
    sync::run(&mut client, &network, &cache, db, SYNC_BATCH_SIZE)
        .await
        .map_err(|error| anyhow::anyhow!("librustzcash sync failed: {error}"))
}

fn scan_notes_from_path(
    db_path: &Path,
    since_timestamp: u32,
    chain_tip: u64,
) -> Result<Vec<ReceivedNote>> {
    let conn = SqliteConnection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| {
        format!(
            "failed to open wallet database {} for reading",
            db_path.display()
        )
    })?;
    conn.busy_timeout(Duration::from_secs(5))
        .context("failed to set wallet read timeout")?;
    scan_notes_from_connection(&conn, since_timestamp, chain_tip)
}

fn scan_notes_from_connection(
    conn: &SqliteConnection,
    since_timestamp: u32,
    chain_tip: u64,
) -> Result<Vec<ReceivedNote>> {
    let mut stmt = conn
        .prepare(SCAN_NOTES_SQL)
        .context("failed to prepare wallet payment scan query")?;
    let rows = stmt
        .query_map(params![i64::from(since_timestamp)], |row| {
            let txid: Vec<u8> = row.get(0)?;
            let address: Option<String> = row.get(1)?;
            let value: i64 = row.get(2)?;
            let mined_height: Option<i64> = row.get(3)?;
            Ok((txid, address, value, mined_height))
        })
        .context("failed to execute wallet payment scan query")?;

    let mut notes = Vec::new();
    for row in rows {
        let (txid_bytes, address, value, mined_height) =
            row.context("failed to decode wallet payment scan row")?;
        let address =
            address.ok_or_else(|| anyhow::anyhow!("payment row is missing an address"))?;
        let txid_bytes: [u8; 32] = txid_bytes
            .try_into()
            .map_err(|_| anyhow::anyhow!("payment txid must be 32 bytes"))?;
        let value = u64::try_from(value)
            .map_err(|_| anyhow::anyhow!("payment amount cannot be negative"))?;
        let confirmations = match mined_height {
            Some(height) => {
                let height = u64::try_from(height)
                    .map_err(|_| anyhow::anyhow!("payment height cannot be negative"))?;
                if chain_tip >= height {
                    chain_tip - height + 1
                } else {
                    1
                }
            }
            None => 0,
        };
        notes.push(ReceivedNote {
            txid: TxId::from_bytes(txid_bytes).to_string(),
            address,
            amount: zatoshis_to_zec_decimal(value),
            confirmations,
            memo: None,
        });
    }
    Ok(notes)
}

fn zatoshis_to_zec_decimal(zats: u64) -> rust_decimal::Decimal {
    rust_decimal::Decimal::from(zats) / rust_decimal::Decimal::from(ZATOSHI_PER_ZEC)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rust_decimal::Decimal;
    use tempfile::TempDir;
    use zcash_client_backend::data_api::chain::ChainState;
    use zcash_primitives::block::BlockHash;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    const TEST_SEED_HEX: &str = "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc19a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4";

    fn test_seed() -> [u8; 64] {
        Mnemonic::<English>::from_phrase(TEST_MNEMONIC)
            .unwrap()
            .to_seed("")
    }

    fn open_test_wallet(
        path: &Path,
        network: Network,
        seed: &[u8; 64],
    ) -> (ZcashWalletDb, AccountUuid) {
        let rng = ChaCha20Rng::from_seed([7u8; 32]);
        let mut db = WalletDb::for_path(path, network, SystemClock, rng).unwrap();
        init_wallet_db(&mut db, Some(Secret::new(seed.to_vec()))).unwrap();
        let birthday = AccountBirthday::from_parts(
            ChainState::empty(BlockHeight::from_u32(599_999), BlockHash([0u8; 32])),
            None,
        );
        let (account_id, usk) = db
            .create_account("Test", &Secret::new(seed.to_vec()), &birthday, None)
            .unwrap();
        drop(usk);
        clear_wallet_addresses(path).unwrap();
        db.update_chain_tip(BlockHeight::from_u32(600_000)).unwrap();
        (db, account_id)
    }

    #[test]
    fn reads_standard_bip39_seed_with_empty_passphrase() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("seed.txt");
        std::fs::write(&path, format!("{TEST_MNEMONIC}\n")).unwrap();
        let seed = read_seed(&path).unwrap();
        assert_eq!(hex::encode(seed), TEST_SEED_HEX);

        std::fs::write(&path, "not a valid seed phrase\n").unwrap();
        let error = read_seed(&path).unwrap_err().to_string();
        assert!(error.contains("invalid wallet seed phrase"));
        assert!(!error.contains("not a valid seed phrase"));
    }

    #[test]
    fn test_seed_matches_reference_vector() {
        assert_eq!(hex::encode(test_seed()), TEST_SEED_HEX);
    }

    #[test]
    fn shielded_address_sequence_matches_zingolib() {
        let seed = test_seed();
        let old_store = zingolib::wallet::keys::unified::UnifiedKeyStore::new_from_seed(
            zingolib::config::ChainType::Mainnet,
            &seed,
            zip32::AccountId::ZERO,
        )
        .unwrap();
        let dir = TempDir::new().unwrap();
        let (mut db, account_id) = open_test_wallet(
            &dir.path().join("wallet.sqlite"),
            Network::MainNetwork,
            &seed,
        );

        for index in 0..4 {
            let new_address =
                generate_shielded_address_at(&mut db, account_id, Network::MainNetwork, index)
                    .unwrap();
            let old_address = old_store
                .generate_unified_address(
                    index,
                    zingolib::wallet::keys::unified::ReceiverSelection::orchard_only(),
                )
                .unwrap()
                .encode(&zingolib::config::ChainType::Mainnet);
            assert_eq!(new_address, old_address);
        }
    }

    #[test]
    fn generates_encodable_transparent_address() {
        let seed = test_seed();
        let dir = TempDir::new().unwrap();
        let (mut db, account_id) = open_test_wallet(
            &dir.path().join("wallet.sqlite"),
            Network::MainNetwork,
            &seed,
        );
        let encoded =
            generate_transparent_address_for(&mut db, account_id, Network::MainNetwork, 0).unwrap();
        let decoded = Address::decode(&Network::MainNetwork, &encoded).unwrap();
        assert!(matches!(decoded, Address::Transparent(_)));
    }

    #[test]
    fn fresh_wallet_balance_is_zero() {
        let seed = test_seed();
        let dir = TempDir::new().unwrap();
        let (db, account_id) = open_test_wallet(
            &dir.path().join("wallet.sqlite"),
            Network::MainNetwork,
            &seed,
        );
        let balance = wallet_balance_for(&db, account_id).unwrap();
        assert_eq!(balance.transparent, "0");
        assert_eq!(balance.shielded, "0");
        assert_eq!(balance.total, "0");
    }

    #[test]
    fn scan_query_uses_pinned_wallet_views() {
        let seed = test_seed();
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("wallet.sqlite");
        let (db, _account_id) = open_test_wallet(&db_path, Network::MainNetwork, &seed);
        drop(db);
        let notes = scan_notes_from_path(&db_path, 0, 600_000).unwrap();
        assert!(notes.is_empty());
    }

    #[test]
    fn scan_notes_filters_change_sent_and_old_outputs() {
        let conn = SqliteConnection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE v_transactions (txid BLOB NOT NULL, block_time INTEGER);
             CREATE TABLE v_tx_outputs (
                 txid BLOB NOT NULL,
                 to_account_uuid TEXT,
                 to_address TEXT,
                 value INTEGER NOT NULL,
                 tx_mined_height INTEGER,
                 output_pool INTEGER NOT NULL,
                 output_index INTEGER NOT NULL,
                 is_change INTEGER NOT NULL
             );",
        )
        .unwrap();

        let txid_received = [0x11u8; 32];
        let txid_change = [0x22u8; 32];
        let txid_sent = [0x33u8; 32];
        let txid_old = [0x44u8; 32];
        let txid_unmined = [0x55u8; 32];
        let txid_future = [0x66u8; 32];

        let insert_tx = |txid: &[u8; 32], block_time: Option<i64>| {
            conn.execute(
                "INSERT INTO v_transactions (txid, block_time) VALUES (?1, ?2)",
                params![txid.as_slice(), block_time],
            )
            .unwrap();
        };
        let insert_output = |txid: &[u8; 32],
                             account: Option<&str>,
                             address: Option<&str>,
                             value: i64,
                             height: Option<i64>,
                             is_change: i64| {
            conn.execute(
                "INSERT INTO v_tx_outputs (
                     txid, to_account_uuid, to_address, value, tx_mined_height,
                     output_pool, output_index, is_change
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 3, 0, ?6)",
                params![txid.as_slice(), account, address, value, height, is_change],
            )
            .unwrap();
        };

        insert_tx(&txid_received, Some(1000));
        insert_output(
            &txid_received,
            Some("account"),
            Some("u1received"),
            12_345_678,
            Some(100),
            0,
        );
        insert_output(
            &txid_received,
            Some("account"),
            Some("u1second"),
            1_000_000,
            Some(100),
            0,
        );
        insert_tx(&txid_change, Some(1000));
        insert_output(
            &txid_change,
            Some("account"),
            Some("u1change"),
            50_000_000,
            Some(101),
            1,
        );
        insert_tx(&txid_sent, Some(1000));
        insert_output(
            &txid_sent,
            None,
            Some("u1external"),
            50_000_000,
            Some(101),
            0,
        );
        insert_tx(&txid_old, Some(500));
        insert_output(
            &txid_old,
            Some("account"),
            Some("u1old"),
            75_000_000,
            Some(50),
            0,
        );
        insert_tx(&txid_unmined, None);
        insert_output(
            &txid_unmined,
            Some("account"),
            Some("u1mempool"),
            2_000_000,
            None,
            0,
        );
        insert_tx(&txid_future, Some(1200));
        insert_output(
            &txid_future,
            Some("account"),
            Some("u1future"),
            3_000_000,
            Some(150),
            0,
        );

        let notes = scan_notes_from_connection(&conn, 900, 102).unwrap();
        assert_eq!(notes.len(), 4);

        let received_txid = TxId::from_bytes(txid_received).to_string();
        let received_first = notes
            .iter()
            .find(|note| note.address == "u1received")
            .unwrap();
        assert_eq!(received_first.txid, received_txid);
        assert_eq!(received_first.amount, Decimal::new(12_345_678, 8));
        assert_eq!(received_first.confirmations, 3);

        let received_second = notes
            .iter()
            .find(|note| note.address == "u1second")
            .unwrap();
        assert_eq!(received_second.txid, received_txid);

        let unmined = notes
            .iter()
            .find(|note| note.address == "u1mempool")
            .unwrap();
        assert_eq!(unmined.confirmations, 0);

        let future = notes
            .iter()
            .find(|note| note.address == "u1future")
            .unwrap();
        assert_eq!(future.confirmations, 1);

        assert!(notes.iter().all(|note| note.address != "u1change"));
        assert!(notes.iter().all(|note| note.address != "u1external"));
        assert!(notes.iter().all(|note| note.address != "u1old"));
    }

    #[tokio::test]
    async fn block_cache_truncates_reorged_blocks() {
        let cache = MemoryBlockCache::new();
        let make_block = |height: u64| CompactBlock {
            height,
            ..Default::default()
        };
        cache
            .insert(vec![make_block(1), make_block(2), make_block(3)])
            .await
            .unwrap();
        assert_eq!(
            cache.get_tip_height(None).unwrap(),
            Some(BlockHeight::from_u32(3))
        );
        let range = ScanRange::from_parts(
            BlockHeight::from_u32(1)..BlockHeight::from_u32(3),
            zcash_client_backend::data_api::scanning::ScanPriority::Historic,
        );
        assert_eq!(
            cache.get_tip_height(Some(&range)).unwrap(),
            Some(BlockHeight::from_u32(2))
        );
        cache.truncate(BlockHeight::from_u32(1)).await.unwrap();
        assert_eq!(
            cache.get_tip_height(None).unwrap(),
            Some(BlockHeight::from_u32(1))
        );
        cache.insert(vec![make_block(2)]).await.unwrap();
        assert_eq!(
            cache.get_tip_height(None).unwrap(),
            Some(BlockHeight::from_u32(2))
        );
        let delete_range = ScanRange::from_parts(
            BlockHeight::from_u32(1)..BlockHeight::from_u32(3),
            zcash_client_backend::data_api::scanning::ScanPriority::Historic,
        );
        cache.delete(delete_range).await.unwrap();
        assert_eq!(cache.get_tip_height(None).unwrap(), None);
    }
}
