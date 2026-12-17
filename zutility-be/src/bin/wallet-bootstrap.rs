use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::json;
use zutility_be::{
    config::ZcashNetwork,
    integrations::zcash::{LibrustzcashClient, ZcashClient},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Bootstrap,
    Report,
}

#[derive(Debug)]
struct Options {
    mode: Mode,
    network: ZcashNetwork,
    indexer_uri: String,
    wallet_dir: String,
    seed_file: String,
    birthday: u32,
    sync_retries: u8,
    sync_retry_delay_ms: u64,
    generate_shielded: Option<u32>,
    addresses_out: Option<PathBuf>,
    notes_out: Option<PathBuf>,
}

fn usage() -> &'static str {
    "usage: wallet-bootstrap <bootstrap|report> --network <mainnet|testnet> --indexer-uri <url> --wallet-dir <dir> --seed-file <file> --birthday <height> [--sync-retries <n>] [--sync-retry-delay-ms <ms>] [--generate-shielded <n>] [--addresses-out <file>] [--notes-out <file>]"
}

fn parse_args() -> Result<Options> {
    let mut args = std::env::args().skip(1);
    let mode = match args.next().as_deref() {
        Some("bootstrap") => Mode::Bootstrap,
        Some("report") => Mode::Report,
        _ => bail!(usage()),
    };

    let mut network = None;
    let mut indexer_uri = None;
    let mut wallet_dir = None;
    let mut seed_file = None;
    let mut birthday = None;
    let mut sync_retries = 3u8;
    let mut sync_retry_delay_ms = 2000u64;
    let mut generate_shielded = None;
    let mut addresses_out = None;
    let mut notes_out = None;

    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--network" => {
                network = Some(parse_network(&next_value(&mut args, "--network")?)?);
            }
            "--indexer-uri" => {
                indexer_uri = Some(next_value(&mut args, "--indexer-uri")?);
            }
            "--wallet-dir" => {
                wallet_dir = Some(next_value(&mut args, "--wallet-dir")?);
            }
            "--seed-file" => {
                seed_file = Some(next_value(&mut args, "--seed-file")?);
            }
            "--birthday" => {
                birthday = Some(parse_number::<u32>(
                    &next_value(&mut args, "--birthday")?,
                    "--birthday",
                )?);
            }
            "--sync-retries" => {
                sync_retries = parse_number::<u8>(
                    &next_value(&mut args, "--sync-retries")?,
                    "--sync-retries",
                )?;
            }
            "--sync-retry-delay-ms" => {
                sync_retry_delay_ms = parse_number::<u64>(
                    &next_value(&mut args, "--sync-retry-delay-ms")?,
                    "--sync-retry-delay-ms",
                )?;
            }
            "--generate-shielded" => {
                generate_shielded = Some(parse_number::<u32>(
                    &next_value(&mut args, "--generate-shielded")?,
                    "--generate-shielded",
                )?);
            }
            "--addresses-out" => {
                addresses_out = Some(PathBuf::from(next_value(&mut args, "--addresses-out")?));
            }
            "--notes-out" => {
                notes_out = Some(PathBuf::from(next_value(&mut args, "--notes-out")?));
            }
            other => bail!("unknown argument {other}\n{}", usage()),
        }
    }

    if mode == Mode::Report && generate_shielded.is_some() {
        bail!("--generate-shielded is only valid with bootstrap");
    }

    Ok(Options {
        mode,
        network: network.ok_or_else(|| anyhow!("--network is required"))?,
        indexer_uri: indexer_uri.ok_or_else(|| anyhow!("--indexer-uri is required"))?,
        wallet_dir: wallet_dir.ok_or_else(|| anyhow!("--wallet-dir is required"))?,
        seed_file: seed_file.ok_or_else(|| anyhow!("--seed-file is required"))?,
        birthday: birthday.ok_or_else(|| anyhow!("--birthday is required"))?,
        sync_retries,
        sync_retry_delay_ms,
        generate_shielded,
        addresses_out,
        notes_out,
    })
}

fn next_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    args.next()
        .ok_or_else(|| anyhow!("missing value for {flag}"))
}

fn parse_number<T: std::str::FromStr>(value: &str, flag: &str) -> Result<T>
where
    T::Err: std::fmt::Display,
{
    value
        .parse::<T>()
        .map_err(|error| anyhow!("invalid {flag} value {value}: {error}"))
}

fn parse_network(value: &str) -> Result<ZcashNetwork> {
    match value {
        "mainnet" => Ok(ZcashNetwork::Mainnet),
        "testnet" => Ok(ZcashNetwork::Testnet),
        _ => bail!("--network must be mainnet or testnet"),
    }
}

async fn run(options: Options) -> Result<()> {
    let client = match options.mode {
        Mode::Bootstrap => {
            LibrustzcashClient::bootstrap(
                &options.indexer_uri,
                &options.wallet_dir,
                &options.seed_file,
                options.network.clone(),
                options.birthday,
                options.sync_retries,
                options.sync_retry_delay_ms,
            )
            .await?
        }
        Mode::Report => {
            LibrustzcashClient::new(
                &options.indexer_uri,
                &options.wallet_dir,
                &options.seed_file,
                options.network.clone(),
                options.birthday,
                options.sync_retries,
                options.sync_retry_delay_ms,
            )
            .await?
        }
    };

    if let Some(target) = options.generate_shielded {
        let current = client.shielded_address_count().await?;
        if current > target {
            bail!("wallet already has {current} shielded addresses, which exceeds target {target}");
        }
        for _ in current..target {
            client.generate_shielded_address().await?;
        }
    }

    if options.mode == Mode::Bootstrap {
        client.sync().await?;
    }

    let addresses = client.list_shielded_addresses().await?;
    if let Some(path) = options.addresses_out.as_deref() {
        write_addresses(path, &addresses)?;
    }

    let balance = client.get_wallet_balance().await?;
    let info = client.get_blockchain_info().await?;
    let count = client.shielded_address_count().await?;

    if let Some(path) = options.notes_out.as_deref() {
        let notes = client.scan_payments(0).await?;
        let notes_json = notes
            .iter()
            .map(|note| {
                json!({
                    "txid": note.txid,
                    "address": note.address,
                    "amount": note.amount.to_string(),
                    "confirmations": note.confirmations,
                    "memo": note.memo,
                })
            })
            .collect::<Vec<_>>();
        let file = File::create(path)
            .with_context(|| format!("failed to create notes output {}", path.display()))?;
        let mut writer = BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, &notes_json)
            .context("failed to write notes output")?;
        writeln!(writer).context("failed to finish notes output")?;
    }

    let summary = json!({
        "chain": info.chain,
        "blocks": info.blocks,
        "transparent_balance": balance.transparent,
        "shielded_balance": balance.shielded,
        "total_balance": balance.total,
        "shielded_address_count": count,
        "shielded_address_count_listed": addresses.len(),
    });
    let stdout = std::io::stdout();
    let mut writer = stdout.lock();
    serde_json::to_writer_pretty(&mut writer, &summary)
        .context("failed to write summary output")?;
    writeln!(writer).context("failed to finish summary output")?;
    Ok(())
}

fn write_addresses(path: &Path, addresses: &[String]) -> Result<()> {
    let file = File::create(path)
        .with_context(|| format!("failed to create addresses output {}", path.display()))?;
    let mut writer = BufWriter::new(file);
    for address in addresses {
        writeln!(writer, "{address}").context("failed to write addresses output")?;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let options = parse_args()?;
    run(options).await
}
