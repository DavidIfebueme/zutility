use std::net::SocketAddr;

use anyhow::{Context, Result};
use rust_decimal::Decimal;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AppEnv {
    Dev,
    Staging,
    Prod,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ZcashRpcMode {
    Unix,
    Tcp,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ZcashNetwork {
    Mainnet,
    Testnet,
}

impl ZcashNetwork {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Mainnet => "mainnet",
            Self::Testnet => "testnet",
        }
    }

    pub fn expected_chain(&self) -> &'static str {
        match self {
            Self::Mainnet => "main",
            Self::Testnet => "test",
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ZcashBackend {
    Rpc,
    Zingolib,
    Librustzcash,
    Mock,
}

fn default_zcash_backend() -> ZcashBackend {
    ZcashBackend::Mock
}

fn default_mock_zcash_auto_confirm() -> bool {
    false
}

fn default_zingo_init_timeout_seconds() -> u64 {
    90
}

fn default_librustzcash_init_timeout_seconds() -> u64 {
    90
}

fn default_librustzcash_sync_retries() -> u8 {
    3
}

fn default_librustzcash_sync_retry_delay_ms() -> u64 {
    2000
}

fn default_catalogue_max_age_minutes() -> u32 {
    1440
}

fn default_catalogue_refresh_seconds() -> u64 {
    3600
}

fn default_dispatch_socket() -> String {
    String::from("/run/zutility/dispatch.sock")
}

fn default_dispatch_key_ttl_days() -> u32 {
    90
}

fn default_secrets_retention_days() -> u32 {
    30
}

fn default_openrouter_timeout_seconds() -> u64 {
    60
}

#[derive(Debug, Clone, Deserialize)]
pub struct AppConfig {
    pub app_env: AppEnv,
    pub http_bind_addr: SocketAddr,
    pub database_url: String,
    pub order_token_hmac_secret: SecretString,
    pub ip_hash_secret: SecretString,
    pub vtpass_base_url: String,
    pub vtpass_api_key: SecretString,
    pub vtpass_secret_key: SecretString,
    pub remita_merchant_id: Option<String>,
    pub remita_api_key: Option<SecretString>,
    pub remita_service_type_id: Option<String>,
    pub remita_base_url: Option<String>,
    pub remita_webhook_secret: Option<SecretString>,
    #[serde(default)]
    pub remita_collections_base_url: Option<String>,
    #[serde(default)]
    pub remita_collections_secret_key: Option<SecretString>,
    #[serde(default)]
    pub remita_collections_allow_demo: bool,
    pub inlomax_api_key: Option<SecretString>,
    pub inlomax_base_url: Option<String>,
    pub inlomax_webhook_secret: Option<SecretString>,
    #[serde(default)]
    pub dtone_api_key: Option<SecretString>,
    #[serde(default)]
    pub dtone_api_secret: Option<SecretString>,
    #[serde(default)]
    pub dtone_base_url: Option<String>,
    #[serde(default)]
    pub dtone_callback_url: Option<String>,
    #[serde(default)]
    pub dtone_callback_user: Option<SecretString>,
    #[serde(default)]
    pub dtone_callback_pass: Option<SecretString>,
    #[serde(default)]
    pub dtone_callback_ips: Option<String>,
    #[serde(default)]
    pub inference_key_pepper: Option<SecretString>,
    #[serde(default)]
    pub openrouter_api_key: Option<SecretString>,
    #[serde(default)]
    pub openrouter_base_url: Option<String>,
    #[serde(default = "default_openrouter_timeout_seconds")]
    pub openrouter_timeout_seconds: u64,
    #[serde(default = "default_catalogue_max_age_minutes")]
    pub catalogue_max_age_minutes: u32,
    #[serde(default = "default_catalogue_refresh_seconds")]
    pub catalogue_refresh_seconds: u64,
    #[serde(default = "default_dispatch_socket")]
    pub dispatch_socket: String,
    #[serde(default)]
    pub dispatch_seal_key_file: Option<String>,
    #[serde(default)]
    pub dispatch_attest_key_file: Option<String>,
    #[serde(default)]
    pub dispatch_seal_kid: Option<String>,
    #[serde(default)]
    pub dispatch_seal_grace_keys: Option<String>,
    #[serde(default)]
    pub dispatch_seal_public_key_file: Option<String>,
    #[serde(default)]
    pub dispatch_attest_public_key_file: Option<String>,
    #[serde(default = "default_dispatch_key_ttl_days")]
    pub dispatch_key_ttl_days: u32,
    #[serde(default)]
    pub secrets_kek_file: Option<String>,
    #[serde(default)]
    pub secrets_hmac_key_file: Option<String>,
    #[serde(default)]
    pub secrets_backfill: bool,
    #[serde(default = "default_secrets_retention_days")]
    pub secrets_retention_days: u32,
    pub zcash_rpc_mode: ZcashRpcMode,
    pub zcash_rpc_socket_path: String,
    pub zcash_rpc_url: String,
    pub zcash_rpc_user: SecretString,
    pub zcash_rpc_password: SecretString,
    pub zcash_network: ZcashNetwork,
    #[serde(default = "default_zcash_backend")]
    pub zcash_backend: ZcashBackend,
    #[serde(default = "default_mock_zcash_auto_confirm")]
    pub mock_zcash_auto_confirm: bool,
    pub zingo_indexer_uri: String,
    pub zingo_wallet_dir: String,
    #[serde(default)]
    pub zingo_wallet_birthday: u32,
    #[serde(default = "default_zingo_init_timeout_seconds")]
    pub zingo_init_timeout_seconds: u64,
    pub zingo_sync_retries: u8,
    pub zingo_sync_retry_delay_ms: u64,
    #[serde(default)]
    pub zcash_indexer_uri: String,
    #[serde(default)]
    pub zcash_wallet_dir: String,
    #[serde(default)]
    pub zcash_seed_file: String,
    #[serde(default)]
    pub zcash_wallet_birthday: u32,
    #[serde(default = "default_librustzcash_init_timeout_seconds")]
    pub zcash_init_timeout_seconds: u64,
    #[serde(default = "default_librustzcash_sync_retries")]
    pub zcash_sync_retries: u8,
    #[serde(default = "default_librustzcash_sync_retry_delay_ms")]
    pub zcash_sync_retry_delay_ms: u64,
    pub required_confs_transparent: u16,
    pub required_confs_shielded: u16,
    pub order_expiry_minutes: u16,
    pub rate_lock_minutes: u16,
    pub sweep_threshold_zec: Decimal,
    pub signing_service_url: String,
    pub signing_service_hmac_secret: SecretString,
    pub rate_source_timeout_ms: u64,
    pub jwt_secret: SecretString,
    pub access_token_ttl_minutes: u16,
    pub refresh_token_ttl_hours: u16,
    pub brevo_api_key: Option<SecretString>,
    pub brevo_sender_email: Option<String>,
    pub brevo_sender_name: Option<String>,
    #[serde(default)]
    pub ops_alert_email: Option<String>,
    pub app_base_url: String,
    pub frontend_url: Option<String>,
    #[serde(default)]
    pub cookie_domain: Option<String>,
    pub admin_secret: Option<SecretString>,
}

impl AppConfig {
    pub fn from_env() -> Result<Self> {
        let _ = dotenvy::dotenv();
        let config = config::Config::builder()
            .add_source(config::Environment::default().separator("__"))
            .build()
            .context("failed to build config from environment")?;
        Self::from_config(config)
    }

    pub fn from_config(config: config::Config) -> Result<Self> {
        config
            .try_deserialize::<AppConfig>()
            .context("failed to deserialize environment config")
    }

    pub fn validate(mut self) -> Result<Self> {
        ensure_non_empty("DATABASE_URL", &self.database_url)?;
        ensure_non_empty_secret("ORDER_TOKEN_HMAC_SECRET", &self.order_token_hmac_secret)?;
        ensure_non_empty_secret("IP_HASH_SECRET", &self.ip_hash_secret)?;
        ensure_non_empty("VTPASS_BASE_URL", &self.vtpass_base_url)?;
        ensure_non_empty_secret("VTPASS_API_KEY", &self.vtpass_api_key)?;
        ensure_non_empty_secret("VTPASS_SECRET_KEY", &self.vtpass_secret_key)?;
        if let Some(ref v) = self.remita_merchant_id
            && v.trim().is_empty()
        {
            self.remita_merchant_id = None;
        }
        if let Some(ref v) = self.cookie_domain
            && v.trim().is_empty()
        {
            self.cookie_domain = None;
        }
        if self.dispatch_socket.trim().is_empty() {
            self.dispatch_socket = default_dispatch_socket();
        }
        if self.dispatch_key_ttl_days == 0 {
            anyhow::bail!("DISPATCH_KEY_TTL_DAYS must be greater than 0");
        }
        if self.dispatch_seal_key_file.is_some() != self.dispatch_attest_key_file.is_some() {
            anyhow::bail!(
                "DISPATCH_SEAL_KEY_FILE and DISPATCH_ATTEST_KEY_FILE must be set together"
            );
        }
        if self.dispatch_seal_key_file.is_some() && self.dispatch_seal_kid.is_none() {
            anyhow::bail!("DISPATCH_SEAL_KID is required when the sealing key files are set");
        }
        if self.dispatch_seal_public_key_file.is_some()
            != self.dispatch_attest_public_key_file.is_some()
        {
            anyhow::bail!(
                "DISPATCH_SEAL_PUBLIC_KEY_FILE and DISPATCH_ATTEST_PUBLIC_KEY_FILE must be set together"
            );
        }
        if self.dispatch_seal_public_key_file.is_some() && self.dispatch_seal_kid.is_none() {
            anyhow::bail!("DISPATCH_SEAL_KID is required when the public key files are set");
        }
        if self.secrets_kek_file.is_some() != self.secrets_hmac_key_file.is_some() {
            anyhow::bail!("SECRETS_KEK_FILE and SECRETS_HMAC_KEY_FILE must be set together");
        }
        if self.secrets_retention_days == 0 {
            anyhow::bail!("SECRETS_RETENTION_DAYS must be greater than 0");
        }
        if let Some(ref v) = self.remita_api_key
            && v.expose_secret().trim().is_empty()
        {
            self.remita_api_key = None;
        }
        if let Some(ref v) = self.remita_service_type_id
            && v.trim().is_empty()
        {
            self.remita_service_type_id = None;
        }
        if let Some(ref v) = self.remita_base_url
            && v.trim().is_empty()
        {
            self.remita_base_url = None;
        }
        if let Some(ref v) = self.remita_webhook_secret
            && v.expose_secret().trim().is_empty()
        {
            self.remita_webhook_secret = None;
        }
        if let Some(ref v) = self.remita_collections_base_url
            && v.trim().is_empty()
        {
            self.remita_collections_base_url = None;
        }
        if let Some(ref v) = self.remita_collections_secret_key
            && v.expose_secret().trim().is_empty()
        {
            self.remita_collections_secret_key = None;
        }

        if let Some(ref v) = self.inlomax_api_key
            && v.expose_secret().trim().is_empty()
        {
            self.inlomax_api_key = None;
        }
        if let Some(ref v) = self.inlomax_base_url
            && v.trim().is_empty()
        {
            self.inlomax_base_url = None;
        }
        if let Some(ref v) = self.inlomax_webhook_secret
            && v.expose_secret().trim().is_empty()
        {
            self.inlomax_webhook_secret = None;
        }

        if let Some(ref v) = self.dtone_api_key
            && v.expose_secret().trim().is_empty()
        {
            self.dtone_api_key = None;
        }
        if let Some(ref v) = self.dtone_api_secret
            && v.expose_secret().trim().is_empty()
        {
            self.dtone_api_secret = None;
        }
        if let Some(ref v) = self.dtone_base_url
            && v.trim().is_empty()
        {
            self.dtone_base_url = None;
        }
        if let Some(ref v) = self.dtone_callback_url
            && v.trim().is_empty()
        {
            self.dtone_callback_url = None;
        }
        if let Some(ref v) = self.dtone_callback_user
            && v.expose_secret().trim().is_empty()
        {
            self.dtone_callback_user = None;
        }
        if let Some(ref v) = self.dtone_callback_pass
            && v.expose_secret().trim().is_empty()
        {
            self.dtone_callback_pass = None;
        }
        if let Some(ref v) = self.dtone_callback_ips
            && v.trim().is_empty()
        {
            self.dtone_callback_ips = None;
        }

        if self.dtone_api_key.is_some() != self.dtone_api_secret.is_some() {
            anyhow::bail!("DTONE_API_KEY and DTONE_API_SECRET must be set together");
        }
        if self.dtone_callback_user.is_some() != self.dtone_callback_pass.is_some() {
            anyhow::bail!("DTONE_CALLBACK_USER and DTONE_CALLBACK_PASS must be set together");
        }
        if self.dtone_api_key.is_some() {
            if self.dtone_callback_url.is_none() {
                anyhow::bail!("DTONE_CALLBACK_URL is required when DTONE_API_KEY is set");
            }
            if self.dtone_callback_user.is_none() {
                anyhow::bail!(
                    "DTONE_CALLBACK_USER and DTONE_CALLBACK_PASS are required when DTONE_API_KEY is set"
                );
            }
        }

        if let Some(ref v) = self.inference_key_pepper
            && v.expose_secret().trim().is_empty()
        {
            self.inference_key_pepper = None;
        }
        if let Some(ref v) = self.openrouter_api_key
            && v.expose_secret().trim().is_empty()
        {
            self.openrouter_api_key = None;
        }
        if let Some(ref v) = self.openrouter_base_url
            && v.trim().is_empty()
        {
            self.openrouter_base_url = None;
        }
        if self.openrouter_timeout_seconds == 0 {
            anyhow::bail!("OPENROUTER_TIMEOUT_SECONDS must be greater than 0");
        }
        if self.catalogue_max_age_minutes == 0 {
            anyhow::bail!("CATALOGUE_MAX_AGE_MINUTES must be greater than 0");
        }
        if self.catalogue_refresh_seconds == 0 {
            anyhow::bail!("CATALOGUE_REFRESH_SECONDS must be greater than 0");
        }

        if let Some(ref v) = self.remita_merchant_id {
            ensure_non_empty("REMITA_MERCHANT_ID", v)?;
        }
        if let Some(ref v) = self.remita_api_key {
            ensure_non_empty_secret("REMITA_API_KEY", v)?;
        }
        if let Some(ref v) = self.remita_service_type_id {
            ensure_non_empty("REMITA_SERVICE_TYPE_ID", v)?;
        }
        if let Some(ref v) = self.remita_base_url {
            ensure_non_empty("REMITA_BASE_URL", v)?;
        }
        if let Some(ref v) = self.remita_webhook_secret {
            ensure_non_empty_secret("REMITA_WEBHOOK_SECRET", v)?;
        }
        if let Some(ref v) = self.remita_collections_base_url {
            ensure_non_empty("REMITA_COLLECTIONS_BASE_URL", v)?;
        }
        if let Some(ref v) = self.remita_collections_secret_key {
            ensure_non_empty_secret("REMITA_COLLECTIONS_SECRET_KEY", v)?;
        }

        if matches!(self.app_env, AppEnv::Prod)
            && !self.remita_collections_allow_demo
            && let Some(ref url) = self.remita_collections_base_url
            && url.contains("remitademo")
        {
            anyhow::bail!(
                "REMITA_COLLECTIONS_BASE_URL points at the demo gateway in production; set REMITA_COLLECTIONS_ALLOW_DEMO=true to permit it during UAT"
            );
        }

        if matches!(self.zcash_backend, ZcashBackend::Rpc) {
            ensure_non_empty_secret("ZCASH_RPC_USER", &self.zcash_rpc_user)?;
            ensure_non_empty_secret("ZCASH_RPC_PASSWORD", &self.zcash_rpc_password)?;
            match self.zcash_rpc_mode {
                ZcashRpcMode::Unix => {
                    ensure_non_empty("ZCASH_RPC_SOCKET_PATH", &self.zcash_rpc_socket_path)?
                }
                ZcashRpcMode::Tcp => ensure_non_empty("ZCASH_RPC_URL", &self.zcash_rpc_url)?,
            }
        }

        if matches!(self.zcash_backend, ZcashBackend::Zingolib) {
            ensure_non_empty("ZINGO_WALLET_DIR", &self.zingo_wallet_dir)?;
        }

        if matches!(self.zcash_backend, ZcashBackend::Librustzcash) {
            ensure_non_empty("ZCASH_INDEXER_URI", &self.zcash_indexer_uri)?;
            ensure_non_empty("ZCASH_WALLET_DIR", &self.zcash_wallet_dir)?;
            ensure_non_empty("ZCASH_SEED_FILE", &self.zcash_seed_file)?;
            if self.zcash_wallet_birthday == 0 {
                anyhow::bail!("ZCASH_WALLET_BIRTHDAY must be greater than 0 for librustzcash");
            }
            if self.zcash_init_timeout_seconds == 0 {
                anyhow::bail!("ZCASH_INIT_TIMEOUT_SECONDS must be greater than 0");
            }
        }

        ensure_non_empty("SIGNING_SERVICE_URL", &self.signing_service_url)?;
        ensure_non_empty_secret(
            "SIGNING_SERVICE_HMAC_SECRET",
            &self.signing_service_hmac_secret,
        )?;

        if self.required_confs_transparent == 0 {
            anyhow::bail!("REQUIRED_CONFS_TRANSPARENT must be greater than 0");
        }
        if self.required_confs_shielded == 0 {
            anyhow::bail!("REQUIRED_CONFS_SHIELDED must be greater than 0");
        }
        if self.order_expiry_minutes == 0 {
            anyhow::bail!("ORDER_EXPIRY_MINUTES must be greater than 0");
        }
        if self.rate_lock_minutes == 0 {
            anyhow::bail!("RATE_LOCK_MINUTES must be greater than 0");
        }
        if self.rate_lock_minutes > self.order_expiry_minutes {
            anyhow::bail!("RATE_LOCK_MINUTES cannot exceed ORDER_EXPIRY_MINUTES");
        }
        if self.sweep_threshold_zec <= Decimal::ZERO {
            anyhow::bail!("SWEEP_THRESHOLD_ZEC must be greater than 0");
        }
        if self.rate_source_timeout_ms == 0 {
            anyhow::bail!("RATE_SOURCE_TIMEOUT_MS must be greater than 0");
        }

        ensure_non_empty_secret("JWT_SECRET", &self.jwt_secret)?;

        if self.inlomax_api_key.is_some()
            && self
                .inlomax_webhook_secret
                .as_ref()
                .map(|value| value.expose_secret().trim().is_empty())
                .unwrap_or(true)
        {
            anyhow::bail!("INLOMAX_WEBHOOK_SECRET is required when INLOMAX_API_KEY is set");
        }

        if self.access_token_ttl_minutes == 0 {
            anyhow::bail!("ACCESS_TOKEN_TTL_MINUTES must be greater than 0");
        }
        if self.refresh_token_ttl_hours == 0 {
            anyhow::bail!("REFRESH_TOKEN_TTL_HOURS must be greater than 0");
        }

        if let Some(ref v) = self.brevo_api_key
            && v.expose_secret().trim().is_empty()
        {
            self.brevo_api_key = None;
        }
        if let Some(ref v) = self.brevo_sender_email
            && v.trim().is_empty()
        {
            self.brevo_sender_email = None;
        }
        if let Some(ref v) = self.brevo_sender_name
            && v.trim().is_empty()
        {
            self.brevo_sender_name = None;
        }

        if self.brevo_api_key.is_some() && self.brevo_sender_email.is_none() {
            anyhow::bail!("BREVO_SENDER_EMAIL is required when BREVO_API_KEY is set");
        }

        ensure_non_empty("APP_BASE_URL", &self.app_base_url)?;

        if self.zingo_wallet_birthday == 0 {
            tracing::warn!(
                "ZINGO_WALLET_BIRTHDAY is 0; the wallet will scan from genesis and may take hours"
            );
        }

        Ok(self)
    }

    pub fn zingo_indexer_uri(&self) -> String {
        if !self.zingo_indexer_uri.trim().is_empty() {
            return self.zingo_indexer_uri.clone();
        }
        match self.zcash_network {
            ZcashNetwork::Mainnet => String::from("https://zec.rocks"),
            ZcashNetwork::Testnet => String::from("https://testnet.zec.rocks"),
        }
    }

    pub fn zcash_indexer_uri(&self) -> String {
        if !self.zcash_indexer_uri.trim().is_empty() {
            return self.zcash_indexer_uri.clone();
        }
        match self.zcash_network {
            ZcashNetwork::Mainnet => String::from("https://zec.rocks"),
            ZcashNetwork::Testnet => String::from("https://testnet.zec.rocks"),
        }
    }
}

fn ensure_non_empty(key: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        anyhow::bail!("{key} must not be empty");
    }
    Ok(())
}

fn ensure_non_empty_secret(key: &str, value: &SecretString) -> Result<()> {
    if value.expose_secret().trim().is_empty() {
        anyhow::bail!("{key} must not be empty");
    }
    Ok(())
}
