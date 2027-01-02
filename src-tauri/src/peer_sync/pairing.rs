//! Local account and explicit, one-time device pairing.
//!
//! The caller must obtain explicit consent in a trusted local UI, independently
//! compare all full fingerprints, and use the exact peer-pinned connection from
//! `transport::connect` or `transport::accept`. A remote confirmation must be
//! received on that same authenticated connection; this module does not read the
//! network or establish that a UI action actually occurred. Neither passwords nor
//! password hashes are sent to peers. Network input must be size-limited before
//! deserialization.
//!
//! Trust and revocation are local to this database. The caller must close active
//! connections and recheck authorization after revocation. Protect this database
//! against unauthorized local modification and rollback. Clock rollback, backup
//! restore, multiple devices, and compromised local processes require additional
//! policy outside this module.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Algorithm, Argon2, Params, Version,
};
use rand::{rngs::OsRng, RngCore};
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use rustls::{
    client::{verify_server_cert_signed_by_trust_anchor, verify_server_name},
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::ParsedCertificate,
    RootCertStore,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_rustls::TlsStream;

use super::{handshake, provenance, transport};

const REQUEST_TTL: i64 = 120;
const MAX_PENDING: i64 = 16;
const MAX_CERT_BYTES: usize = 16 * 1024;
const CONFIRMATION_DOMAIN: &[u8] = b"TimeLens pairing remote confirmation v1\0";
const SERVER_NAME: &str = "device.timelens.invalid";

#[derive(Debug)]
pub enum PairingError {
    Database(rusqlite::Error),
    InvalidInput,
    InvalidIdentity,
    InvalidState,
    InvalidCredentials,
    Throttled,
    NotFound,
    Expired,
    LimitReached,
    AlreadyExists,
    Clock,
}

impl From<rusqlite::Error> for PairingError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

impl std::fmt::Display for PairingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Database(error) => write!(f, "pairing database error: {error}"),
            Self::InvalidInput => f.write_str("invalid account or pairing input"),
            Self::InvalidIdentity => f.write_str("invalid or mismatched peer identity"),
            Self::InvalidState => f.write_str("invalid pairing state"),
            Self::InvalidCredentials => f.write_str("invalid credentials"),
            Self::Throttled => f.write_str("authentication temporarily throttled"),
            Self::NotFound => f.write_str("pairing or peer not found"),
            Self::Expired => f.write_str("pairing request expired"),
            Self::LimitReached => f.write_str("too many pending pairing requests"),
            Self::AlreadyExists => f.write_str("account, pairing, or peer already exists"),
            Self::Clock => f.write_str("system clock unavailable"),
        }
    }
}

impl std::error::Error for PairingError {}

/// Complete public fingerprints to compare out of band on both devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fingerprints {
    pub tls_ca_sha256: String,
    pub tls_leaf_sha256: String,
    pub origin_key_sha256: String,
}

/// One local request; it grants no permission by itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingOffer {
    pub request_id: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub tls_ca_der: Vec<u8>,
    pub tls_leaf_der: Vec<u8>,
    pub origin_public_key: Vec<u8>,
}

impl PairingOffer {
    pub fn fingerprints(&self) -> Fingerprints {
        Fingerprints {
            tls_ca_sha256: hex::encode(Sha256::digest(&self.tls_ca_der)),
            tls_leaf_sha256: hex::encode(Sha256::digest(&self.tls_leaf_der)),
            origin_key_sha256: hex::encode(Sha256::digest(&self.origin_public_key)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteConfirmation {
    pub request_id: String,
    pub signature: Vec<u8>,
}

/// A locally trusted device. Authorization of forwarded events is separate.
pub struct TrustedDevice {
    pub origin_id: String,
    pub origin_public_key: Vec<u8>,
    pub tls: transport::TrustedPeer,
}

pub struct TrustedDeviceListing {
    pub devices: Vec<TrustedDevice>,
    pub invalid_origins: Vec<String>,
}

fn now_seconds() -> Result<i64, PairingError> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| PairingError::Clock)?
        .as_secs();
    i64::try_from(seconds).map_err(|_| PairingError::Clock)
}

fn password_hasher() -> Result<Argon2<'static>, PairingError> {
    let params = Params::new(65_536, 3, 1, Some(32)).map_err(|_| PairingError::InvalidState)?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

fn valid_username(username: &str) -> bool {
    (3..=64).contains(&username.len())
        && username
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn valid_password(password: &str) -> bool {
    (12..=1024).contains(&password.len())
}

/// Creates the module's tables; the application owns migration and database lifecycle.
pub fn init(conn: &Connection) -> Result<(), PairingError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS peer_pairing_account (
            singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
            username TEXT NOT NULL,
            password_hash TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS peer_pairing_auth (
            singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
            failures INTEGER NOT NULL CHECK(failures >= 0),
            locked_until INTEGER NOT NULL CHECK(locked_until >= 0)
         );
         CREATE TABLE IF NOT EXISTS peer_pairing_requests (
            request_id TEXT PRIMARY KEY NOT NULL,
            created_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL,
            tls_ca BLOB NOT NULL,
            tls_leaf BLOB NOT NULL UNIQUE,
            origin_key BLOB NOT NULL UNIQUE,
            local_confirmed INTEGER NOT NULL CHECK(local_confirmed IN (0, 1)),
            remote_confirmed INTEGER NOT NULL CHECK(remote_confirmed IN (0, 1))
         );
         CREATE TABLE IF NOT EXISTS peer_pairing_trusted (
            origin_id TEXT PRIMARY KEY NOT NULL,
            tls_ca BLOB NOT NULL,
            tls_leaf BLOB NOT NULL UNIQUE,
            origin_key BLOB NOT NULL UNIQUE,
            revoked INTEGER NOT NULL CHECK(revoked IN (0, 1))
         );",
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO peer_pairing_auth
         SELECT 1, 0, 0 WHERE NOT EXISTS(SELECT 1 FROM peer_pairing_account)",
        [],
    )?;
    let has_auth: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM peer_pairing_auth WHERE singleton = 1)",
        [],
        |r| r.get(0),
    )?;
    if !has_auth {
        return Err(PairingError::InvalidState);
    }
    Ok(())
}

