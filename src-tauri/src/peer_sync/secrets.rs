//! Password-protected local device credentials for peer synchronization.
//!
//! The unlocked identity is held only in memory. Callers must discard it when
//! synchronization is locked or disabled and never log passwords or key data.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::rngs::OsRng;
use rand::RngCore;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use super::provenance;
use super::transport::DeviceIdentity;

const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const MAX_SEALED_LEN: usize = 64 * 1024;
const MAX_PASSWORD_BYTES: usize = 1024;
const DOMAIN: &[u8] = b"TimeLens peer synchronization device credentials v1";

#[derive(Debug)]
pub enum SecretsError {
    Database(rusqlite::Error),
    InvalidPassword,
    AlreadyExists,
    MissingIdentity,
    InvalidCredentials,
    CorruptIdentity,
    Crypto,
}

impl std::fmt::Display for SecretsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Database(error) => write!(f, "identity database error: {error}"),
            Self::InvalidPassword => f.write_str("password must be 12 to 1024 bytes"),
            Self::AlreadyExists => f.write_str("device identity already exists"),
            Self::MissingIdentity => f.write_str("device identity does not exist"),
            Self::InvalidCredentials => f.write_str("incorrect password or damaged credentials"),
            Self::CorruptIdentity => f.write_str("device credentials are invalid"),
            Self::Crypto => f.write_str("device credential operation failed"),
        }
    }
}

impl std::error::Error for SecretsError {}

impl From<rusqlite::Error> for SecretsError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentityPayload {
    ca: Vec<u8>,
    certificate: Vec<u8>,
    tls_key: Vec<u8>,
    signing_key: Vec<u8>,
}

impl Drop for IdentityPayload {
    fn drop(&mut self) {
        self.tls_key.zeroize();
        self.signing_key.zeroize();
    }
}

pub struct UnlockedIdentity {
    tls: DeviceIdentity,
    signing_key: Ed25519KeyPair,
}

impl UnlockedIdentity {
    pub fn tls(&self) -> &DeviceIdentity {
        &self.tls
    }

    pub fn signing_key(&self) -> &Ed25519KeyPair {
        &self.signing_key
    }

    pub fn device_id(&self) -> Result<String, SecretsError> {
        provenance::origin_id(self.signing_key.public_key().as_ref())
            .map_err(|_| SecretsError::CorruptIdentity)
    }
}

/// Creates the credential table. Invoke from the profile's schema migration.
pub fn init(conn: &Connection) -> Result<(), SecretsError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS peer_sync_identity (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            version INTEGER NOT NULL CHECK (version = 1),
            salt BLOB NOT NULL,
            nonce BLOB NOT NULL,
            ciphertext BLOB NOT NULL
         );",
    )?;
    Ok(())
}

fn password_valid(password: &str) -> bool {
    (12..=MAX_PASSWORD_BYTES).contains(&password.len())
}

fn derive_key(password: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>, SecretsError> {
    if password.len() > MAX_PASSWORD_BYTES || salt.len() != SALT_LEN {
        return Err(SecretsError::InvalidCredentials);
    }
    let params = Params::new(65_536, 3, 1, Some(32)).map_err(|_| SecretsError::Crypto)?;
    let kdf = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0; 32]);
    kdf.hash_password_into(password.as_bytes(), salt, key.as_mut())
        .map_err(|_| SecretsError::Crypto)?;
    Ok(key)
}

fn seal(
    payload: &IdentityPayload,
    password: &str,
) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>), SecretsError> {
    let mut salt = [0; SALT_LEN];
    let mut nonce = [0; NONCE_LEN];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce);
    let key = derive_key(password, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(key.as_ref()).map_err(|_| SecretsError::Crypto)?;
    let plaintext = Zeroizing::new(serde_json::to_vec(payload).map_err(|_| SecretsError::Crypto)?);
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &plaintext,
                aad: DOMAIN,
            },
        )
        .map_err(|_| SecretsError::Crypto)?;
    if ciphertext.len() > MAX_SEALED_LEN {
        return Err(SecretsError::Crypto);
    }
    Ok((salt.to_vec(), nonce.to_vec(), ciphertext))
}

/// Creates a new device identity. Existing credentials are never overwritten.
pub fn create(conn: &Connection, password: &str) -> Result<UnlockedIdentity, SecretsError> {
    if !password_valid(password) {
        return Err(SecretsError::InvalidPassword);
    }
    let tls = DeviceIdentity::generate().map_err(|_| SecretsError::Crypto)?;
    let encoded =
        Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| SecretsError::Crypto)?;
    let signing_key =
        Ed25519KeyPair::from_pkcs8(encoded.as_ref()).map_err(|_| SecretsError::Crypto)?;
    let payload = IdentityPayload {
        ca: tls.ca_der().to_vec(),
        certificate: tls.certificate_der().to_vec(),
        tls_key: tls.private_key_der().to_vec(),
        signing_key: encoded.as_ref().to_vec(),
    };
    let (salt, nonce, ciphertext) = seal(&payload, password)?;
    let inserted = conn.execute(
        "INSERT INTO peer_sync_identity (id, version, salt, nonce, ciphertext)
         VALUES (1, 1, ?1, ?2, ?3) ON CONFLICT(id) DO NOTHING",
        params![salt, nonce, ciphertext],
    )?;
    if inserted != 1 {
        return Err(SecretsError::AlreadyExists);
    }
    Ok(UnlockedIdentity { tls, signing_key })
}

