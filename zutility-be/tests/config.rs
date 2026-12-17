#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use zutility_be::config::{AppConfig, AppEnv, ZcashNetwork, ZcashRpcMode};
use zutility_be::integrations::zcash::validate_backend;

fn valid_builder() -> config::ConfigBuilder<config::builder::DefaultState> {
    config::Config::builder()
        .set_override("app_env", "dev")
        .expect("set app_env")
        .set_override("http_bind_addr", "127.0.0.1:3001")
        .expect("set http_bind_addr")
        .set_override(
            "database_url",
            "postgres://postgres:postgres@localhost:5432/zutility",
        )
        .expect("set database_url")
        .set_override("order_token_hmac_secret", "order_secret")
        .expect("set order_token_hmac_secret")
        .set_override("ip_hash_secret", "ip_secret")
        .expect("set ip_hash_secret")
        .set_override("vtpass_base_url", "https://sandbox.vtpass.com/api")
        .expect("set vtpass_base_url")
        .set_override("vtpass_api_key", "vtpass_api_key")
        .expect("set vtpass_api_key")
        .set_override("vtpass_secret_key", "vtpass_secret_key")
        .expect("set vtpass_secret_key")
        .set_override("zcash_rpc_mode", "unix")
        .expect("set zcash_rpc_mode")
        .set_override("zcash_rpc_socket_path", "/var/run/zcashd/zcashd.sock")
        .expect("set zcash_rpc_socket_path")
        .set_override("zcash_rpc_url", "http://127.0.0.1:18232")
        .expect("set zcash_rpc_url")
        .set_override("zcash_rpc_user", "rpc_user")
        .expect("set zcash_rpc_user")
        .set_override("zcash_rpc_password", "rpc_password")
        .expect("set zcash_rpc_password")
        .set_override("zcash_network", "testnet")
        .expect("set zcash_network")
        .set_override("required_confs_transparent", 3)
        .expect("set required_confs_transparent")
        .set_override("required_confs_shielded", 10)
        .expect("set required_confs_shielded")
        .set_override("order_expiry_minutes", 30)
        .expect("set order_expiry_minutes")
        .set_override("rate_lock_minutes", 15)
        .expect("set rate_lock_minutes")
        .set_override("sweep_threshold_zec", "0.5")
        .expect("set sweep_threshold_zec")
        .set_override("signing_service_url", "http://10.0.0.2:8080")
        .expect("set signing_service_url")
        .set_override("signing_service_hmac_secret", "signing_secret")
        .expect("set signing_service_hmac_secret")
        .set_override("rate_source_timeout_ms", 3000)
        .expect("set rate_source_timeout_ms")
        .set_override("zingo_indexer_uri", "https://testnet.zec.rocks")
        .expect("set zingo_indexer_uri")
        .set_override("zingo_wallet_dir", "/tmp/zingo-wallet")
        .expect("set zingo_wallet_dir")
        .set_override("zingo_sync_retries", 3)
        .expect("set zingo_sync_retries")
        .set_override("zingo_sync_retry_delay_ms", 2000)
        .expect("set zingo_sync_retry_delay_ms")
        .set_override("zcash_indexer_uri", "https://testnet.zec.rocks")
        .expect("set zcash_indexer_uri")
        .set_override("zcash_wallet_dir", "/tmp/zcash-wallet")
        .expect("set zcash_wallet_dir")
        .set_override("zcash_seed_file", "/tmp/zcash-seed.txt")
        .expect("set zcash_seed_file")
        .set_override("zcash_wallet_birthday", 3601650)
        .expect("set zcash_wallet_birthday")
        .set_override("zcash_sync_retries", 3)
        .expect("set zcash_sync_retries")
        .set_override("zcash_sync_retry_delay_ms", 2000)
        .expect("set zcash_sync_retry_delay_ms")
        .set_override("jwt_secret", "jwt_secret")
        .expect("set jwt_secret")
        .set_override("access_token_ttl_minutes", 15)
        .expect("set access_token_ttl_minutes")
        .set_override("refresh_token_ttl_hours", 24)
        .expect("set refresh_token_ttl_hours")
        .set_override("app_base_url", "http://localhost:3000")
        .expect("set app_base_url")
}

#[test]
fn loads_complete_contract_and_validates() {
    let config_map = valid_builder().build().expect("build config");
    let config = AppConfig::from_config(config_map).expect("deserialize config");

    assert!(matches!(config.app_env, AppEnv::Dev));
    assert!(matches!(config.zcash_rpc_mode, ZcashRpcMode::Unix));
    assert!(matches!(config.zcash_network, ZcashNetwork::Testnet));
    assert_eq!(config.order_expiry_minutes, 30);
    assert_eq!(config.rate_lock_minutes, 15);
    assert!(config.validate().is_ok());
}

#[test]
fn fails_validation_when_rate_lock_exceeds_expiry() {
    let config_map = valid_builder()
        .set_override("rate_lock_minutes", 31)
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(config.validate().is_err());
}

#[test]
fn fails_validation_when_secret_is_empty() {
    let config_map = valid_builder()
        .set_override("order_token_hmac_secret", "")
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(config.validate().is_err());
}