/// Creates the single local account; passwords are never persisted or logged.
pub fn create_account(
    conn: &mut Connection,
    username: &str,
    password: &str,
) -> Result<(), PairingError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    create_account_in_transaction(&tx, username, password)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn create_account_in_transaction(
    conn: &Connection,
    username: &str,
    password: &str,
) -> Result<(), PairingError> {
    if !valid_username(username) || !valid_password(password) {
        return Err(PairingError::InvalidInput);
    }
    let salt = SaltString::generate(&mut OsRng);
    let hash = password_hasher()?
        .hash_password(password.as_bytes(), &salt)
        .map_err(|_| PairingError::InvalidState)?
        .to_string();
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM peer_pairing_account)",
        [],
        |r| r.get(0),
    )?;
    if exists {
        return Err(PairingError::AlreadyExists);
    }
    conn.execute(
        "INSERT INTO peer_pairing_account VALUES (1, ?1, ?2)",
        params![username, hash],
    )?;
    Ok(())
}

fn account_state(conn: &Connection) -> Result<(String, String, i64, i64), PairingError> {
    let (failures, locked_until): (i64, i64) = conn
        .query_row(
            "SELECT failures, locked_until FROM peer_pairing_auth WHERE singleton = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(PairingError::InvalidState)?;
    if failures < 0 || locked_until < 0 {
        return Err(PairingError::InvalidState);
    }
    let (stored_username, stored_hash): (String, String) = conn
        .query_row(
            "SELECT username, password_hash FROM peer_pairing_account WHERE singleton = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(PairingError::InvalidState)?;
    if !valid_username(&stored_username) {
        return Err(PairingError::InvalidState);
    }
    let parsed = PasswordHash::new(&stored_hash).map_err(|_| PairingError::InvalidState)?;
    if parsed.algorithm.as_str() != "argon2id"
        || parsed.version != Some(19)
        || parsed.params.get_decimal("m") != Some(65_536)
        || parsed.params.get_decimal("t") != Some(3)
        || parsed.params.get_decimal("p") != Some(1)
        || parsed.params.iter().count() != 3
        || parsed.salt.as_ref().map(|s| s.as_str().len()).unwrap_or(0) < 16
        || parsed.hash.as_ref().map(|h| h.as_bytes().len()) != Some(32)
    {
        return Err(PairingError::InvalidState);
    }
    Ok((stored_username, stored_hash, failures, locked_until))
}

fn authenticate_tx(
    tx: &Transaction<'_>,
    username: &str,
    password: &str,
    now: i64,
) -> Result<bool, PairingError> {
    let (stored_username, stored_hash, failures, locked_until) = account_state(tx)?;
    if now < 0 {
        return Err(PairingError::InvalidState);
    }
    if now < locked_until {
        return Err(PairingError::Throttled);
    }
    let parsed = PasswordHash::new(&stored_hash).map_err(|_| PairingError::InvalidState)?;
    let password_ok = valid_password(password)
        && password_hasher()?
            .verify_password(password.as_bytes(), &parsed)
            .is_ok();
    if valid_username(username) && stored_username == username && password_ok {
        tx.execute(
            "UPDATE peer_pairing_auth SET failures = 0, locked_until = 0 WHERE singleton = 1",
            [],
        )?;
        Ok(true)
    } else {
        let next = failures.saturating_add(1).min(1_000_000);
        let wait = (1_i64 << (next - 1).min(8) as u32).min(300);
        let locked = now.checked_add(wait).ok_or(PairingError::Clock)?;
        tx.execute(
            "UPDATE peer_pairing_auth SET failures = ?1, locked_until = ?2 WHERE singleton = 1",
            params![next, locked],
        )?;
        Ok(false)
    }
}

fn authenticate_at(
    conn: &mut Connection,
    username: &str,
    password: &str,
    now: i64,
) -> Result<(), PairingError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let authenticated = authenticate_tx(&tx, username, password, now)?;
    tx.commit()?;
    if authenticated {
        Ok(())
    } else {
        Err(PairingError::InvalidCredentials)
    }
}

/// Authenticates locally with persistent, database-wide exponential throttling.
pub fn authenticate(
    conn: &mut Connection,
    username: &str,
    password: &str,
) -> Result<(), PairingError> {
    authenticate_at(conn, username, password, now_seconds()?)
}

fn validate_offer(offer: &PairingOffer, now: i64) -> Result<(), PairingError> {
    if offer.request_id.len() != 64
        || !offer
            .request_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || offer.created_at < 0
        || offer.expires_at.checked_sub(offer.created_at) != Some(REQUEST_TTL)
        || offer.created_at > now
    {
        return Err(PairingError::InvalidState);
    }
    if now >= offer.expires_at {
        return Err(PairingError::Expired);
    }
    if offer.tls_ca_der.is_empty()
        || offer.tls_ca_der.len() > MAX_CERT_BYTES
        || offer.tls_leaf_der.is_empty()
        || offer.tls_leaf_der.len() > MAX_CERT_BYTES
        || provenance::origin_id(&offer.origin_public_key).is_err()
    {
        return Err(PairingError::InvalidIdentity);
    }
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(offer.tls_ca_der.clone()))
        .map_err(|_| PairingError::InvalidIdentity)?;
    let der = CertificateDer::from(offer.tls_leaf_der.as_slice());
    let certificate =
        ParsedCertificate::try_from(&der).map_err(|_| PairingError::InvalidIdentity)?;
    let provider = rustls::crypto::ring::default_provider();
    verify_server_cert_signed_by_trust_anchor(
        &certificate,
        &roots,
        &[],
        UnixTime::since_unix_epoch(Duration::from_secs(now as u64)),
        provider.signature_verification_algorithms.all,
    )
    .map_err(|_| PairingError::InvalidIdentity)?;
    let name = ServerName::try_from(SERVER_NAME).map_err(|_| PairingError::InvalidIdentity)?;
    verify_server_name(&certificate, &name).map_err(|_| PairingError::InvalidIdentity)?;
    Ok(())
}