fn open_payload(conn: &Connection, password: &str) -> Result<IdentityPayload, SecretsError> {
    let row: Option<(i64, Vec<u8>, Vec<u8>, Vec<u8>)> = conn
        .query_row(
            "SELECT version, salt, nonce, ciphertext FROM peer_sync_identity WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let (version, salt, nonce, ciphertext) = row.ok_or(SecretsError::MissingIdentity)?;
    if version != 1
        || salt.len() != SALT_LEN
        || nonce.len() != NONCE_LEN
        || ciphertext.len() > MAX_SEALED_LEN
    {
        return Err(SecretsError::CorruptIdentity);
    }
    let key = derive_key(password, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(key.as_ref()).map_err(|_| SecretsError::Crypto)?;
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &ciphertext,
                    aad: DOMAIN,
                },
            )
            .map_err(|_| SecretsError::InvalidCredentials)?,
    );
    serde_json::from_slice(&plaintext).map_err(|_| SecretsError::CorruptIdentity)
}

fn identity_from_payload(payload: &IdentityPayload) -> Result<UnlockedIdentity, SecretsError> {
    let signing_key = Ed25519KeyPair::from_pkcs8(&payload.signing_key)
        .map_err(|_| SecretsError::CorruptIdentity)?;
    let tls = DeviceIdentity::from_der(
        payload.ca.clone(),
        payload.certificate.clone(),
        payload.tls_key.clone(),
    );
    Ok(UnlockedIdentity { tls, signing_key })
}

/// Unlocks the device identity; wrong passwords and modified ciphertext fail closed.
pub fn unlock(conn: &Connection, password: &str) -> Result<UnlockedIdentity, SecretsError> {
    identity_from_payload(&open_payload(conn, password)?)
}

/// Replaces the TLS certificate and key without changing the event-signing identity.
/// The caller must stop active connections and serialize identity changes.
pub fn rotate_tls(
    conn: &Connection,
    password: &str,
    expected_device_id: &str,
) -> Result<UnlockedIdentity, SecretsError> {
    let mut payload = open_payload(conn, password)?;
    if identity_from_payload(&payload)?.device_id()? != expected_device_id {
        return Err(SecretsError::CorruptIdentity);
    }
    let tls = DeviceIdentity::generate().map_err(|_| SecretsError::Crypto)?;
    payload.ca = tls.ca_der().to_vec();
    payload.certificate = tls.certificate_der().to_vec();
    payload.tls_key.zeroize();
    payload.tls_key = tls.private_key_der().to_vec();
    let updated_identity = identity_from_payload(&payload)?;
    let (salt, nonce, ciphertext) = seal(&payload, password)?;
    let updated = conn.execute(
        "UPDATE peer_sync_identity SET salt = ?1, nonce = ?2, ciphertext = ?3 WHERE id = 1",
        params![salt, nonce, ciphertext],
    )?;
    if updated != 1 {
        return Err(SecretsError::MissingIdentity);
    }
    Ok(updated_identity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_encrypted_and_survives_unlock() {
        let conn = Connection::open_in_memory().unwrap();
        init(&conn).unwrap();
        let identity = create(&conn, "a sufficiently long password").unwrap();
        let id = identity.device_id().unwrap();
        let (salt, nonce, ciphertext): (Vec<u8>, Vec<u8>, Vec<u8>) = conn
            .query_row(
                "SELECT salt, nonce, ciphertext FROM peer_sync_identity",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(salt.len(), SALT_LEN);
        assert_eq!(nonce.len(), NONCE_LEN);
        assert!(!ciphertext
            .windows(identity.tls().private_key_der().len())
            .any(|window| window == identity.tls().private_key_der()));
        assert!(matches!(
            unlock(&conn, "wrong password"),
            Err(SecretsError::InvalidCredentials)
        ));
        let restored = unlock(&conn, "a sufficiently long password").unwrap();
        assert_eq!(restored.device_id().unwrap(), id);
        assert_eq!(
            restored.tls().certificate_der(),
            identity.tls().certificate_der()
        );
        assert!(matches!(
            create(&conn, "a sufficiently long password"),
            Err(SecretsError::AlreadyExists)
        ));
    }

    #[test]
    fn damaged_ciphertext_and_short_password_fail_closed() {
        let conn = Connection::open_in_memory().unwrap();
        init(&conn).unwrap();
        assert!(matches!(
            create(&conn, "short"),
            Err(SecretsError::InvalidPassword)
        ));
        assert!(matches!(
            unlock(&conn, "anything"),
            Err(SecretsError::MissingIdentity)
        ));
        create(&conn, "a sufficiently long password").unwrap();
        conn.execute("UPDATE peer_sync_identity SET ciphertext = x'00'", [])
            .unwrap();
        assert!(matches!(
            unlock(&conn, "a sufficiently long password"),
            Err(SecretsError::InvalidCredentials)
        ));
    }
}
