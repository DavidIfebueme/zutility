use aes_gcm::aead::{Aead, Nonce, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use uuid::Uuid;

pub const ENVELOPE_VERSION: u8 = 1;
const DOMAIN: &str = "zu-secret-v1";
const NONCE_LEN: usize = 12;
const DEK_LEN: usize = 32;
const TAG_LEN: usize = 16;
const DEK_WRAPPED_LEN: usize = DEK_LEN + TAG_LEN;
const MIN_BLOB_LEN: usize = 1 + NONCE_LEN + NONCE_LEN + DEK_WRAPPED_LEN + TAG_LEN;

#[derive(Debug, thiserror::Error)]
pub enum SecretsError {
    #[error("secrets key file: {0}")]
    KeyFile(String),
    #[error("the sealed value is malformed")]
    Malformed,
    #[error("the sealed value could not be opened")]
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretField {
    ServiceRef,
    DeliveryToken,
    MaskedCustomerName,
    CustomerName,
    Inputs,
    GiftFallbackServiceRef,
    GiftClaimedServiceRef,
    GiftClaimedCustomerName,
}

impl SecretField {
    fn aad_name(self) -> &'static str {
        match self {
            Self::ServiceRef => "service_ref",
            Self::DeliveryToken => "delivery_token",
            Self::MaskedCustomerName => "masked_customer_name",
            Self::CustomerName => "customer_name",
            Self::Inputs => "inputs",
            Self::GiftFallbackServiceRef => "gift_fallback_service_ref",
            Self::GiftClaimedServiceRef => "gift_claimed_service_ref",
            Self::GiftClaimedCustomerName => "gift_claimed_customer_name",
        }
    }
}

pub struct Secrets {
    kek: Aes256Gcm,
    hmac: Hmac<Sha256>,
}

impl Secrets {
    pub fn from_files(kek_path: &str, hmac_path: &str) -> Result<Self, SecretsError> {
        let kek = load_key_file(kek_path)?;
        let hmac_key = load_key_file(hmac_path)?;
        Self::new(kek, hmac_key)
    }

    pub fn new(kek: [u8; 32], hmac_key: [u8; 32]) -> Result<Self, SecretsError> {
        let kek_cipher = Aes256Gcm::new_from_slice(&kek)
            .map_err(|_| SecretsError::KeyFile(String::from("the wrapping key is invalid")))?;
        let hmac = Hmac::<Sha256>::new_from_slice(&hmac_key)
            .map_err(|_| SecretsError::KeyFile(String::from("the blind index key is invalid")))?;

        Ok(Self {
            kek: kek_cipher,
            hmac,
        })
    }

    pub fn seal(
        &self,
        order_id: Uuid,
        field: SecretField,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, SecretsError> {
        let aad = aad(order_id, field);
        let dek: [u8; DEK_LEN] = rand::random();
        let ct_nonce: [u8; NONCE_LEN] = rand::random();

        let dek_cipher = Aes256Gcm::new_from_slice(&dek).map_err(|_| SecretsError::Open)?;
        let ciphertext = dek_cipher
            .encrypt(
                &Nonce::<Aes256Gcm>::from(ct_nonce),
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| SecretsError::Open)?;

        let wrap_nonce: [u8; NONCE_LEN] = rand::random();
        let wrapped_dek = self
            .kek
            .encrypt(
                &Nonce::<Aes256Gcm>::from(wrap_nonce),
                Payload {
                    msg: &dek,
                    aad: &aad,
                },
            )
            .map_err(|_| SecretsError::Open)?;

        let mut blob = Vec::with_capacity(MIN_BLOB_LEN + plaintext.len());
        blob.push(ENVELOPE_VERSION);
        blob.extend_from_slice(&ct_nonce);
        blob.extend_from_slice(&wrap_nonce);
        blob.extend_from_slice(&wrapped_dek);
        blob.extend_from_slice(&ciphertext);
        Ok(blob)
    }

    pub fn open(
        &self,
        order_id: Uuid,
        field: SecretField,
        blob: &[u8],
    ) -> Result<Vec<u8>, SecretsError> {
        if blob.len() < MIN_BLOB_LEN {
            return Err(SecretsError::Malformed);
        }

        let version = blob[0];
        if version != ENVELOPE_VERSION {
            return Err(SecretsError::Malformed);
        }

        let ct_nonce_end = 1 + NONCE_LEN;
        let wrap_nonce_end = ct_nonce_end + NONCE_LEN;
        let wrapped_end = wrap_nonce_end + DEK_WRAPPED_LEN;

        let ct_nonce: [u8; NONCE_LEN] = blob[1..ct_nonce_end]
            .try_into()
            .map_err(|_| SecretsError::Malformed)?;
        let wrap_nonce: [u8; NONCE_LEN] = blob[ct_nonce_end..wrap_nonce_end]
            .try_into()
            .map_err(|_| SecretsError::Malformed)?;
        let wrapped_dek = &blob[wrap_nonce_end..wrapped_end];
        let ciphertext = &blob[wrapped_end..];

        let aad = aad(order_id, field);
        let dek = self
            .kek
            .decrypt(
                &Nonce::<Aes256Gcm>::from(wrap_nonce),
                Payload {
                    msg: wrapped_dek,
                    aad: &aad,
                },
            )
            .map_err(|_| SecretsError::Open)?;
        let dek: [u8; DEK_LEN] = dek.as_slice().try_into().map_err(|_| SecretsError::Open)?;

        let dek_cipher = Aes256Gcm::new_from_slice(&dek).map_err(|_| SecretsError::Open)?;
        dek_cipher
            .decrypt(
                &Nonce::<Aes256Gcm>::from(ct_nonce),
                Payload {
                    msg: ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| SecretsError::Open)
    }

    pub fn blind_index(&self, value: &str) -> [u8; 32] {
        let mut mac = self.hmac.clone();
        mac.update(value.trim().as_bytes());
        let digest = mac.finalize().into_bytes();

        let mut index = [0u8; 32];
        for (slot, byte) in index.iter_mut().zip(digest.iter()) {
            *slot = *byte;
        }
        index
    }
}

fn aad(order_id: Uuid, field: SecretField) -> Vec<u8> {
    let order = order_id.to_string();
    let parts = [DOMAIN, order.as_str(), field.aad_name()];

    let mut encoded = Vec::new();
    for part in parts {
        let bytes = part.as_bytes();
        let length = u16::try_from(bytes.len()).unwrap_or(u16::MAX);
        encoded.extend_from_slice(&length.to_be_bytes());
        encoded.extend_from_slice(&bytes[..usize::from(length)]);
    }
    encoded
}

fn load_key_file(path: &str) -> Result<[u8; 32], SecretsError> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| SecretsError::KeyFile(format!("{path}: {error}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode() & 0o777;
        if mode != 0o400 {
            return Err(SecretsError::KeyFile(format!(
                "{path} must have mode 0400, found {mode:o}"
            )));
        }
    }
    #[cfg(not(unix))]
    let _ = metadata;

    let contents = std::fs::read_to_string(path)
        .map_err(|error| SecretsError::KeyFile(format!("{path}: {error}")))?;
    let bytes = BASE64
        .decode(contents.trim())
        .map_err(|_| SecretsError::KeyFile(String::from("the key must be base64")))?;

    <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|_| SecretsError::KeyFile(String::from("the key must be 32 bytes")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Secrets {
        Secrets::new([7u8; 32], [11u8; 32]).expect("fixed keys are valid")
    }

    fn other_keys() -> Secrets {
        Secrets::new([9u8; 32], [13u8; 32]).expect("fixed keys are valid")
    }

    #[test]
    fn round_trips_a_value() {
        let order_id = Uuid::new_v4();
        let blob = keys()
            .seal(order_id, SecretField::ServiceRef, b"171523991694")
            .expect("seal");

        let opened = keys()
            .open(order_id, SecretField::ServiceRef, &blob)
            .expect("open");
        assert_eq!(opened, b"171523991694");
    }

    #[test]
    fn each_seal_produces_a_distinct_blob() {
        let order_id = Uuid::new_v4();
        let first = keys()
            .seal(order_id, SecretField::DeliveryToken, b"token")
            .expect("seal");
        let second = keys()
            .seal(order_id, SecretField::DeliveryToken, b"token")
            .expect("seal");

        assert_ne!(first, second);
    }

    #[test]
    fn a_wrong_order_id_is_rejected() {
        let order_id = Uuid::new_v4();
        let blob = keys()
            .seal(order_id, SecretField::ServiceRef, b"171523991694")
            .expect("seal");

        let outcome = keys().open(Uuid::new_v4(), SecretField::ServiceRef, &blob);
        assert!(matches!(outcome, Err(SecretsError::Open)));
    }

    #[test]
    fn a_wrong_field_is_rejected() {
        let order_id = Uuid::new_v4();
        let blob = keys()
            .seal(order_id, SecretField::ServiceRef, b"171523991694")
            .expect("seal");

        let outcome = keys().open(order_id, SecretField::DeliveryToken, &blob);
        assert!(matches!(outcome, Err(SecretsError::Open)));
    }

    #[test]
    fn a_wrong_key_is_rejected() {
        let order_id = Uuid::new_v4();
        let blob = keys()
            .seal(order_id, SecretField::Inputs, b"{}")
            .expect("seal");

        let outcome = other_keys().open(order_id, SecretField::Inputs, &blob);
        assert!(matches!(outcome, Err(SecretsError::Open)));
    }

    #[test]
    fn a_truncated_blob_is_rejected() {
        let order_id = Uuid::new_v4();
        let blob = keys()
            .seal(order_id, SecretField::DeliveryToken, b"token")
            .expect("seal");

        assert!(
            keys()
                .open(
                    order_id,
                    SecretField::DeliveryToken,
                    &blob[..blob.len() - 1]
                )
                .is_err()
        );
        assert!(matches!(
            keys().open(order_id, SecretField::DeliveryToken, &blob[..40]),
            Err(SecretsError::Malformed)
        ));
        assert!(matches!(
            keys().open(order_id, SecretField::DeliveryToken, &[]),
            Err(SecretsError::Malformed)
        ));
    }

    #[test]
    fn a_tampered_ciphertext_is_rejected() {
        let order_id = Uuid::new_v4();
        let mut blob = keys()
            .seal(order_id, SecretField::DeliveryToken, b"token")
            .expect("seal");
        let last = blob.len() - 1;
        blob[last] ^= 0xff;

        let outcome = keys().open(order_id, SecretField::DeliveryToken, &blob);
        assert!(matches!(outcome, Err(SecretsError::Open)));
    }

    #[test]
    fn an_unknown_version_is_rejected() {
        let order_id = Uuid::new_v4();
        let mut blob = keys()
            .seal(order_id, SecretField::DeliveryToken, b"token")
            .expect("seal");
        blob[0] = 2;

        let outcome = keys().open(order_id, SecretField::DeliveryToken, &blob);
        assert!(matches!(outcome, Err(SecretsError::Malformed)));
    }

    #[test]
    fn a_key_file_with_the_wrong_length_is_refused() {
        let path = write_key_file(&BASE64.encode([3u8; 48]));

        let outcome = Secrets::from_files(&path, &path);
        assert!(matches!(outcome, Err(SecretsError::KeyFile(_))));
    }

    #[test]
    fn a_key_file_with_a_loose_mode_is_refused() {
        let path = std::env::temp_dir().join(format!("zu-secrets-loose-{}", Uuid::new_v4()));
        std::fs::write(&path, BASE64.encode([5u8; 32])).expect("write key file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .expect("set mode");
        }

        let outcome = Secrets::from_files(&path.to_string_lossy(), &path.to_string_lossy());
        assert!(matches!(outcome, Err(SecretsError::KeyFile(_))));
    }

    #[test]
    fn key_files_are_loaded() {
        let path = write_key_file(&BASE64.encode([7u8; 32]));
        let secrets = Secrets::from_files(&path, &path).expect("load key files");

        let order_id = Uuid::new_v4();
        let blob = secrets
            .seal(order_id, SecretField::Inputs, b"{}")
            .expect("seal");
        assert_eq!(
            secrets
                .open(order_id, SecretField::Inputs, &blob)
                .expect("open"),
            b"{}"
        );
    }

    #[cfg(unix)]
    fn write_key_file(encoded: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("zu-secrets-key-{}", Uuid::new_v4()));
        std::fs::write(&path, encoded).expect("write key file");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).expect("set mode");
        path.to_string_lossy().into_owned()
    }

    #[cfg(not(unix))]
    fn write_key_file(encoded: &str) -> String {
        let path = std::env::temp_dir().join(format!("zu-secrets-key-{}", Uuid::new_v4()));
        std::fs::write(&path, encoded).expect("write key file");
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn blind_index_is_stable_and_keyed() {
        let first = keys().blind_index("171523991694");
        let second = keys().blind_index("171523991694");
        assert_eq!(first, second);

        assert_eq!(first, keys().blind_index(" 171523991694 "));
        assert_ne!(first, keys().blind_index("171523991695"));
        assert_ne!(first, other_keys().blind_index("171523991694"));
    }
}