fn request_at(
    conn: &mut Connection,
    tls: &transport::TrustedPeer,
    origin_public_key: &[u8],
    now: i64,
) -> Result<PairingOffer, PairingError> {
    let mut nonce = [0_u8; 32];
    OsRng.fill_bytes(&mut nonce);
    let offer = PairingOffer {
        request_id: hex::encode(nonce),
        created_at: now,
        expires_at: now.checked_add(REQUEST_TTL).ok_or(PairingError::Clock)?,
        tls_ca_der: tls.ca_der().to_vec(),
        tls_leaf_der: tls.certificate_der().to_vec(),
        origin_public_key: origin_public_key.to_vec(),
    };
    validate_offer(&offer, now)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    account_state(&tx)?;
    tx.execute(
        "DELETE FROM peer_pairing_requests WHERE expires_at <= ?1",
        [now],
    )?;
    let count: i64 = tx.query_row("SELECT COUNT(*) FROM peer_pairing_requests", [], |r| {
        r.get(0)
    })?;
    if count >= MAX_PENDING {
        return Err(PairingError::LimitReached);
    }
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM peer_pairing_requests WHERE tls_leaf = ?1 OR origin_key = ?2)
         OR EXISTS(SELECT 1 FROM peer_pairing_trusted
                   WHERE revoked = 0 AND (tls_leaf = ?1 OR origin_key = ?2))",
        params![offer.tls_leaf_der, offer.origin_public_key],
        |r| r.get(0),
    )?;
    if exists {
        return Err(PairingError::AlreadyExists);
    }
    tx.execute(
        "INSERT INTO peer_pairing_requests VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 0)",
        params![
            offer.request_id,
            offer.created_at,
            offer.expires_at,
            offer.tls_ca_der,
            offer.tls_leaf_der,
            offer.origin_public_key
        ],
    )?;
    tx.commit()?;
    Ok(offer)
}

/// Explicitly starts a short-lived request for exactly one proposed identity.
pub fn request_pairing(
    conn: &mut Connection,
    tls: &transport::TrustedPeer,
    origin_public_key: &[u8],
) -> Result<PairingOffer, PairingError> {
    request_at(conn, tls, origin_public_key, now_seconds()?)
}

fn load_request(
    conn: &Connection,
    request_id: &str,
    now: i64,
) -> Result<(PairingOffer, bool, bool), PairingError> {
    let row = conn
        .query_row(
            "SELECT request_id, created_at, expires_at, tls_ca, tls_leaf, origin_key,
                    local_confirmed, remote_confirmed
             FROM peer_pairing_requests WHERE request_id = ?1",
            [request_id],
            |r| {
                Ok((
                    PairingOffer {
                        request_id: r.get(0)?,
                        created_at: r.get(1)?,
                        expires_at: r.get(2)?,
                        tls_ca_der: r.get(3)?,
                        tls_leaf_der: r.get(4)?,
                        origin_public_key: r.get(5)?,
                    },
                    r.get::<_, i64>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            },
        )
        .optional()?
        .ok_or(PairingError::NotFound)?;
    validate_offer(&row.0, now)?;
    if !(0..=1).contains(&row.1) || !(0..=1).contains(&row.2) {
        return Err(PairingError::InvalidState);
    }
    Ok((row.0, row.1 == 1, row.2 == 1))
}

fn confirm_local_at(
    conn: &mut Connection,
    request_id: &str,
    displayed: &Fingerprints,
    now: i64,
) -> Result<(), PairingError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (offer, local, _) = load_request(&tx, request_id, now)?;
    if local {
        return Err(PairingError::AlreadyExists);
    }
    if &offer.fingerprints() != displayed {
        return Err(PairingError::InvalidIdentity);
    }
    tx.execute(
        "UPDATE peer_pairing_requests SET local_confirmed = 1 WHERE request_id = ?1",
        [request_id],
    )?;
    tx.commit()?;
    Ok(())
}

/// Call only after an explicit local approval and out-of-band comparison of
/// all three full fingerprints displayed from this exact offer.
pub fn confirm_local(
    conn: &mut Connection,
    request_id: &str,
    displayed: &Fingerprints,
) -> Result<(), PairingError> {
    confirm_local_at(conn, request_id, displayed, now_seconds()?)
}

fn confirmation_message(offer: &PairingOffer) -> Result<Vec<u8>, PairingError> {
    let nonce = hex::decode(&offer.request_id).map_err(|_| PairingError::InvalidState)?;
    if nonce.len() != 32 || offer.origin_public_key.len() != 32 {
        return Err(PairingError::InvalidState);
    }
    let mut message = Vec::with_capacity(CONFIRMATION_DOMAIN.len() + 128);
    message.extend_from_slice(CONFIRMATION_DOMAIN);
    message.extend_from_slice(&nonce);
    message.extend_from_slice(&Sha256::digest(&offer.tls_ca_der));
    message.extend_from_slice(&Sha256::digest(&offer.tls_leaf_der));
    message.extend_from_slice(&offer.origin_public_key);
    Ok(message)
}

fn sign_confirmation_at(
    offer: &PairingOffer,
    own_tls: &transport::DeviceIdentity,
    own_origin_key: &Ed25519KeyPair,
    now: i64,
) -> Result<RemoteConfirmation, PairingError> {
    validate_offer(offer, now)?;
    if offer.tls_ca_der != own_tls.ca_der()
        || offer.tls_leaf_der != own_tls.certificate_der()
        || offer.origin_public_key != own_origin_key.public_key().as_ref()
    {
        return Err(PairingError::InvalidIdentity);
    }
    Ok(RemoteConfirmation {
        request_id: offer.request_id.clone(),
        signature: own_origin_key
            .sign(&confirmation_message(offer)?)
            .as_ref()
            .to_vec(),
    })
}

/// On the remote device, call only after its user's explicit consent and
/// out-of-band verification of the requester's identity. The caller must receive
/// the offer and send the result on that same authenticated, peer-pinned TLS
/// connection.
pub fn sign_remote_confirmation_after_consent(
    offer: &PairingOffer,
    own_tls: &transport::DeviceIdentity,
    own_origin_key: &Ed25519KeyPair,
) -> Result<RemoteConfirmation, PairingError> {
    sign_confirmation_at(offer, own_tls, own_origin_key, now_seconds()?)
}

fn confirm_remote_at<S>(
    conn: &mut Connection,
    stream: &TlsStream<S>,
    confirmation: &RemoteConfirmation,
    now: i64,
) -> Result<(), PairingError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (offer, _, remote) = load_request(&tx, &confirmation.request_id, now)?;
    if remote {
        return Err(PairingError::AlreadyExists);
    }
    let state = stream.get_ref().1;
    let leaf = state
        .peer_certificates()
        .and_then(|certs| certs.first())
        .ok_or(PairingError::InvalidIdentity)?;
    if state.is_handshaking()
        || leaf.as_ref() != offer.tls_leaf_der.as_slice()
        || confirmation.signature.len() != 64
    {
        return Err(PairingError::InvalidIdentity);
    }
    UnparsedPublicKey::new(&ED25519, &offer.origin_public_key)
        .verify(&confirmation_message(&offer)?, &confirmation.signature)
        .map_err(|_| PairingError::InvalidIdentity)?;
    tx.execute(
        "UPDATE peer_pairing_requests SET remote_confirmed = 1 WHERE request_id = ?1",
        [&confirmation.request_id],
    )?;
    tx.commit()?;
    Ok(())
}

