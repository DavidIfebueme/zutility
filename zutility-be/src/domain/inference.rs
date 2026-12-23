use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use rand::{RngExt, distr::Alphanumeric};
use secrecy::{ExposeSecret, SecretString};
use sha2::Sha256;

pub const INFERENCE_KEY_PREFIX: &str = "zu_live_";
pub const INFERENCE_KEY_PREFIX_LEN: usize = 12;
pub const DEFAULT_MAX_TOKENS: u32 = 512;
pub const MAX_MAX_TOKENS: u32 = 4096;
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
pub const MAX_MESSAGES: usize = 64;
pub const CREDIT_EXPIRY_DAYS: i64 = 365;
const MICRO_USD_PER_USD: i128 = 1_000_000;
const TOKENS_PER_PRICE_UNIT: u128 = 1_000_000;

#[derive(Clone)]
pub struct InferenceKeyHasher {
    pepper: SecretString,
}

impl InferenceKeyHasher {
    pub fn new(pepper: SecretString) -> Self {
        Self { pepper }
    }

    pub fn hash(&self, key: &str) -> Option<[u8; 32]> {
        let mut mac =
            Hmac::<Sha256>::new_from_slice(self.pepper.expose_secret().as_bytes()).ok()?;
        mac.update(key.as_bytes());
        Some(mac.finalize().into_bytes().into())
    }

    pub fn verify(&self, key: &str, expected: &[u8]) -> bool {
        let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(self.pepper.expose_secret().as_bytes())
        else {
            return false;
        };
        mac.update(key.as_bytes());
        mac.verify_slice(expected).is_ok()
    }
}

pub fn generate_api_key() -> (String, String) {
    let prefix: String = rand::rng()
        .sample_iter(&Alphanumeric)
        .take(INFERENCE_KEY_PREFIX_LEN)
        .map(char::from)
        .collect();
    let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
    let full = format!("{INFERENCE_KEY_PREFIX}{prefix}_{token}");
    (prefix, full)
}

pub fn api_key_prefix(full_key: &str) -> Option<&str> {
    let rest = full_key.strip_prefix(INFERENCE_KEY_PREFIX)?;
    let (prefix, token) = rest.split_once('_')?;
    if prefix.len() != INFERENCE_KEY_PREFIX_LEN
        || token.is_empty()
        || !prefix
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(prefix)
}

pub fn micros_for_tokens(tokens: u64, price_micro_usd_per_mtok: i64) -> i64 {
    if tokens == 0 || price_micro_usd_per_mtok <= 0 {
        return 0;
    }
    let numerator = u128::from(tokens) * u128::from(price_micro_usd_per_mtok as u64);
    let micros = numerator.div_ceil(TOKENS_PER_PRICE_UNIT);
    i64::try_from(micros).unwrap_or(i64::MAX)
}

pub fn reservation_micros(
    prompt_bytes: usize,
    max_tokens: u32,
    input_price_micro_usd_per_mtok: i64,
    output_price_micro_usd_per_mtok: i64,
) -> i64 {
    let prompt =
        u128::from(prompt_bytes as u64) * u128::from(input_price_micro_usd_per_mtok.max(0) as u64);
    let completion =
        u128::from(max_tokens) * u128::from(output_price_micro_usd_per_mtok.max(0) as u64);
    let micros = (prompt + completion).div_ceil(TOKENS_PER_PRICE_UNIT);
    i64::try_from(micros).unwrap_or(i64::MAX).max(1)
}

pub fn chat_charge_micros(
    prompt_tokens: u64,
    cached_tokens: u64,
    completion_tokens: u64,
    input_price_micro_usd_per_mtok: i64,
    cached_input_price_micro_usd_per_mtok: Option<i64>,
    output_price_micro_usd_per_mtok: i64,
) -> i64 {
    let cached = cached_tokens.min(prompt_tokens);
    let uncached = prompt_tokens.saturating_sub(cached);
    let cached_price = cached_input_price_micro_usd_per_mtok
        .filter(|price| *price > 0)
        .unwrap_or(input_price_micro_usd_per_mtok)
        .max(0) as u64;
    let numerator = u128::from(uncached) * u128::from(input_price_micro_usd_per_mtok.max(0) as u64)
        + u128::from(cached) * u128::from(cached_price)
        + u128::from(completion_tokens) * u128::from(output_price_micro_usd_per_mtok.max(0) as u64);
    let micros = numerator.div_ceil(TOKENS_PER_PRICE_UNIT);
    i64::try_from(micros).unwrap_or(i64::MAX)
}

pub fn usd_micros_to_usd_string(micros: i64) -> String {
    let sign = if micros < 0 { "-" } else { "" };
    let absolute = i128::from(micros).abs();
    let whole = absolute / MICRO_USD_PER_USD;
    let fraction = absolute % MICRO_USD_PER_USD;
    format!("{sign}{whole}.{fraction:06}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_parses_prefixed_keys() {
        let (prefix, full) = generate_api_key();
        assert_eq!(prefix.len(), INFERENCE_KEY_PREFIX_LEN);
        assert_eq!(api_key_prefix(&full), Some(prefix.as_str()));
        assert_eq!(api_key_prefix("zu_live_short_token"), None);
        assert_eq!(api_key_prefix("sk_live_abcdefghijkl_token"), None);
    }

    #[test]
    fn hashes_accept_the_same_key_and_reject_changes() {
        let hasher = InferenceKeyHasher::new(SecretString::from(String::from("pepper")));
        let hash = hasher.hash("zu_live_abcdefghijkl_secret").expect("hash");
        assert!(hasher.verify("zu_live_abcdefghijkl_secret", &hash));
        assert!(!hasher.verify("zu_live_abcdefghijkl_secre", &hash));
    }

    #[test]
    fn reserves_and_settles_integer_micro_usd() {
        assert_eq!(micros_for_tokens(1_000_000, 300_000), 300_000);
        assert_eq!(micros_for_tokens(1, 300_000), 1);
        assert_eq!(reservation_micros(12, 10, 300_000, 1_200_000), 16);
        assert_eq!(
            chat_charge_micros(
                1_000_000,
                500_000,
                500_000,
                300_000,
                Some(30_000),
                1_200_000
            ),
            765_000
        );
    }
}
