use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hpke::{
    Deserializable, Kem as KemTrait, OpModeR, OpModeS, Serializable,
    aead::{Aead, AesGcm256},
    kdf::{HkdfSha256, Kdf as KdfTrait},
    kem::X25519HkdfSha256,
    setup_receiver, setup_sender,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const AAD_DOMAIN: &str = "zu-hpke-v1";
pub const ATTEST_DOMAIN: &str = "zu-attest-v1";
pub const ENC_BYTES: usize = 32;

type AeadAlg = AesGcm256;
type KdfAlg = HkdfSha256;
type KemAlg = X25519HkdfSha256;

#[derive(Debug, Error)]
pub enum SealedError {
    #[error("sealed payload is malformed")]
    Malformed,
    #[error("sealed payload could not be opened")]
    Open,
    #[error("sealed key file is unusable: {0}")]
    KeyFile(String),
    #[error("attestation is invalid")]
    Attestation,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedValidateRelay {
    pub intent_id: String,
    pub utility_type: String,
    pub utility_slug: String,
    pub country_iso2: String,
    pub meter_type: Option<String>,
    pub aad: String,
    pub kid: String,
    pub enc: String,
    pub ciphertext: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedValidateResult {
    pub valid: bool,
    pub masked_ref: String,
    pub masked_name: Option<String>,
    pub biller_name: Option<String>,
    pub amount_minor: Option<i64>,
    pub expires_at: i64,
    pub attestation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedPurchaseRelay {
    pub order_id: uuid::Uuid,
    pub request_id: String,
    pub provider: String,
    pub failover_provider: Option<String>,
    pub provider_product_id: String,
    pub utility_type: String,
    pub utility_slug: String,
    pub variation_code: Option<String>,
    pub meter_type: Option<String>,
    pub cost_ngn: crate::domain::money::Money,
    pub settlement: crate::domain::money::Money,
    pub amount_minor: i64,
    pub zec_amount: rust_decimal::Decimal,
    pub external_id: String,
    pub aad: String,
    pub kid: String,
    pub enc: String,
    pub ciphertext: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedPurchaseResult {
    #[serde(default)]
    pub provider: Option<String>,
    pub status: crate::integrations::utility_provider::ProviderTxnStatus,
    pub provider_reference: String,
    pub provider_request_id: String,
    pub token: Option<String>,
    pub safe_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedRevealRelay {
    pub kid: String,
    pub aad: String,
    pub blob: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedRevealResult {
    pub service_ref: String,
    pub inputs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct SealedPlaintext {
    pub service_ref: String,
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct AadFields<'a> {
    pub intent_id: &'a str,
    pub nonce_hex: &'a str,
    pub user_id: &'a str,
    pub product_id: &'a str,
    pub utility_slug: &'a str,
    pub country_iso2: &'a str,
    pub variation_code: Option<&'a str>,
    pub meter_type: Option<&'a str>,
    pub amount_minor: i64,
    pub currency: &'a str,
    pub kid: &'a str,
    pub intent_created_at: i64,
}

impl AadFields<'_> {
    pub fn encode(&self) -> Vec<u8> {
        encode_fields(&[
            AAD_DOMAIN,
            self.intent_id,
            self.nonce_hex,
            self.user_id,
            self.product_id,
            self.utility_slug,
            self.country_iso2,
            self.variation_code.unwrap_or_default(),
            self.meter_type.unwrap_or_default(),
            &self.amount_minor.to_string(),
            self.currency,
            self.kid,
            &self.intent_created_at.to_string(),
        ])
    }
}

#[derive(Debug, Clone)]
pub struct AttestationFields<'a> {
    pub intent_id: &'a str,
    pub kid: &'a str,
    pub ciphertext: &'a [u8],
    pub valid: bool,
    pub masked_ref: &'a str,
    pub masked_name: &'a str,
    pub expires_at: i64,
}

impl AttestationFields<'_> {
    pub fn encode(&self) -> Vec<u8> {
        let ciphertext_hash = sha256_hex(self.ciphertext);
        let name_hash = sha256_hex(self.masked_name.as_bytes());
        encode_fields(&[
            ATTEST_DOMAIN,
            self.intent_id,
            self.kid,
            &ciphertext_hash,
            if self.valid { "1" } else { "0" },
            self.masked_ref,
            &name_hash,
            &self.expires_at.to_string(),
        ])
    }
}

pub fn encode_fields(fields: &[&str]) -> Vec<u8> {
    let mut encoded = Vec::new();
    for field in fields {
        let bytes = field.as_bytes();
        let length = u16::try_from(bytes.len()).unwrap_or(u16::MAX);
        encoded.extend_from_slice(&length.to_be_bytes());
        encoded.extend_from_slice(&bytes[..usize::from(length)]);
    }
    encoded
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn seal(
    recipient_public_key: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, SealedError> {
    let public_key = <KemAlg as KemTrait>::PublicKey::from_bytes(recipient_public_key)
        .map_err(|_| SealedError::KeyFile(String::from("invalid X25519 public key")))?;
    let (enc, mut context) =
        setup_sender::<AeadAlg, KdfAlg, KemAlg>(&OpModeS::Base, &public_key, b"")
            .map_err(|_| SealedError::Open)?;
    let ciphertext = context
        .seal(plaintext, aad)
        .map_err(|_| SealedError::Open)?;

    let mut blob = enc.to_bytes().to_vec();
    blob.extend_from_slice(&ciphertext);
    Ok(blob)
}

pub fn open(recipient_private_key: &[u8], aad: &[u8], blob: &[u8]) -> Result<Vec<u8>, SealedError> {
    open_with::<AeadAlg, KdfAlg, KemAlg>(recipient_private_key, b"", aad, blob)
}

fn open_with<A, Kdf, Kem>(
    recipient_private_key: &[u8],
    info: &[u8],
    aad: &[u8],
    blob: &[u8],
) -> Result<Vec<u8>, SealedError>
where
    A: Aead,
    Kdf: KdfTrait,
    Kem: KemTrait,
{
    if blob.len() <= ENC_BYTES {
        return Err(SealedError::Malformed);
    }

    let private_key = Kem::PrivateKey::from_bytes(recipient_private_key)
        .map_err(|_| SealedError::KeyFile(String::from("invalid X25519 private key")))?;
    let enc = <Kem as KemTrait>::EncappedKey::from_bytes(&blob[..ENC_BYTES])
        .map_err(|_| SealedError::Malformed)?;
    let mut context = setup_receiver::<A, Kdf, Kem>(&OpModeR::Base, &private_key, &enc, info)
        .map_err(|_| SealedError::Open)?;

    context
        .open(&blob[ENC_BYTES..], aad)
        .map_err(|_| SealedError::Open)
}

pub fn sign_attestation(private_key: &[u8; 32], preimage: &[u8]) -> [u8; 64] {
    let signing_key = SigningKey::from_bytes(private_key);
    signing_key.sign(preimage).to_bytes()
}

pub fn verify_attestation(public_key: &[u8], preimage: &[u8], signature: &[u8]) -> bool {
    let Ok(public_key) = <[u8; 32]>::try_from(public_key) else {
        return false;
    };
    let Ok(public_key) = VerifyingKey::from_bytes(&public_key) else {
        return false;
    };
    let Ok(signature) = <[u8; 64]>::try_from(signature) else {
        return false;
    };
    public_key
        .verify_strict(preimage, &Signature::from_bytes(&signature))
        .is_ok()
}

pub fn decode_base64(value: &str) -> Result<Vec<u8>, SealedError> {
    BASE64
        .decode(value.trim())
        .map_err(|_| SealedError::Malformed)
}

pub fn encode_base64(bytes: &[u8]) -> String {
    BASE64.encode(bytes)
}

pub fn split_blob(blob: &[u8]) -> Result<(&[u8], &[u8]), SealedError> {
    if blob.len() <= ENC_BYTES {
        return Err(SealedError::Malformed);
    }
    Ok(blob.split_at(ENC_BYTES))
}

pub fn load_private_key_file(path: &str) -> Result<[u8; 32], SealedError> {
    let metadata = std::fs::metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode() & 0o777;
        if mode != 0o400 {
            return Err(SealedError::KeyFile(format!(
                "{path} must have mode 0400, found {mode:o}"
            )));
        }
    }
    #[cfg(not(unix))]
    let _ = metadata;

    let contents = std::fs::read_to_string(path)?;
    decode_key32(contents.trim())
}

pub fn load_public_key_file(path: &str) -> Result<[u8; 32], SealedError> {
    let contents = std::fs::read_to_string(path)?;
    decode_key32(contents.trim())
}

fn decode_key32(encoded: &str) -> Result<[u8; 32], SealedError> {
    let bytes = BASE64.decode(encoded).map_err(|_| SealedError::Malformed)?;
    <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|_| SealedError::KeyFile(String::from("key must be 32 bytes")))
}

pub fn derive_public_key(private_key: &[u8; 32]) -> Result<[u8; 32], SealedError> {
    let private_key = <KemAlg as KemTrait>::PrivateKey::from_bytes(private_key)
        .map_err(|_| SealedError::KeyFile(String::from("invalid X25519 private key")))?;
    let public_key = KemAlg::sk_to_pk(&private_key).to_bytes();
    <[u8; 32]>::try_from(public_key.as_slice())
        .map_err(|_| SealedError::KeyFile(String::from("invalid X25519 public key")))
}

pub fn attestation_public_key(private_key: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(private_key)
        .verifying_key()
        .to_bytes()
}

pub fn encode_plaintext(plaintext: &SealedPlaintext) -> Result<Vec<u8>, SealedError> {
    serde_json::to_vec(plaintext).map_err(|_| SealedError::Malformed)
}

pub fn decode_plaintext(bytes: &[u8]) -> Result<SealedPlaintext, SealedError> {
    serde_json::from_slice(bytes).map_err(|_| SealedError::Malformed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_encoding_uses_big_endian_lengths() {
        assert_eq!(
            hex::encode(encode_fields(&["ab", "", "cde"])),
            "0002616200000003636465"
        );
    }

    #[test]
    fn rfc9180_aes128_vector_opens() {
        let private_key =
            hex::decode("4612c550263fc8ad58375df3f557aac531d26850903e55a9f23f21d8534e8ac8")
                .expect("hex");
        let enc = hex::decode("37fda3567bdbd628e88668c3c8d7e97d1d1253b6d4ea6d44c150f741f1bf4431")
            .expect("hex");
        let ciphertext = hex::decode(
            "f938558b5d72f1a23810b4be2ab4f84331acc02fc97babc53a52ae8218a355a96d8770ac83d07bea87e13c512a",
        )
        .expect("hex");
        let aad = hex::decode("436f756e742d30").expect("hex");
        let info = hex::decode("4f6465206f6e2061204772656369616e2055726e").expect("info");
        let mut blob = enc;
        blob.extend_from_slice(&ciphertext);

        let opened =
            open_with::<hpke::aead::AesGcm128, KdfAlg, KemAlg>(&private_key, &info, &aad, &blob)
                .expect("rfc vector opens");
        assert_eq!(
            hex::encode(opened),
            "4265617574792069732074727574682c20747275746820626561757479"
        );
    }

    #[test]
    fn seal_and_open_round_trip() {
        let private_key = [9u8; 32];
        let public_key = derive_public_key(&private_key).expect("public key");
        let aad = encode_fields(&["zu-hpke-v1", "round-trip"]);
        let plaintext = br#"{"service_ref":"08012345678","inputs":{}}"#;

        let blob = seal(&public_key, &aad, plaintext).expect("seal");
        assert_eq!(open(&private_key, &aad, &blob).expect("open"), plaintext);
        assert!(open(&private_key, b"different", &blob).is_err());
    }

    #[test]
    fn aad_vector_matches_the_shared_file() {
        let vector: serde_json::Value =
            serde_json::from_str(include_str!("../../../shared/sealed-dispatch-vectors.json"))
                .expect("vector json");
        let aad = vector["aad"].as_object().expect("aad object");
        let fields = AadFields {
            intent_id: aad["intent_id"].as_str().expect("intent"),
            nonce_hex: aad["nonce_hex"].as_str().expect("nonce"),
            user_id: aad["user_id"].as_str().expect("user"),
            product_id: aad["product_id"].as_str().expect("product"),
            utility_slug: aad["utility_slug"].as_str().expect("slug"),
            country_iso2: aad["country_iso2"].as_str().expect("country"),
            variation_code: aad["variation_code"].as_str(),
            meter_type: aad["meter_type"].as_str(),
            amount_minor: aad["amount_minor"].as_i64().expect("amount"),
            currency: aad["currency"].as_str().expect("currency"),
            kid: aad["kid"].as_str().expect("kid"),
            intent_created_at: aad["intent_created_at"].as_i64().expect("created"),
        };
        assert_eq!(
            hex::encode(fields.encode()),
            vector["aad_hex"].as_str().expect("aad hex")
        );

        let attest = vector["attestation"].as_object().expect("attestation");
        let ciphertext = hex::decode(attest["ciphertext_hex"].as_str().expect("ct")).expect("hex");
        let preimage = AttestationFields {
            intent_id: attest["intent_id"].as_str().expect("intent"),
            kid: attest["kid"].as_str().expect("kid"),
            ciphertext: &ciphertext,
            valid: attest["valid"].as_bool().expect("valid"),
            masked_ref: attest["masked_ref"].as_str().expect("ref"),
            masked_name: attest["masked_name"].as_str().expect("name"),
            expires_at: attest["expires_at"].as_i64().expect("expires"),
        };
        assert_eq!(
            hex::encode(preimage.encode()),
            vector["attestation_hex"].as_str().expect("attest hex")
        );
    }
    #[test]
    fn a_tampered_aad_does_not_open() {
        let private_key = [11u8; 32];
        let public_key = derive_public_key(&private_key).expect("public key");
        let aad = encode_fields(&["zu-hpke-v1", "one"]);
        let blob = seal(&public_key, &aad, b"secret").expect("seal");

        assert!(open(&private_key, &encode_fields(&["zu-hpke-v1", "two"]), &blob).is_err());
    }

    #[test]
    fn a_wrong_key_does_not_open() {
        let private_key = [11u8; 32];
        let other_key = [12u8; 32];
        let public_key = derive_public_key(&private_key).expect("public key");
        let blob = seal(&public_key, b"aad", b"secret").expect("seal");

        assert!(open(&other_key, b"aad", &blob).is_err());
    }

    #[test]
    fn an_attestation_rejects_a_tampered_field() {
        let signing_key = [3u8; 32];
        let verifying_key = attestation_public_key(&signing_key);
        let signature_for = |masked_ref: &str| {
            AttestationFields {
                intent_id: "intent",
                kid: "kid",
                ciphertext: b"ciphertext",
                valid: true,
                masked_ref,
                masked_name: "A*a L******e",
                expires_at: 1_765_000_300,
            }
            .encode()
        };

        let original = signature_for("080*****678");
        let signature = sign_attestation(&signing_key, &original);
        assert!(verify_attestation(&verifying_key, &original, &signature));
        assert!(!verify_attestation(
            &verifying_key,
            &signature_for("080*****999"),
            &signature
        ));
    }
}