/// Record confirmation received on this exact connection after the caller
/// verified it was returned by transport with this offer's CA and leaf pinned.
pub fn confirm_remote<S>(
    conn: &mut Connection,
    stream: &TlsStream<S>,
    confirmation: &RemoteConfirmation,
) -> Result<(), PairingError> {
    confirm_remote_at(conn, stream, confirmation, now_seconds()?)
}

/// Explicit local rejection consumes the request, including any remote consent.
pub fn reject_pairing(conn: &Connection, request_id: &str) -> Result<(), PairingError> {
    if conn.execute(
        "DELETE FROM peer_pairing_requests WHERE request_id = ?1",
        [request_id],
    )? != 1
    {
        return Err(PairingError::NotFound);
    }
    Ok(())
}

fn finalize_at(
    conn: &mut Connection,
    request_id: &str,
    username: &str,
    password: &str,
    now: i64,
) -> Result<String, PairingError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (offer, local, remote) = load_request(&tx, request_id, now)?;
    if !local || !remote {
        return Err(PairingError::InvalidState);
    }
    if !authenticate_tx(&tx, username, password, now)? {
        tx.commit()?;
        return Err(PairingError::InvalidCredentials);
    }
    let origin = provenance::origin_id(&offer.origin_public_key)
        .map_err(|_| PairingError::InvalidIdentity)?;
    tx.execute(
        "INSERT INTO peer_pairing_trusted (origin_id, tls_ca, tls_leaf, origin_key, revoked)
         VALUES (?1, ?2, ?3, ?4, 0)
         ON CONFLICT(origin_id) DO UPDATE SET tls_ca = excluded.tls_ca,
            tls_leaf = excluded.tls_leaf, origin_key = excluded.origin_key, revoked = 0
         WHERE peer_pairing_trusted.revoked = 1",
        params![
            origin,
            offer.tls_ca_der,
            offer.tls_leaf_der,
            offer.origin_public_key
        ],
    )?;
    let changed = tx.changes();
    if changed != 1 {
        return Err(PairingError::AlreadyExists);
    }
    tx.execute(
        "DELETE FROM peer_pairing_requests WHERE request_id = ?1",
        [request_id],
    )?;
    tx.commit()?;
    Ok(origin)
}

/// Consumes an approved request only after authenticating the local account.
pub fn finalize_pairing(
    conn: &mut Connection,
    request_id: &str,
    username: &str,
    password: &str,
) -> Result<String, PairingError> {
    finalize_at(conn, request_id, username, password, now_seconds()?)
}

/// Finalizes an already unlocked local pairing session.
///
/// The account password is verified by `authenticate` before this unlock session
/// is created. Approval is therefore permitted only while the in-memory identity
/// remains unlocked; this avoids retaining or logging the password.
pub fn finalize_unlocked(conn: &mut Connection, request_id: &str) -> Result<String, PairingError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (offer, local, remote) = load_request(&tx, request_id, now_seconds()?)?;
    if !local || !remote {
        return Err(PairingError::InvalidState);
    }
    let origin = provenance::origin_id(&offer.origin_public_key)
        .map_err(|_| PairingError::InvalidIdentity)?;
    tx.execute(
        "INSERT INTO peer_pairing_trusted (origin_id, tls_ca, tls_leaf, origin_key, revoked)
         VALUES (?1, ?2, ?3, ?4, 0)
         ON CONFLICT(origin_id) DO UPDATE SET tls_ca = excluded.tls_ca,
            tls_leaf = excluded.tls_leaf, origin_key = excluded.origin_key, revoked = 0
         WHERE peer_pairing_trusted.revoked = 1",
        params![
            origin,
            offer.tls_ca_der,
            offer.tls_leaf_der,
            offer.origin_public_key
        ],
    )?;
    if tx.changes() != 1 {
        return Err(PairingError::AlreadyExists);
    }
    tx.execute(
        "DELETE FROM peer_pairing_requests WHERE request_id = ?1",
        [request_id],
    )?;
    tx.commit()?;
    Ok(origin)
}

const MAX_PAIRING_FRAME: usize = 144 * 1024;
const MAX_PAIRING_EXCHANGE: Duration = Duration::from_secs(120);

struct RequestCleanup {
    db: Arc<Mutex<Connection>>,
    request_id: String,
}

impl Drop for RequestCleanup {
    fn drop(&mut self) {
        if let Ok(conn) = self.db.lock() {
            let _ = reject_pairing(&conn, &self.request_id);
        }
    }
}

fn protocol_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

async fn write_frame<S: AsyncWrite + Unpin, T: Serialize>(
    stream: &mut S,
    value: &T,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(protocol_error)?;
    if bytes.is_empty() || bytes.len() > MAX_PAIRING_FRAME {
        return Err(protocol_error("invalid pairing frame size"));
    }
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}

async fn read_frame<S: AsyncRead + Unpin, T: serde::de::DeserializeOwned>(
    stream: &mut S,
) -> io::Result<T> {
    let len = stream.read_u32().await? as usize;
    if len == 0 || len > MAX_PAIRING_FRAME {
        return Err(protocol_error("invalid pairing frame size"));
    }
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(protocol_error)
}

/// Complete both signed approvals on the exact connection returned by the
/// handshake. The local request must already have been explicitly confirmed.
/// Dropping or timing out the future consumes the pending request.
pub async fn exchange_confirmations<S: AsyncRead + AsyncWrite + Unpin>(
    connection: &mut handshake::AuthenticatedConnection<S>,
    db: Arc<Mutex<Connection>>,
    request_id: &str,
    identity: &transport::DeviceIdentity,
    origin_key: &Ed25519KeyPair,
    deadline: Duration,
) -> io::Result<String> {
    exchange_optional_confirmations(
        connection,
        db,
        Some(request_id),
        identity,
        origin_key,
        deadline,
    )
    .await?
    .ok_or_else(|| protocol_error("missing local pairing result"))
}

