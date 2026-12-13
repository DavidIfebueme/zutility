use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::{
    config::AppConfig,
    domain::{money::Money, privacy, service_ref},
    integrations::{
        provider_dispatcher::ProviderDispatcher,
        utility_provider::{ProviderError, UtilityPurchaseRequest, ValidateRefRequest},
    },
};

use super::sealed::{
    AttestationFields, SealedError, SealedPlaintext, SealedPurchaseRelay, SealedPurchaseResult,
    SealedRevealRelay, SealedRevealResult, SealedValidateRelay, SealedValidateResult,
    decode_base64, decode_plaintext, load_private_key_file, open, sign_attestation,
};

const VELOCITY_WINDOW: Duration = Duration::from_secs(600);
const VELOCITY_MAX: usize = 8;

pub struct SealedGateway {
    active_kid: String,
    seal_keys: HashMap<String, [u8; 32]>,
    attest_key: [u8; 32],
    attest_public_key: [u8; 32],
    velocity: Arc<Mutex<HashMap<String, Vec<Instant>>>>,
}

impl SealedGateway {
    pub fn from_config(config: &AppConfig) -> Result<Option<Self>, SealedError> {
        let (Some(seal_file), Some(attest_file)) = (
            config.dispatch_seal_key_file.as_deref(),
            config.dispatch_attest_key_file.as_deref(),
        ) else {
            return Ok(None);
        };

        let Some(kid) = config.dispatch_seal_kid.clone() else {
            return Err(SealedError::KeyFile(String::from(
                "DISPATCH_SEAL_KID is not set",
            )));
        };

        let seal_key = load_private_key_file(seal_file)?;
        let attest_key = load_private_key_file(attest_file)?;
        let mut seal_keys = HashMap::new();
        seal_keys.insert(kid.clone(), seal_key);

        if let Some(grace) = config.dispatch_seal_grace_keys.as_deref() {
            for entry in grace.split(',').filter(|entry| !entry.trim().is_empty()) {
                let Some((grace_kid, path)) = entry.split_once('=') else {
                    return Err(SealedError::KeyFile(String::from(
                        "DISPATCH_SEAL_GRACE_KEYS entries must be kid=path",
                    )));
                };
                seal_keys.insert(
                    grace_kid.trim().to_owned(),
                    load_private_key_file(path.trim())?,
                );
            }
        }

        let attest_public_key = super::sealed::attestation_public_key(&attest_key);
        tracing::info!(
            kid = %kid,
            grace_keys = seal_keys.len().saturating_sub(1),
            "sealed dispatch keyring loaded"
        );

        Ok(Some(Self {
            active_kid: kid,
            seal_keys,
            attest_key,
            attest_public_key,
            velocity: Arc::new(Mutex::new(HashMap::new())),
        }))
    }