#[test]
fn fails_validation_for_unix_mode_without_socket_path() {
    let config_map = valid_builder()
        .set_override("zcash_backend", "rpc")
        .expect("set override")
        .set_override("zcash_rpc_mode", "unix")
        .expect("set override")
        .set_override("zcash_rpc_socket_path", "")
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(config.validate().is_err());
}

#[test]
fn fails_validation_for_tcp_mode_without_url() {
    let config_map = valid_builder()
        .set_override("zcash_backend", "rpc")
        .expect("set override")
        .set_override("zcash_rpc_mode", "tcp")
        .expect("set override")
        .set_override("zcash_rpc_url", "")
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(config.validate().is_err());
}

#[test]
fn production_rejects_mock_backend() {
    let config_map = valid_builder()
        .set_override("app_env", "prod")
        .expect("set override")
        .set_override("zcash_backend", "mock")
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(validate_backend(&config).is_err());
}

#[test]
fn production_rejects_rpc_backend() {
    let config_map = valid_builder()
        .set_override("app_env", "prod")
        .expect("set override")
        .set_override("zcash_backend", "rpc")
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(validate_backend(&config).is_err());
}

#[test]
fn production_accepts_zingolib_backend() {
    let config_map = valid_builder()
        .set_override("app_env", "prod")
        .expect("set override")
        .set_override("zcash_backend", "zingolib")
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(validate_backend(&config).is_ok());
}

#[test]
fn production_accepts_librustzcash_backend() {
    let config_map = valid_builder()
        .set_override("app_env", "prod")
        .expect("set override")
        .set_override("zcash_backend", "librustzcash")
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(validate_backend(&config).is_ok());
    assert!(config.validate().is_ok());
}

#[test]
fn librustzcash_requires_seed_file() {
    let config_map = valid_builder()
        .set_override("app_env", "prod")
        .expect("set override")
        .set_override("zcash_backend", "librustzcash")
        .expect("set override")
        .set_override("zcash_seed_file", "")
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(config.validate().is_err());
}

#[test]
fn librustzcash_requires_positive_birthday() {
    let config_map = valid_builder()
        .set_override("app_env", "prod")
        .expect("set override")
        .set_override("zcash_backend", "librustzcash")
        .expect("set override")
        .set_override("zcash_wallet_birthday", 0)
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(config.validate().is_err());
}

#[test]
fn librustzcash_requires_indexer_and_wallet_dir() {
    let missing_indexer = valid_builder()
        .set_override("app_env", "prod")
        .expect("set override")
        .set_override("zcash_backend", "librustzcash")
        .expect("set override")
        .set_override("zcash_indexer_uri", "")
        .expect("set override")
        .build()
        .expect("build config");
    let config = AppConfig::from_config(missing_indexer).expect("deserialize config");
    assert!(config.validate().is_err());

    let missing_wallet_dir = valid_builder()
        .set_override("app_env", "prod")
        .expect("set override")
        .set_override("zcash_backend", "librustzcash")
        .expect("set override")
        .set_override("zcash_wallet_dir", "")
        .expect("set override")
        .build()
        .expect("build config");
    let config = AppConfig::from_config(missing_wallet_dir).expect("deserialize config");
    assert!(config.validate().is_err());
}

#[test]
fn dev_rejects_rpc_backend() {
    let config_map = valid_builder()
        .set_override("app_env", "dev")
        .expect("set override")
        .set_override("zcash_backend", "rpc")
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(validate_backend(&config).is_err());
}

#[test]
fn dev_accepts_mock_backend() {
    let config_map = valid_builder()
        .set_override("app_env", "dev")
        .expect("set override")
        .set_override("zcash_backend", "mock")
        .expect("set override")
        .build()
        .expect("build config");

    let config = AppConfig::from_config(config_map).expect("deserialize config");
    assert!(validate_backend(&config).is_ok());
}

#[test]
fn expected_chain_matches_the_network() {
    assert_eq!(ZcashNetwork::Mainnet.expected_chain(), "main");
    assert_eq!(ZcashNetwork::Testnet.expected_chain(), "test");
}

#[test]
fn dtone_credential_halves_must_be_set_together() {
    let missing_secret = valid_builder()
        .set_override("dtone_api_key", "dtone_key")
        .expect("set override")
        .set_override(
            "dtone_callback_url",
            "https://api.zutility.test/api/v1/webhooks/dtone",
        )
        .expect("set override")
        .set_override("dtone_callback_user", "callback_user")
        .expect("set override")
        .set_override("dtone_callback_pass", "callback_pass")
        .expect("set override")
        .build()
        .expect("build config");
    let config = AppConfig::from_config(missing_secret).expect("deserialize config");
    assert!(config.validate().is_err());

    let missing_callback_pass = valid_builder()
        .set_override("dtone_api_key", "dtone_key")
        .expect("set override")
        .set_override("dtone_api_secret", "dtone_secret")
        .expect("set override")
        .set_override(
            "dtone_callback_url",
            "https://api.zutility.test/api/v1/webhooks/dtone",
        )
        .expect("set override")
        .set_override("dtone_callback_user", "callback_user")
        .expect("set override")
        .build()
        .expect("build config");
    let config = AppConfig::from_config(missing_callback_pass).expect("deserialize config");
    assert!(config.validate().is_err());

    let neither = valid_builder().build().expect("build config");
    let config = AppConfig::from_config(neither).expect("deserialize config");
    assert!(config.validate().is_ok());
}