/// Like `exchange_confirmations`, but also supports a peer already trusted
/// locally while the other endpoint needs a new explicit pairing.
pub async fn exchange_optional_confirmations<S: AsyncRead + AsyncWrite + Unpin>(
    connection: &mut handshake::AuthenticatedConnection<S>,
    db: Arc<Mutex<Connection>>,
    request_id: Option<&str>,
    identity: &transport::DeviceIdentity,
    origin_key: &Ed25519KeyPair,
    deadline: Duration,
) -> io::Result<Option<String>> {
    let cleanup = request_id.map(|request_id| RequestCleanup {
        db: db.clone(),
        request_id: request_id.to_owned(),
    });
    if deadline.is_zero() || deadline > MAX_PAIRING_EXCHANGE {
        return Err(protocol_error("invalid pairing exchange timeout"));
    }
    let result = tokio::time::timeout(deadline, async {
        let offer = if let Some(cleanup) = &cleanup {
            let conn = db
                .lock()
                .map_err(|_| protocol_error("database mutex poisoned"))?;
            let (offer, local, remote) = load_request(
                &conn,
                &cleanup.request_id,
                now_seconds().map_err(protocol_error)?,
            )
            .map_err(protocol_error)?;
            let peer = connection.remote.tls_peer();
            if !local
                || remote
                || offer.tls_ca_der != peer.ca_der()
                || offer.tls_leaf_der != peer.certificate_der()
                || offer.origin_public_key != connection.remote.origin_public_key()
            {
                return Err(protocol_error(
                    "pairing request does not match authenticated peer",
                ));
            }
            Some(offer)
        } else {
            None
        };
        write_frame(&mut connection.stream, &offer).await?;
        let remote_offer: Option<PairingOffer> = read_frame(&mut connection.stream).await?;
        let confirmation = remote_offer
            .as_ref()
            .map(|offer| sign_remote_confirmation_after_consent(offer, identity, origin_key))
            .transpose()
            .map_err(protocol_error)?;
        write_frame(&mut connection.stream, &confirmation).await?;
        let confirmation: Option<RemoteConfirmation> = read_frame(&mut connection.stream).await?;
        if let Some(cleanup) = &cleanup {
            let confirmation =
                confirmation.ok_or_else(|| protocol_error("missing remote confirmation"))?;
            let mut conn = db
                .lock()
                .map_err(|_| protocol_error("database mutex poisoned"))?;
            confirm_remote(&mut conn, &connection.stream, &confirmation).map_err(protocol_error)?;
            finalize_unlocked(&mut conn, &cleanup.request_id)
                .map(Some)
                .map_err(protocol_error)
        } else if confirmation.is_some() {
            Err(protocol_error("unexpected remote confirmation"))
        } else {
            Ok(None)
        }
    })
    .await;
    match result {
        Ok(result) => result,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "pairing exchange timed out",
        )),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPairing {
    pub id: String,
    pub device_name: String,
    pub local_fingerprint: Fingerprints,
    pub remote_fingerprint: Fingerprints,
    pub expires_at: i64,
}

pub fn list_pending(conn: &Connection) -> Result<Vec<PairingOffer>, PairingError> {
    let now = now_seconds()?;
    let mut statement = conn.prepare(
        "SELECT request_id, created_at, expires_at, tls_ca, tls_leaf, origin_key
         FROM peer_pairing_requests
         ORDER BY created_at",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(PairingOffer {
            request_id: row.get(0)?,
            created_at: row.get(1)?,
            expires_at: row.get(2)?,
            tls_ca_der: row.get(3)?,
            tls_leaf_der: row.get(4)?,
            origin_public_key: row.get(5)?,
        })
    })?;
    let mut pending = Vec::new();
    for row in rows {
        let offer = row?;
        if offer.expires_at >= now {
            pending.push(offer);
        }
    }
    Ok(pending)
}

/// Invalid device records are excluded without trusting them or blocking other peers.
pub fn list_trusted_isolated(conn: &Connection) -> Result<TrustedDeviceListing, PairingError> {
    account_state(conn)?;
    let mut statement = conn.prepare(
        "SELECT origin_id, tls_ca, tls_leaf, origin_key, revoked FROM peer_pairing_trusted",
    )?;
    let rows = statement.query_map([], |r| {
        Ok((
            r.get::<_, String>(0),
            r.get::<_, Vec<u8>>(1),
            r.get::<_, Vec<u8>>(2),
            r.get::<_, Vec<u8>>(3),
            r.get::<_, i64>(4),
        ))
    })?;
    let mut peers = Vec::new();
    let mut invalid_origins = Vec::new();
    for row in rows {
        let (origin_id, ca, leaf, origin_key, revoked) = row?;
        let origin_id = match origin_id {
            Ok(origin_id) => origin_id,
            Err(_) => {
                invalid_origins.push("<invalid device ID>".to_string());
                continue;
            }
        };
        let (ca, leaf, origin_key, revoked) = match (ca, leaf, origin_key, revoked) {
            (Ok(ca), Ok(leaf), Ok(origin_key), Ok(revoked)) => (ca, leaf, origin_key, revoked),
            _ => {
                invalid_origins.push(origin_id);
                continue;
            }
        };
        if !(0..=1).contains(&revoked) {
            invalid_origins.push(origin_id);
            continue;
        }
        if revoked == 1 {
            continue;
        }
        let valid = !ca.is_empty()
            && ca.len() <= MAX_CERT_BYTES
            && !leaf.is_empty()
            && leaf.len() <= MAX_CERT_BYTES
            && {
                let mut roots = RootCertStore::empty();
                roots.add(CertificateDer::from(ca.clone())).is_ok()
            }
            && ParsedCertificate::try_from(&CertificateDer::from(leaf.as_slice())).is_ok()
            && provenance::origin_id(&origin_key).ok().as_deref() == Some(origin_id.as_str());
        if !valid {
            invalid_origins.push(origin_id);
            continue;
        }
        peers.push(TrustedDevice {
            origin_id,
            origin_public_key: origin_key,
            tls: transport::TrustedPeer::from_der(ca, leaf),
        });
    }
    Ok(TrustedDeviceListing {
        devices: peers,
        invalid_origins,
    })
}

/// Lists only locally active peers. Callers must also apply their authorization policy.
pub fn list_trusted(conn: &Connection) -> Result<Vec<TrustedDevice>, PairingError> {
    let listing = list_trusted_isolated(conn)?;
    if !listing.invalid_origins.is_empty() {
        return Err(PairingError::InvalidState);
    }
    Ok(listing.devices)
}