    pub fn from_parts(
        active_kid: String,
        seal_keys: HashMap<String, [u8; 32]>,
        attest_key: [u8; 32],
    ) -> Self {
        let attest_public_key = super::sealed::attestation_public_key(&attest_key);
        Self {
            active_kid,
            seal_keys,
            attest_key,
            attest_public_key,
            velocity: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn is_available(&self) -> bool {
        !self.seal_keys.is_empty()
    }

    pub fn active_kid(&self) -> &str {
        &self.active_kid
    }

    pub fn attest_public_key(&self) -> [u8; 32] {
        self.attest_public_key
    }

    pub fn seal_public_key(&self) -> Option<[u8; 32]> {
        self.seal_keys
            .get(&self.active_kid)
            .and_then(|key| super::sealed::derive_public_key(key).ok())
    }

    pub async fn validate(
        &self,
        relay: &SealedValidateRelay,
        dispatcher: &ProviderDispatcher,
    ) -> Result<SealedValidateResult, ProviderError> {
        let aad = decode_base64(&relay.aad)
            .map_err(|_| ProviderError::permanent("sealed payload could not be opened"))?;
        let enc = decode_base64(&relay.enc)
            .map_err(|_| ProviderError::permanent("sealed payload could not be opened"))?;
        let ciphertext = decode_base64(&relay.ciphertext)
            .map_err(|_| ProviderError::permanent("sealed payload could not be opened"))?;

        let mut blob = enc;
        blob.extend_from_slice(&ciphertext);
        let plaintext = self.open(&relay.kid, &aad, &blob)?;

        if plaintext.service_ref.trim().is_empty() {
            return Err(ProviderError::permanent("an account reference is required"));
        }

        let normalized = service_ref::normalize(
            &relay.country_iso2,
            &relay.utility_type,
            &plaintext.service_ref,
        )
        .map_err(|error| ProviderError::permanent(error.to_string()))?;

        self.enforce_velocity(
            &relay.utility_type,
            &relay.utility_slug,
            &plaintext.service_ref,
        )
        .map_err(ProviderError::outage)?;

        let response = dispatcher
            .validate_reference(
                &relay.utility_type,
                &ValidateRefRequest {
                    service_id: relay.utility_slug.clone(),
                    billers_code: normalized.clone(),
                    meter_type: relay.meter_type.clone(),
                },
            )
            .await
            .map_err(sanitize_error)?;

        let masked_ref = privacy::mask_reference(&normalized);
        let masked_name = response
            .customer_name
            .as_deref()
            .map(privacy::mask_name)
            .filter(|name| !name.is_empty());
        let amount_minor = response
            .settlement
            .and_then(money_to_minor)
            .and_then(|value| i64::try_from(value).ok());

        let preimage = AttestationFields {
            intent_id: &relay.intent_id,
            kid: &relay.kid,
            ciphertext: &blob[super::sealed::ENC_BYTES..],
            valid: response.is_valid,
            masked_ref: &masked_ref,
            masked_name: masked_name.as_deref().unwrap_or_default(),
            expires_at: relay.expires_at,
        }
        .encode();
        let attestation = sign_attestation(&self.attest_key, &preimage);

        Ok(SealedValidateResult {
            valid: response.is_valid,
            masked_ref,
            masked_name,
            biller_name: response.biller_name,
            amount_minor,
            expires_at: relay.expires_at,
            attestation: super::sealed::encode_base64(&attestation),
        })
    }

    pub async fn purchase(
        &self,
        relay: &SealedPurchaseRelay,
        dispatcher: &ProviderDispatcher,
    ) -> Result<SealedPurchaseResult, ProviderError> {
        let aad = decode_base64(&relay.aad)
            .map_err(|_| ProviderError::permanent("sealed payload could not be opened"))?;
        let enc = decode_base64(&relay.enc)
            .map_err(|_| ProviderError::permanent("sealed payload could not be opened"))?;
        let ciphertext = decode_base64(&relay.ciphertext)
            .map_err(|_| ProviderError::permanent("sealed payload could not be opened"))?;

        let mut blob = enc;
        blob.extend_from_slice(&ciphertext);
        let plaintext = self.open(&relay.kid, &aad, &blob)?;

        if plaintext.service_ref.trim().is_empty() {
            return Err(ProviderError::permanent("an account reference is required"));
        }

        self.enforce_velocity(
            &relay.utility_type,
            &relay.utility_slug,
            &plaintext.service_ref,
        )
        .map_err(ProviderError::outage)?;

        let service_ref = plaintext.service_ref;
        let inputs = plaintext.inputs;

        let request = UtilityPurchaseRequest {
            order_id: relay.order_id,
            request_id: relay.request_id.clone(),
            context: crate::integrations::utility_provider::ProviderContext {
                utility_type: relay.utility_type.clone(),
                service_id: relay.utility_slug.clone(),
                billers_code: service_ref.clone(),
                variation_code: relay.variation_code.clone(),
                meter_type: relay.meter_type.clone(),
                phone: Some(service_ref),
            },
            cost_ngn: relay.cost_ngn,
            settlement: relay.settlement,
            product_id: relay.provider_product_id.clone(),
            external_id: relay.external_id.clone(),
            inputs,
            metadata: serde_json::json!({
                "utility_type": relay.utility_type,
                "meter_type": relay.meter_type,
                "variation_code": relay.variation_code,
                "amount_minor": relay.amount_minor,
            }),
            zec_amount: relay.zec_amount,
        };

        let response = dispatcher
            .pay_for_product(
                &relay.provider,
                relay.failover_provider.as_deref(),
                &request,
            )
            .await
            .map_err(sanitize_error)?;

        Ok(SealedPurchaseResult {
            provider: response.provider.clone(),
            status: response.status,
            provider_reference: response.provider_reference,
            provider_request_id: response.provider_request_id,
            token: response.token,
            safe_message: None,
        })
    }

    pub fn reveal(&self, relay: &SealedRevealRelay) -> Result<SealedRevealResult, ProviderError> {
        let aad = decode_base64(&relay.aad)
            .map_err(|_| ProviderError::permanent("sealed payload could not be opened"))?;
        let blob = decode_base64(&relay.blob)
            .map_err(|_| ProviderError::permanent("sealed payload could not be opened"))?;
        let plaintext = self.open(&relay.kid, &aad, &blob)?;

        Ok(SealedRevealResult {
            service_ref: plaintext.service_ref,
            inputs: plaintext.inputs,
        })
    }

    fn open(&self, kid: &str, aad: &[u8], blob: &[u8]) -> Result<SealedPlaintext, ProviderError> {
        let key = self
            .seal_keys
            .get(kid)
            .ok_or_else(|| ProviderError::permanent("sealed key is not available"))?;
        let plaintext = open(key, aad, blob)
            .map_err(|_| ProviderError::permanent("sealed payload could not be opened"))?;
        decode_plaintext(&plaintext)
            .map_err(|_| ProviderError::permanent("sealed payload could not be opened"))
    }

    fn enforce_velocity(
        &self,
        utility_type: &str,
        utility_slug: &str,
        service_ref: &str,
    ) -> Result<(), String> {
        let now = Instant::now();
        let key = format!(
            "{}:{}:{}",
            utility_type.trim().to_ascii_lowercase(),
            utility_slug.trim().to_ascii_lowercase(),
            privacy::sha256_fingerprint(service_ref)
        );

        let mut tracker = self
            .velocity
            .lock()
            .map_err(|_| String::from("velocity tracker is unavailable"))?;
        if tracker.len() > 10_000 {
            tracker.retain(|_, entries| {
                entries
                    .iter()
                    .any(|entry| now.duration_since(*entry) < VELOCITY_WINDOW)
            });
        }
        let entries = tracker.entry(key).or_default();
        entries.retain(|entry| now.duration_since(*entry) < VELOCITY_WINDOW);

        if entries.len() >= VELOCITY_MAX {
            return Err(String::from("too many lookups for that account"));
        }
        entries.push(now);
        Ok(())
    }
}

fn money_to_minor(money: Money) -> Option<u64> {
    let factor = Decimal::from(10u64.pow(money.currency().exponent()));
    (money.amount() * factor).round().to_u64()
}

fn sanitize_error(error: ProviderError) -> ProviderError {
    ProviderError::new(error.kind, privacy::scrub_identifier(&error.message))
}