fn revoke_at(
    conn: &mut Connection,
    origin_id: &str,
    username: &str,
    password: &str,
    now: i64,
) -> Result<(), PairingError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let key: Vec<u8> = tx
        .query_row(
            "SELECT origin_key FROM peer_pairing_trusted WHERE origin_id = ?1 AND revoked = 0",
            [origin_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(PairingError::NotFound)?;
    if provenance::origin_id(&key).map_err(|_| PairingError::InvalidIdentity)? != origin_id {
        return Err(PairingError::InvalidState);
    }
    if !authenticate_tx(&tx, username, password, now)? {
        tx.commit()?;
        return Err(PairingError::InvalidCredentials);
    }
    tx.execute(
        "UPDATE peer_pairing_trusted SET revoked = 1 WHERE origin_id = ?1",
        [origin_id],
    )?;
    tx.execute(
        "DELETE FROM peer_pairing_requests WHERE origin_key = ?1",
        [key],
    )?;
    tx.commit()?;
    Ok(())
}

/// Revokes a device locally. The caller must terminate any active connections.
pub fn revoke(
    conn: &mut Connection,
    origin_id: &str,
    username: &str,
    password: &str,
) -> Result<(), PairingError> {
    revoke_at(conn, origin_id, username, password, now_seconds()?)
}

pub fn revoke_unlocked(conn: &mut Connection, origin_id: &str) -> Result<(), PairingError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    revoke_unlocked_in_transaction(&tx, origin_id)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn revoke_unlocked_in_transaction(
    conn: &Connection,
    origin_id: &str,
) -> Result<(), PairingError> {
    if conn.is_autocommit() {
        return Err(PairingError::InvalidState);
    }
    let key: Vec<u8> = conn
        .query_row(
            "SELECT origin_key FROM peer_pairing_trusted WHERE origin_id = ?1 AND revoked = 0",
            [origin_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(PairingError::NotFound)?;
    if provenance::origin_id(&key).map_err(|_| PairingError::InvalidIdentity)? != origin_id {
        return Err(PairingError::InvalidState);
    }
    conn.execute(
        "UPDATE peer_pairing_trusted SET revoked = 1 WHERE origin_id = ?1",
        [origin_id],
    )?;
    conn.execute(
        "DELETE FROM peer_pairing_requests WHERE origin_key = ?1",
        [key],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use std::sync::Arc;
    use tokio::io::{duplex, DuplexStream};

    const USER: &str = "local-user";
    const PASSWORD: &str = "a local passphrase";
    const WRONG_PASSWORD: &str = "incorrect passphrase";

    fn account() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        init(&conn).unwrap();
        create_account(&mut conn, USER, PASSWORD).unwrap();
        conn
    }

    fn key_pair() -> Ed25519KeyPair {
        let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap()
    }

    async fn link(
        initiator: &transport::DeviceIdentity,
        remote: &transport::DeviceIdentity,
    ) -> (TlsStream<DuplexStream>, TlsStream<DuplexStream>) {
        let (a, b) = duplex(32 * 1024);
        let initiator_peer = initiator.public_identity();
        let remote_peer = remote.public_identity();
        let (client, server) = tokio::join!(
            transport::connect(a, initiator, &remote_peer),
            transport::accept(b, remote, &initiator_peer)
        );
        (client.unwrap().into(), server.unwrap().into())
    }

    #[tokio::test]
    async fn two_devices_exchange_real_confirmations_over_tcp() {
        let alice_db = Arc::new(Mutex::new(account()));
        let bob_db = Arc::new(Mutex::new(account()));
        let alice = transport::DeviceIdentity::generate().unwrap();
        let bob = transport::DeviceIdentity::generate().unwrap();
        let alice_key = key_pair();
        let bob_key = key_pair();
        let alice_request = Arc::new(Mutex::new(None));
        let bob_request = Arc::new(Mutex::new(None));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listener.accept().await.unwrap();
        let approve = |db: Arc<Mutex<Connection>>, request_id: Arc<Mutex<Option<String>>>| {
            move |request: handshake::ConfirmationRequest| async move {
                assert_eq!(request.remote, request.remote_identity.fingerprints());
                let mut conn = db.lock().unwrap();
                let offer = request_pairing(
                    &mut conn,
                    &request.remote_identity.tls_peer(),
                    request.remote_identity.origin_public_key(),
                )
                .unwrap();
                confirm_local(&mut conn, &offer.request_id, &offer.fingerprints()).unwrap();
                *request_id.lock().unwrap() = Some(offer.request_id);
                true
            }
        };
        let (client, server) = tokio::join!(
            handshake::initiate(
                client,
                &alice,
                &alice_key,
                Duration::from_secs(10),
                approve(alice_db.clone(), alice_request.clone())
            ),
            handshake::respond(
                server,
                &bob,
                &bob_key,
                Duration::from_secs(10),
                approve(bob_db.clone(), bob_request.clone())
            )
        );
        let mut client = client.unwrap();
        let mut server = server.unwrap();
        let alice_id = alice_request.lock().unwrap().clone().unwrap();
        let bob_id = bob_request.lock().unwrap().clone().unwrap();
        let (alice_result, bob_result) = tokio::join!(
            exchange_confirmations(
                &mut client,
                alice_db.clone(),
                &alice_id,
                &alice,
                &alice_key,
                Duration::from_secs(10)
            ),
            exchange_confirmations(
                &mut server,
                bob_db.clone(),
                &bob_id,
                &bob,
                &bob_key,
                Duration::from_secs(10)
            )
        );
        assert_eq!(
            alice_result.unwrap(),
            provenance::origin_id(bob_key.public_key().as_ref()).unwrap()
        );
        assert_eq!(
            bob_result.unwrap(),
            provenance::origin_id(alice_key.public_key().as_ref()).unwrap()
        );
        assert_eq!(list_trusted(&alice_db.lock().unwrap()).unwrap().len(), 1);
        assert_eq!(list_trusted(&bob_db.lock().unwrap()).unwrap().len(), 1);
        assert!(list_pending(&alice_db.lock().unwrap()).unwrap().is_empty());
        assert!(list_pending(&bob_db.lock().unwrap()).unwrap().is_empty());
    }

    #[tokio::test]
    async fn stalled_confirmation_exchange_removes_pending_request() {
        let db = Arc::new(Mutex::new(account()));
        let alice = transport::DeviceIdentity::generate().unwrap();
        let bob = transport::DeviceIdentity::generate().unwrap();
        let alice_key = key_pair();
        let bob_key = key_pair();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listener.accept().await.unwrap();
        let (client, server) = tokio::join!(
            handshake::initiate(
                client,
                &alice,
                &alice_key,
                Duration::from_secs(10),
                |_| async { true }
            ),
            handshake::respond(server, &bob, &bob_key, Duration::from_secs(10), |_| async {
                true
            }),
        );
        let mut client = client.unwrap();
        let _server = server.unwrap();
        let offer = {
            let mut conn = db.lock().unwrap();
            let offer = request_pairing(
                &mut conn,
                &bob.public_identity(),
                bob_key.public_key().as_ref(),
            )
            .unwrap();
            confirm_local(&mut conn, &offer.request_id, &offer.fingerprints()).unwrap();
            offer
        };
        let result = exchange_confirmations(
            &mut client,
            db.clone(),
            &offer.request_id,
            &alice,
            &alice_key,
            Duration::from_millis(50),
        )
        .await;
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::TimedOut));
        assert!(list_pending(&db.lock().unwrap()).unwrap().is_empty());
        assert!(list_trusted(&db.lock().unwrap()).unwrap().is_empty());
    }

    #[test]
    fn malformed_trusted_identity_is_an_error_not_an_empty_trust_list() {
        let conn = account();
        conn.execute(
            "INSERT INTO peer_pairing_trusted (origin_id, tls_ca, tls_leaf, origin_key, revoked)
             VALUES ('corrupt', X'01', X'02', X'03', 0)",
            [],
        )
        .unwrap();
        assert!(matches!(
            list_trusted(&conn),
            Err(PairingError::InvalidState)
        ));
    }

    #[test]
    fn account_inputs_hashes_and_persistent_throttling() {
        assert!(valid_password("éééééé"));
        assert!(!valid_password("ééééé"));
        assert!(valid_password(&"x".repeat(1024)));
        assert!(!valid_password(&"x".repeat(1025)));
        let dir = std::env::var_os("PAIRING_TEST_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap());
        let path = dir.join(format!("pairing-{}.sqlite", uuid::Uuid::new_v4()));
        let now = now_seconds().unwrap();
        {
            let mut conn = Connection::open(&path).unwrap();
            init(&conn).unwrap();
            assert!(matches!(
                create_account(&mut conn, "!", PASSWORD),
                Err(PairingError::InvalidInput)
            ));
            assert!(matches!(
                create_account(&mut conn, USER, "short"),
                Err(PairingError::InvalidInput)
            ));
            create_account(&mut conn, USER, PASSWORD).unwrap();
            let hash: String = conn
                .query_row("SELECT password_hash FROM peer_pairing_account", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert!(hash.starts_with("$argon2id$"));
            assert!(!hash.contains(PASSWORD));
            assert!(matches!(
                authenticate_at(&mut conn, USER, WRONG_PASSWORD, now),
                Err(PairingError::InvalidCredentials)
            ));
        }
        {
            let mut conn = Connection::open(&path).unwrap();
            init(&conn).unwrap();
            assert!(matches!(
                authenticate_at(&mut conn, USER, PASSWORD, now),
                Err(PairingError::Throttled)
            ));
            assert!(authenticate_at(&mut conn, USER, PASSWORD, now + 1).is_ok());
            conn.execute("DELETE FROM peer_pairing_auth", []).unwrap();
            assert!(matches!(init(&conn), Err(PairingError::InvalidState)));
            assert!(matches!(
                list_trusted(&conn),
                Err(PairingError::InvalidState)
            ));
        }
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn pairing_requires_all_confirmations_and_local_authentication() {
        let mut conn = account();
        let alice = transport::DeviceIdentity::generate().unwrap();
        let bob = transport::DeviceIdentity::generate().unwrap();
        let bob_key = key_pair();
        let now = now_seconds().unwrap();
        let offer = request_at(
            &mut conn,
            &bob.public_identity(),
            bob_key.public_key().as_ref(),
            now,
        )
        .unwrap();
        assert!(matches!(
            finalize_at(&mut conn, &offer.request_id, USER, PASSWORD, now),
            Err(PairingError::InvalidState)
        ));
        confirm_local_at(&mut conn, &offer.request_id, &offer.fingerprints(), now).unwrap();
        assert!(matches!(
            confirm_local_at(&mut conn, &offer.request_id, &offer.fingerprints(), now),
            Err(PairingError::AlreadyExists)
        ));
        assert!(matches!(
            finalize_at(&mut conn, &offer.request_id, USER, PASSWORD, now),
            Err(PairingError::InvalidState)
        ));
        let confirmation = sign_confirmation_at(&offer, &bob, &bob_key, now).unwrap();
        let (client, _server) = link(&alice, &bob).await;
        confirm_remote_at(&mut conn, &client, &confirmation, now).unwrap();
        assert!(matches!(
            confirm_remote_at(&mut conn, &client, &confirmation, now),
            Err(PairingError::AlreadyExists)
        ));
        assert!(matches!(
            finalize_at(&mut conn, &offer.request_id, USER, WRONG_PASSWORD, now),
            Err(PairingError::InvalidCredentials)
        ));
        assert!(list_trusted(&conn).unwrap().is_empty());
        assert!(matches!(
            finalize_at(&mut conn, &offer.request_id, USER, PASSWORD, now),
            Err(PairingError::Throttled)
        ));
        let origin = finalize_at(&mut conn, &offer.request_id, USER, PASSWORD, now + 1).unwrap();
        let peers = list_trusted(&conn).unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].origin_id, origin);
        assert_eq!(peers[0].origin_public_key, bob_key.public_key().as_ref());
        assert_eq!(peers[0].tls.ca_der(), bob.ca_der());
        assert_eq!(peers[0].tls.certificate_der(), bob.certificate_der());
        assert!(matches!(
            finalize_at(&mut conn, &offer.request_id, USER, PASSWORD, now + 1),
            Err(PairingError::NotFound)
        ));
        revoke_at(&mut conn, &origin, USER, PASSWORD, now + 1).unwrap();
        assert!(list_trusted(&conn).unwrap().is_empty());
    }

    #[tokio::test]
    async fn rejects_fingerprint_tls_key_and_signature_substitution() {
        let mut conn = account();
        let alice = transport::DeviceIdentity::generate().unwrap();
        let bob = transport::DeviceIdentity::generate().unwrap();
        let mallory = transport::DeviceIdentity::generate().unwrap();
        let bob_key = key_pair();
        let other_key = key_pair();
        let now = now_seconds().unwrap();
        let offer = request_at(
            &mut conn,
            &bob.public_identity(),
            bob_key.public_key().as_ref(),
            now,
        )
        .unwrap();
        for field in 0..3 {
            let mut displayed = offer.fingerprints();
            match field {
                0 => displayed.tls_ca_sha256.replace_range(..1, "z"),
                1 => displayed.tls_leaf_sha256.replace_range(..1, "z"),
                _ => displayed.origin_key_sha256.replace_range(..1, "z"),
            }
            assert!(matches!(
                confirm_local_at(&mut conn, &offer.request_id, &displayed, now),
                Err(PairingError::InvalidIdentity)
            ));
        }
        assert!(matches!(
            sign_confirmation_at(&offer, &bob, &other_key, now),
            Err(PairingError::InvalidIdentity)
        ));
        assert!(matches!(
            sign_confirmation_at(&offer, &mallory, &bob_key, now),
            Err(PairingError::InvalidIdentity)
        ));
        let confirmation = sign_confirmation_at(&offer, &bob, &bob_key, now).unwrap();
        let (wrong_peer, _server) = link(&alice, &mallory).await;
        assert!(matches!(
            confirm_remote_at(&mut conn, &wrong_peer, &confirmation, now),
            Err(PairingError::InvalidIdentity)
        ));
        let (right_peer, _server) = link(&alice, &bob).await;
        let mut changed = confirmation.clone();
        changed.signature[0] ^= 1;
        assert!(matches!(
            confirm_remote_at(&mut conn, &right_peer, &changed, now),
            Err(PairingError::InvalidIdentity)
        ));
        confirm_remote_at(&mut conn, &right_peer, &confirmation, now).unwrap();
        assert!(list_trusted(&conn).unwrap().is_empty());
    }

    #[tokio::test]
    async fn rejects_expired_rejected_and_replayed_requests() {
        let mut conn = account();
        let alice = transport::DeviceIdentity::generate().unwrap();
        let bob = transport::DeviceIdentity::generate().unwrap();
        let key = key_pair();
        let now = now_seconds().unwrap();
        let offer = request_at(
            &mut conn,
            &bob.public_identity(),
            key.public_key().as_ref(),
            now,
        )
        .unwrap();
        let confirmation = sign_confirmation_at(&offer, &bob, &key, now).unwrap();
        let (client, _server) = link(&alice, &bob).await;
        confirm_remote_at(&mut conn, &client, &confirmation, now).unwrap();
        assert!(matches!(
            confirm_local_at(
                &mut conn,
                &offer.request_id,
                &offer.fingerprints(),
                now + REQUEST_TTL
            ),
            Err(PairingError::Expired)
        ));
        reject_pairing(&conn, &offer.request_id).unwrap();
        assert!(matches!(
            finalize_at(&mut conn, &offer.request_id, USER, PASSWORD, now),
            Err(PairingError::NotFound)
        ));
        let next = request_at(
            &mut conn,
            &bob.public_identity(),
            key.public_key().as_ref(),
            now,
        )
        .unwrap();
        let mut replay = confirmation;
        replay.request_id = next.request_id.clone();
        assert!(matches!(
            confirm_remote_at(&mut conn, &client, &replay, now),
            Err(PairingError::InvalidIdentity)
        ));
        assert!(list_trusted(&conn).unwrap().is_empty());
    }

    #[tokio::test]
    async fn trusted_and_revoked_state_survive_database_restart() {
        let dir = std::env::var_os("PAIRING_TEST_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap());
        let path = dir.join(format!("pairing-{}.sqlite", uuid::Uuid::new_v4()));
        let alice = transport::DeviceIdentity::generate().unwrap();
        let bob = transport::DeviceIdentity::generate().unwrap();
        let key = key_pair();
        let now = now_seconds().unwrap();
        let origin;
        {
            let mut conn = Connection::open(&path).unwrap();
            init(&conn).unwrap();
            create_account(&mut conn, USER, PASSWORD).unwrap();
            let offer = request_at(
                &mut conn,
                &bob.public_identity(),
                key.public_key().as_ref(),
                now,
            )
            .unwrap();
            confirm_local_at(&mut conn, &offer.request_id, &offer.fingerprints(), now).unwrap();
            let confirmation = sign_confirmation_at(&offer, &bob, &key, now).unwrap();
            let (client, _server) = link(&alice, &bob).await;
            confirm_remote_at(&mut conn, &client, &confirmation, now).unwrap();
            origin = finalize_at(&mut conn, &offer.request_id, USER, PASSWORD, now).unwrap();
        }
        {
            let mut conn = Connection::open(&path).unwrap();
            init(&conn).unwrap();
            assert_eq!(list_trusted(&conn).unwrap()[0].origin_id, origin);
            revoke_at(&mut conn, &origin, USER, PASSWORD, now).unwrap();
        }
        {
            let conn = Connection::open(&path).unwrap();
            init(&conn).unwrap();
            assert!(list_trusted(&conn).unwrap().is_empty());
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn bounds_requests_and_rejects_malformed_persisted_state() {
        let mut conn = account();
        let now = now_seconds().unwrap();
        let mut first = None;
        for _ in 0..MAX_PENDING {
            let peer = transport::DeviceIdentity::generate().unwrap();
            let key = key_pair();
            let offer = request_at(
                &mut conn,
                &peer.public_identity(),
                key.public_key().as_ref(),
                now,
            )
            .unwrap();
            if first.is_none() {
                first = Some(offer);
            }
        }
        let peer = transport::DeviceIdentity::generate().unwrap();
        let key = key_pair();
        assert!(matches!(
            request_at(
                &mut conn,
                &peer.public_identity(),
                key.public_key().as_ref(),
                now
            ),
            Err(PairingError::LimitReached)
        ));
        let first = first.unwrap();
        conn.execute_batch("PRAGMA ignore_check_constraints = ON")
            .unwrap();
        conn.execute(
            "UPDATE peer_pairing_requests SET local_confirmed = 2 WHERE request_id = ?1",
            [&first.request_id],
        )
        .unwrap();
        assert!(matches!(
            confirm_local_at(&mut conn, &first.request_id, &first.fingerprints(), now),
            Err(PairingError::InvalidState)
        ));
    }
}
