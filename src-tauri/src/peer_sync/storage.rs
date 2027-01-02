//! Durable storage primitives for peer-to-peer screen-time change replication.
//!
//! This module deliberately has no networking or authentication responsibilities. Call
//! [`init`] during the caller's database migration, then use [`apply_change`] for received
//! records and [`create_local_activity`] / [`create_local_delete`] for local writes.
//! The unsigned legacy functions do not establish origin trust. Peer replication
//! should use the signed APIs and provide a current origin/deletion authorizer;
//! authenticating the immediate transport peer is not sufficient for forwarded records.
//! Deletion is logical: original payloads remain in the immutable change log.
//! Privacy erasure and safe log compaction are not implemented.

use chrono::{NaiveDate, TimeZone};
use ring::signature::{Ed25519KeyPair, KeyPair};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use std::fmt;

use super::provenance::{self, ProvenanceError, SignedChangeRecord, VerifiedChange};

const MAX_DEVICE_ID_BYTES: usize = 128;
const MAX_APP_ID_BYTES: usize = 256;
pub(crate) const MAX_ACTIVITY_SECONDS: u32 = 31 * 24 * 60 * 60;
const MAX_EXPORT_BATCH_SIZE: usize = 1024;

/// Stable identity of an immutable event, unique within its originating device.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventKey {
    pub device_id: String,
    pub sequence: u64,
}

/// Screen-time data allowed to be replicated. Titles and executable paths are not part
/// of this type, and unknown serialized fields are rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityPayload {
    /// Application/package identifier or process name, never a filesystem path.
    pub app_id: String,
    /// UTC Unix timestamp in milliseconds.
    pub started_at_ms: i64,
    pub duration_seconds: u32,
}

/// Immutable create or delete event. A delete targets the key of a create event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Change {
    ActivityCreated {
        payload: ActivityPayload,
    },
    ActivityCreatedOnDate {
        payload: ActivityPayload,
        local_date: String,
        utc_offset_seconds: i32,
    },
    ActivityDeleted {
        target: EventKey,
    },
}

/// A globally unique per-origin sequence key plus its immutable change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeRecord {
    pub device_id: String,
    pub sequence: u64,
    pub change: Change,
}

impl ChangeRecord {
    pub fn key(&self) -> EventKey {
        EventKey {
            device_id: self.device_id.clone(),
            sequence: self.sequence,
        }
    }

    fn validate(&self) -> Result<(), StorageError> {
        validate_device_id(&self.device_id)?;
        if self.sequence == 0 || self.sequence > i64::MAX as u64 {
            return Err(StorageError::InvalidData(
                "event sequence must be between 1 and i64::MAX".into(),
            ));
        }
        match &self.change {
            Change::ActivityCreated { payload } => validate_payload(payload),
            Change::ActivityCreatedOnDate {
                payload,
                local_date,
                utc_offset_seconds,
            } => {
                validate_payload(payload)?;
                validate_local_date(payload, local_date, *utc_offset_seconds)
            }
            Change::ActivityDeleted { target } => {
                validate_device_id(&target.device_id)?;
                if target.sequence == 0 || target.sequence > i64::MAX as u64 {
                    return Err(StorageError::InvalidData(
                        "delete target sequence must be between 1 and i64::MAX".into(),
                    ));
                }
                if target == &self.key() {
                    return Err(StorageError::InvalidData(
                        "a delete event cannot target itself".into(),
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Per-device contiguous receive watermark. It never advances across a missing sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCursor {
    pub device_id: String,
    pub contiguous_sequence: u64,
}

/// A materialized activity, including its create-event identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredActivity {
    pub key: EventKey,
    pub payload: ActivityPayload,
    pub deleted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied { contiguous_through: u64 },
    Duplicate { contiguous_through: u64 },
}

#[derive(Debug)]
pub enum StorageError {
    Sqlite(rusqlite::Error),
    Serialization(serde_json::Error),
    Provenance(ProvenanceError),
    InvalidData(String),
    ConflictingDuplicate { device_id: String, sequence: u64 },
    UnapprovedOrigin(String),
    UnauthorizedDelete { origin: String, target: EventKey },
    Authorization(String),
    UnsignedOriginData(String),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "SQLite error: {error}"),
            Self::Serialization(error) => write!(f, "change serialization error: {error}"),
            Self::Provenance(error) => write!(f, "change provenance error: {error}"),
            Self::InvalidData(message) => write!(f, "invalid replicated data: {message}"),
            Self::ConflictingDuplicate {
                device_id,
                sequence,
            } => write!(
                f,
                "conflicting change for device {device_id:?}, sequence {sequence}"
            ),
            Self::UnapprovedOrigin(origin) => {
                write!(f, "change origin {origin:?} is not approved")
            }
            Self::UnauthorizedDelete { origin, target } => write!(
                f,
                "origin {origin:?} is not authorized to delete {:?}:{}",
                target.device_id, target.sequence
            ),
            Self::Authorization(message) => write!(f, "authorization check failed: {message}"),
            Self::UnsignedOriginData(origin) => write!(
                f,
                "origin {origin:?} contains unsigned records and cannot be mixed with signed records"
            ),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<rusqlite::Error> for StorageError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<serde_json::Error> for StorageError {
    fn from(error: serde_json::Error) -> Self {
        Self::Serialization(error)
    }
}

impl From<ProvenanceError> for StorageError {
    fn from(error: ProvenanceError) -> Self {
        Self::Provenance(error)
    }
}

/// Caller-supplied policy for accepting and relaying signed origin events.
///
/// Implementations must verify that the exact public key is currently approved
/// for `origin`, apply revocation/membership policy, and authorize deletion of the
/// precise target. This API invokes the checks only after signature verification.
/// The callback must not equate transport-peer authentication with origin approval.
/// Application callbacks run while the storage transaction is open, so resolve
/// policy locally and promptly; storage cannot make an external trust store's
/// revocation update atomic with this database transaction.
pub trait SignedChangeAuthorizer {
    fn is_origin_approved(&self, origin: &str, public_key: &[u8]) -> Result<bool, String>;

    fn may_delete(
        &self,
        origin: &str,
        public_key: &[u8],
        target: &EventKey,
    ) -> Result<bool, String>;
}

/// Creates the replication schema. Safe to call repeatedly; migration ownership stays
/// with the integrating caller.
pub fn init(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS peer_sync_changes (
            device_id TEXT NOT NULL,
            sequence INTEGER NOT NULL CHECK (sequence > 0),
            change_json TEXT NOT NULL,
            PRIMARY KEY (device_id, sequence)
         );
        CREATE TABLE IF NOT EXISTS peer_sync_signed_changes (
           device_id TEXT NOT NULL,
           sequence INTEGER NOT NULL CHECK (sequence > 0),
           signed_json TEXT NOT NULL,
           PRIMARY KEY (device_id, sequence)
        );
         CREATE TABLE IF NOT EXISTS peer_sync_progress (
            device_id TEXT PRIMARY KEY NOT NULL,
            contiguous_sequence INTEGER NOT NULL DEFAULT 0
                CHECK (contiguous_sequence >= 0)
         );
         CREATE TABLE IF NOT EXISTS peer_sync_activities (
            device_id TEXT NOT NULL,
            sequence INTEGER NOT NULL CHECK (sequence > 0),
            app_id TEXT NOT NULL,
            started_at_ms INTEGER NOT NULL CHECK (started_at_ms >= 0),
            duration_seconds INTEGER NOT NULL
                CHECK (duration_seconds > 0 AND duration_seconds <= 2678400),
            PRIMARY KEY (device_id, sequence)
         );
         CREATE TABLE IF NOT EXISTS peer_sync_activity_dates (
            device_id TEXT NOT NULL,
            sequence INTEGER NOT NULL,
            local_date TEXT NOT NULL,
            utc_offset_seconds INTEGER NOT NULL,
            PRIMARY KEY (device_id, sequence)
         );
         CREATE INDEX IF NOT EXISTS peer_sync_activity_dates_by_date
            ON peer_sync_activity_dates(local_date);
         CREATE TABLE IF NOT EXISTS peer_sync_local_activity_rows (
            device_id TEXT NOT NULL,
            sequence INTEGER NOT NULL,
            usage_row_id INTEGER NOT NULL UNIQUE,
            PRIMARY KEY (device_id, sequence)
         );
         CREATE TABLE IF NOT EXISTS peer_sync_tombstones (
            target_device_id TEXT NOT NULL,
            target_sequence INTEGER NOT NULL CHECK (target_sequence > 0),
            PRIMARY KEY (target_device_id, target_sequence)
         );
         CREATE TABLE IF NOT EXISTS peer_sync_export_state (
            singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
            last_device_id TEXT NOT NULL
         );
         CREATE TRIGGER IF NOT EXISTS peer_sync_changes_no_update
         BEFORE UPDATE ON peer_sync_changes
         BEGIN
            SELECT RAISE(ABORT, 'peer sync changes are immutable');
         END;
         CREATE TRIGGER IF NOT EXISTS peer_sync_changes_no_delete
         BEFORE DELETE ON peer_sync_changes
         BEGIN
            SELECT RAISE(ABORT, 'peer sync changes are immutable');
         END;
         CREATE TRIGGER IF NOT EXISTS peer_sync_signed_changes_no_update
         BEFORE UPDATE ON peer_sync_signed_changes
         BEGIN
            SELECT RAISE(ABORT, 'signed peer sync changes are immutable');
         END;
         CREATE TRIGGER IF NOT EXISTS peer_sync_signed_changes_no_delete
         BEFORE DELETE ON peer_sync_signed_changes
         BEGIN
            SELECT RAISE(ABORT, 'signed peer sync changes are immutable');
         END;
         CREATE INDEX IF NOT EXISTS peer_sync_changes_by_device
            ON peer_sync_changes(device_id, sequence);
         CREATE INDEX IF NOT EXISTS peer_sync_activities_by_start
            ON peer_sync_activities(started_at_ms);
         CREATE INDEX IF NOT EXISTS peer_sync_tombstones_by_target
            ON peer_sync_tombstones(target_device_id, target_sequence);",
    )?;
    Ok(())
}

/// Validates and transactionally stores an incoming record. Out-of-order records are
/// materialized immediately, but the per-origin cursor advances only over a contiguous
/// prefix. Identical duplicates are harmless; a reused key with different content fails.
pub fn apply_change(
    conn: &Connection,
    record: &ChangeRecord,
) -> Result<ApplyOutcome, StorageError> {
    record.validate()?;
    let tx = conn.unchecked_transaction()?;
    let result = store_change(&tx, record)?;
    tx.commit()?;
    Ok(result)
}

/// Atomically allocates the next local sequence and records a new activity.
pub fn create_local_activity(
    conn: &Connection,
    device_id: &str,
    payload: ActivityPayload,
) -> Result<ChangeRecord, StorageError> {
    append_local_change(conn, device_id, Change::ActivityCreated { payload })
}

/// Atomically allocates the next local sequence and records a permanent delete tombstone.
pub fn create_local_delete(
    conn: &Connection,
    device_id: &str,
    target: EventKey,
) -> Result<ChangeRecord, StorageError> {
    append_local_change(conn, device_id, Change::ActivityDeleted { target })
}

/// Verifies, authorizes, and transactionally stores an incoming signed envelope.
/// The authorizer is mandatory: a valid signature proves origin-key possession,
/// not approval or permission to delete the referenced activity.
pub fn apply_signed_change<A: SignedChangeAuthorizer>(
    conn: &Connection,
    signed: &SignedChangeRecord,
    authorizer: &A,
) -> Result<ApplyOutcome, StorageError> {
    let verified = provenance::verify(signed)?;
    verified.record().validate()?;
    let tx = conn.unchecked_transaction()?;
    authorize_verified(&verified, authorizer)?;
    let result = store_signed_change(&tx, signed)?;
    tx.commit()?;
    Ok(result)
}

/// Atomically allocates a local origin sequence, signs the activity with the
/// existing provenance implementation, checks policy, and persists both event
/// and envelope before committing.
pub fn create_local_signed_activity<A: SignedChangeAuthorizer>(
    conn: &Connection,
    key_pair: &Ed25519KeyPair,
    payload: ActivityPayload,
    authorizer: &A,
) -> Result<SignedChangeRecord, StorageError> {
    let tx = conn.unchecked_transaction()?;
    let signed = create_local_signed_activity_in_transaction(&tx, key_pair, payload, authorizer)?;
    tx.commit()?;
    Ok(signed)
}

/// Adds a signed activity to a caller-owned transaction without committing it.
/// Use this when the usage row and replication event must be committed atomically.
pub fn create_local_signed_activity_in_transaction<A: SignedChangeAuthorizer>(
    tx: &Transaction<'_>,
    key_pair: &Ed25519KeyPair,
    payload: ActivityPayload,
    authorizer: &A,
) -> Result<SignedChangeRecord, StorageError> {
    append_local_signed_change_in_transaction(
        tx,
        key_pair,
        Change::ActivityCreated { payload },
        authorizer,
    )
}

/// Adds a source-device-local daily activity in the caller's transaction.
pub fn create_local_signed_dated_activity_in_transaction<A: SignedChangeAuthorizer>(
    tx: &Transaction<'_>,
    key_pair: &Ed25519KeyPair,
    payload: ActivityPayload,
    local_date: String,
    utc_offset_seconds: i32,
    authorizer: &A,
) -> Result<SignedChangeRecord, StorageError> {
    append_local_signed_change_in_transaction(
        tx,
        key_pair,
        Change::ActivityCreatedOnDate {
            payload,
            local_date,
            utc_offset_seconds,
        },
        authorizer,
    )
}

/// Atomically allocates and signs a tombstone. The required authorizer must
/// approve both the local signing key and its permission to delete `target`.
pub fn create_local_signed_delete<A: SignedChangeAuthorizer>(
    conn: &Connection,
    key_pair: &Ed25519KeyPair,
    target: EventKey,
    authorizer: &A,
) -> Result<SignedChangeRecord, StorageError> {
    let tx = conn.unchecked_transaction()?;
    let signed = create_local_signed_delete_in_transaction(&tx, key_pair, target, authorizer)?;
    tx.commit()?;
    Ok(signed)
}

/// Adds a signed tombstone to a caller-owned transaction without committing it.
pub fn create_local_signed_delete_in_transaction<A: SignedChangeAuthorizer>(
    tx: &Transaction<'_>,
    key_pair: &Ed25519KeyPair,
    target: EventKey,
    authorizer: &A,
) -> Result<SignedChangeRecord, StorageError> {
    append_local_signed_change_in_transaction(
        tx,
        key_pair,
        Change::ActivityDeleted { target },
        authorizer,
    )
}

fn append_local_signed_change_in_transaction<A: SignedChangeAuthorizer>(
    tx: &Transaction<'_>,
    key_pair: &Ed25519KeyPair,
    change: Change,
    authorizer: &A,
) -> Result<SignedChangeRecord, StorageError> {
    let device_id = provenance::origin_id(key_pair.public_key().as_ref())?;
    let sequence = next_local_sequence(tx, &device_id)?;
    let record = ChangeRecord {
        device_id,
        sequence,
        change,
    };
    record.validate()?;
    let signed = provenance::sign(&record, key_pair)?;
    let verified = provenance::verify(&signed)?;
    authorize_verified(&verified, authorizer)?;
    store_signed_change(tx, &signed)?;
    Ok(signed)
}

fn authorize_verified<A: SignedChangeAuthorizer>(
    verified: &VerifiedChange<'_>,
    authorizer: &A,
) -> Result<(), StorageError> {
    let record = verified.record();
    if !authorizer
        .is_origin_approved(verified.origin(), verified.public_key())
        .map_err(StorageError::Authorization)?
    {
        return Err(StorageError::UnapprovedOrigin(verified.origin().to_owned()));
    }
    if let Change::ActivityDeleted { target } = &record.change {
        if !authorizer
            .may_delete(verified.origin(), verified.public_key(), target)
            .map_err(StorageError::Authorization)?
        {
            return Err(StorageError::UnauthorizedDelete {
                origin: verified.origin().to_owned(),
                target: target.clone(),
            });
        }
    }
    Ok(())
}

fn append_local_change(
    conn: &Connection,
    device_id: &str,
    change: Change,
) -> Result<ChangeRecord, StorageError> {
    validate_device_id(device_id)?;
    let tx = conn.unchecked_transaction()?;
    let sequence = next_local_sequence(&tx, device_id)?;
    let record = ChangeRecord {
        device_id: device_id.to_owned(),
        sequence,
        change,
    };
    record.validate()?;
    store_change(&tx, &record)?;
    tx.commit()?;
    Ok(record)
}

fn next_local_sequence(tx: &Transaction<'_>, device_id: &str) -> Result<u64, StorageError> {
    let max_sequence: i64 = tx.query_row(
        "SELECT COALESCE(MAX(sequence), 0) FROM peer_sync_changes WHERE device_id = ?1",
        [device_id],
        |row| row.get(0),
    )?;
    u64::try_from(max_sequence)
        .ok()
        .and_then(|value| value.checked_add(1))
        .filter(|value| *value <= i64::MAX as u64)
        .ok_or_else(|| StorageError::InvalidData("local sequence space exhausted".into()))
}

fn store_change(tx: &Transaction<'_>, record: &ChangeRecord) -> Result<ApplyOutcome, StorageError> {
    let has_signed_origin: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM peer_sync_signed_changes WHERE device_id = ?1)",
        [&record.device_id],
        |row| row.get(0),
    )?;
    if has_signed_origin {
        return Err(StorageError::UnsignedOriginData(record.device_id.clone()));
    }
    store_change_inner(tx, record)
}

fn store_change_inner(
    tx: &Transaction<'_>,
    record: &ChangeRecord,
) -> Result<ApplyOutcome, StorageError> {
    let json = serde_json::to_string(record)?;
    let existing: Option<String> = tx
        .query_row(
            "SELECT change_json FROM peer_sync_changes
             WHERE device_id = ?1 AND sequence = ?2",
            params![record.device_id, record.sequence as i64],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(existing) = existing {
        if existing != json {
            return Err(StorageError::ConflictingDuplicate {
                device_id: record.device_id.clone(),
                sequence: record.sequence,
            });
        }
        let contiguous = advance_contiguous(tx, &record.device_id)?;
        return Ok(ApplyOutcome::Duplicate {
            contiguous_through: contiguous,
        });
    }

    tx.execute(
        "INSERT INTO peer_sync_changes (device_id, sequence, change_json)
         VALUES (?1, ?2, ?3)",
        params![record.device_id, record.sequence as i64, json],
    )?;
    match &record.change {
        Change::ActivityCreated { payload } | Change::ActivityCreatedOnDate { payload, .. } => {
            tx.execute(
                "INSERT INTO peer_sync_activities
                    (device_id, sequence, app_id, started_at_ms, duration_seconds)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    record.device_id,
                    record.sequence as i64,
                    payload.app_id,
                    payload.started_at_ms,
                    payload.duration_seconds as i64
                ],
            )?;
            if let Change::ActivityCreatedOnDate {
                local_date,
                utc_offset_seconds,
                ..
            } = &record.change
            {
                tx.execute(
                    "INSERT INTO peer_sync_activity_dates
                        (device_id, sequence, local_date, utc_offset_seconds)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        record.device_id,
                        record.sequence as i64,
                        local_date,
                        utc_offset_seconds
                    ],
                )?;
            }
        }
        Change::ActivityDeleted { target } => {
            tx.execute(
                "INSERT OR IGNORE INTO peer_sync_tombstones
                    (target_device_id, target_sequence) VALUES (?1, ?2)",
                params![target.device_id, target.sequence as i64],
            )?;
        }
    }
    let contiguous = advance_contiguous(tx, &record.device_id)?;
    Ok(ApplyOutcome::Applied {
        contiguous_through: contiguous,
    })
}

fn store_signed_change(
    tx: &Transaction<'_>,
    signed: &SignedChangeRecord,
) -> Result<ApplyOutcome, StorageError> {
    let record = &signed.record;
    let envelope_json = serde_json::to_string(signed)?;
    let record_json = serde_json::to_string(record)?;
    let existing: Option<String> = tx
        .query_row(
            "SELECT signed_json FROM peer_sync_signed_changes
             WHERE device_id = ?1 AND sequence = ?2",
            params![record.device_id, record.sequence as i64],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(existing) = existing {
        let stored_record: Option<String> = tx
            .query_row(
                "SELECT change_json FROM peer_sync_changes
                 WHERE device_id = ?1 AND sequence = ?2",
                params![record.device_id, record.sequence as i64],
                |row| row.get(0),
            )
            .optional()?;
        if existing != envelope_json || stored_record.as_deref() != Some(&record_json) {
            return Err(StorageError::ConflictingDuplicate {
                device_id: record.device_id.clone(),
                sequence: record.sequence,
            });
        }
        let contiguous = advance_contiguous(tx, &record.device_id)?;
        return Ok(ApplyOutcome::Duplicate {
            contiguous_through: contiguous,
        });
    }

    // A device origin must use one storage mode consistently. Mixing legacy
    // unsigned events into a signed origin would create unforwardable sequence gaps.
    let has_unsigned_origin_data: bool = tx.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM peer_sync_changes c
            WHERE c.device_id = ?1
              AND NOT EXISTS (
                  SELECT 1 FROM peer_sync_signed_changes s
                  WHERE s.device_id = c.device_id AND s.sequence = c.sequence
              )
         )",
        [&record.device_id],
        |row| row.get(0),
    )?;
    if has_unsigned_origin_data {
        return Err(StorageError::UnsignedOriginData(record.device_id.clone()));
    }

    tx.execute(
        "INSERT INTO peer_sync_signed_changes (device_id, sequence, signed_json)
         VALUES (?1, ?2, ?3)",
        params![record.device_id, record.sequence as i64, envelope_json],
    )?;
    store_change_inner(tx, record)
}

fn advance_contiguous(tx: &Transaction<'_>, device_id: &str) -> Result<u64, StorageError> {
    let mut contiguous: i64 = tx
        .query_row(
            "SELECT contiguous_sequence FROM peer_sync_progress WHERE device_id = ?1",
            [device_id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0);
    loop {
        if contiguous == i64::MAX {
            break;
        }
        let next = contiguous + 1;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM peer_sync_changes
             WHERE device_id = ?1 AND sequence = ?2)",
            params![device_id, next],
            |row| row.get(0),
        )?;
        if !exists {
            break;
        }
        contiguous = next;
    }
    tx.execute(
        "INSERT INTO peer_sync_progress (device_id, contiguous_sequence)
         VALUES (?1, ?2)
         ON CONFLICT(device_id) DO UPDATE SET contiguous_sequence = excluded.contiguous_sequence",
        params![device_id, contiguous],
    )?;
    Ok(contiguous as u64)
}

/// Returns the contiguous receive watermark for one origin (zero if unseen).
pub fn device_cursor(conn: &Connection, device_id: &str) -> Result<DeviceCursor, StorageError> {
    validate_device_id(device_id)?;
    let sequence: Option<i64> = conn
        .query_row(
            "SELECT contiguous_sequence FROM peer_sync_progress WHERE device_id = ?1",
            [device_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(DeviceCursor {
        device_id: device_id.to_owned(),
        contiguous_sequence: sequence.unwrap_or(0) as u64,
    })
}

/// Lists immutable event records for one origin, in sequence order.
pub fn changes_for_device(
    conn: &Connection,
    device_id: &str,
    after_sequence: u64,
    limit: usize,
) -> Result<Vec<ChangeRecord>, StorageError> {
    validate_device_id(device_id)?;
    if after_sequence > i64::MAX as u64 {
        return Err(StorageError::InvalidData(
            "sequence cursor exceeds i64::MAX".into(),
        ));
    }
    let limit = limit.min(i64::MAX as usize);
    let mut stmt = conn.prepare(
        "SELECT change_json FROM peer_sync_changes
         WHERE device_id = ?1 AND sequence > ?2
           AND NOT EXISTS (
               SELECT 1 FROM peer_sync_signed_changes s
               WHERE s.device_id = peer_sync_changes.device_id
           )
         ORDER BY sequence LIMIT ?3",
    )?;
    let rows = stmt.query_map(
        params![device_id, after_sequence as i64, limit as i64],
        |row| row.get::<_, String>(0),
    )?;
    let mut changes = Vec::new();
    for row in rows {
        changes.push(serde_json::from_str(&row?)?);
    }
    Ok(changes)
}

/// Exports records missing according to each peer-provided per-origin cursor.
/// A record is eligible only when it is within this sender's contiguous prefix for its
/// origin. Records are read by indexed lookup and sent round-robin across origins.
/// A durable rotation marker prevents a
/// continuously busy origin from monopolizing small batches. Callers can resume safely
/// from the contiguous cursors returned by [`device_cursor`].
pub fn export_changes(
    conn: &Connection,
    cursors: &[DeviceCursor],
    limit: usize,
) -> Result<Vec<ChangeRecord>, StorageError> {
    export_json_batch(conn, cursors, limit, false, None, None)?
        .into_iter()
        .map(|json| serde_json::from_str(&json).map_err(StorageError::from))
        .collect()
}

/// Exports only signed envelopes, including events originally created by other
/// devices and relayed through this database. Every envelope is reverified and
/// reauthorized before it is returned. Unsigned and unapproved origins are
/// never included, so revoking one origin does not block unrelated origins.
pub fn export_signed_changes<A: SignedChangeAuthorizer>(
    conn: &Connection,
    cursors: &[DeviceCursor],
    limit: usize,
    authorizer: &A,
) -> Result<Vec<SignedChangeRecord>, StorageError> {
    export_signed_changes_filtered(conn, cursors, limit, authorizer, None)
}

/// Restricts export to origins explicitly accepted by the receiving peer.
pub fn export_signed_changes_filtered<A: SignedChangeAuthorizer>(
    conn: &Connection,
    cursors: &[DeviceCursor],
    limit: usize,
    authorizer: &A,
    accepted_origins: Option<&[String]>,
) -> Result<Vec<SignedChangeRecord>, StorageError> {
    let rows = export_json_batch(
        conn,
        cursors,
        limit,
        true,
        Some(authorizer),
        accepted_origins,
    )?;
    let mut signed_changes = Vec::with_capacity(rows.len());
    for json in rows {
        let signed: SignedChangeRecord = serde_json::from_str(&json)?;
        let verified = provenance::verify(&signed)?;
        verified.record().validate()?;
        authorize_verified(&verified, authorizer)?;
        signed_changes.push(signed);
    }
    Ok(signed_changes)
}

fn export_json_batch(
    conn: &Connection,
    cursors: &[DeviceCursor],
    limit: usize,
    signed_only: bool,
    authorizer: Option<&dyn SignedChangeAuthorizer>,
    accepted_origins: Option<&[String]>,
) -> Result<Vec<String>, StorageError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    if limit > MAX_EXPORT_BATCH_SIZE {
        return Err(StorageError::InvalidData(
            "export batch exceeds 1024 records".into(),
        ));
    }
    let mut cursor_by_device = std::collections::HashMap::new();
    let mut accepted = std::collections::HashSet::new();
    if let Some(origins) = accepted_origins {
        for origin in origins {
            validate_device_id(origin)?;
            if !accepted.insert(origin.as_str()) {
                return Err(StorageError::InvalidData(
                    "duplicate accepted origin".into(),
                ));
            }
        }
    }
    for cursor in cursors {
        validate_device_id(&cursor.device_id)?;
        if cursor.contiguous_sequence > i64::MAX as u64 {
            return Err(StorageError::InvalidData(
                "sequence cursor exceeds i64::MAX".into(),
            ));
        }
        if cursor_by_device
            .insert(cursor.device_id.as_str(), cursor.contiguous_sequence)
            .is_some()
        {
            return Err(StorageError::InvalidData(format!(
                "duplicate cursor for device {:?}",
                cursor.device_id
            )));
        }
    }
    let tx = conn.unchecked_transaction()?;
    let origins_sql = if signed_only {
        "SELECT p.device_id, p.contiguous_sequence
         FROM peer_sync_progress p
         WHERE EXISTS (SELECT 1 FROM peer_sync_signed_changes s
                       WHERE s.device_id = p.device_id)
         ORDER BY p.device_id"
    } else {
        "SELECT p.device_id, p.contiguous_sequence
         FROM peer_sync_progress p
         WHERE NOT EXISTS (SELECT 1 FROM peer_sync_signed_changes s
                           WHERE s.device_id = p.device_id)
         ORDER BY p.device_id"
    };
    let origins = {
        let mut stmt = tx.prepare(origins_sql)?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
        })?;
        let mut origins = Vec::new();
        for row in rows {
            let (device_id, sender_contiguous) = row?;
            let receiver_contiguous = cursor_by_device
                .get(device_id.as_str())
                .copied()
                .unwrap_or(0);
            if sender_contiguous > receiver_contiguous {
                if accepted_origins.is_some() && !accepted.contains(device_id.as_str()) {
                    continue;
                }
                if let Some(authorizer) = authorizer {
                    let json: String = tx.query_row(
                        "SELECT signed_json FROM peer_sync_signed_changes
                         WHERE device_id = ?1 AND sequence = 1",
                        [&device_id],
                        |row| row.get(0),
                    )?;
                    let first: SignedChangeRecord = serde_json::from_str(&json)?;
                    let verified = provenance::verify(&first)?;
                    verified.record().validate()?;
                    if verified.origin() != device_id.as_str() {
                        return Err(StorageError::InvalidData(
                            "stored origin does not match signed event".into(),
                        ));
                    }
                    if !authorizer
                        .is_origin_approved(verified.origin(), verified.public_key())
                        .map_err(StorageError::Authorization)?
                    {
                        continue;
                    }
                }
                origins.push((device_id, sender_contiguous, receiver_contiguous));
            }
        }
        origins
    };
    if origins.is_empty() {
        tx.commit()?;
        return Ok(Vec::new());
    }

    let last_device: Option<String> = tx
        .query_row(
            "SELECT last_device_id FROM peer_sync_export_state WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let start = last_device
        .as_ref()
        .and_then(|last| {
            origins
                .iter()
                .position(|origin| origin.0.as_str() > last.as_str())
        })
        .unwrap_or(0);
    let rotated_indices: Vec<usize> = (0..origins.len())
        .map(|offset| (start + offset) % origins.len())
        .collect();

    let query = if signed_only {
        "SELECT signed_json FROM peer_sync_signed_changes
         WHERE device_id = ?1 AND sequence = ?2"
    } else {
        "SELECT change_json FROM peer_sync_changes
         WHERE device_id = ?1 AND sequence = ?2"
    };
    let mut stmt = tx.prepare(query)?;
    let mut positions: Vec<u64> = origins.iter().map(|origin| origin.2).collect();
    let mut exported = Vec::with_capacity(limit.min(origins.len()));
    let mut last_exported_device = None;
    loop {
        let mut advanced = false;
        for &origin_index in &rotated_indices {
            let (device_id, sender_contiguous, _) = &origins[origin_index];
            if positions[origin_index] >= *sender_contiguous {
                continue;
            }
            let next = positions[origin_index] + 1;
            let json: String = stmt.query_row(params![device_id, next as i64], |row| row.get(0))?;
            exported.push(json);
            positions[origin_index] = next;
            last_exported_device = Some(device_id.clone());
            advanced = true;
            if exported.len() == limit {
                break;
            }
        }
        if !advanced || exported.len() == limit {
            break;
        }
    }
    drop(stmt);
    if let Some(device_id) = last_exported_device {
        tx.execute(
            "INSERT INTO peer_sync_export_state (singleton, last_device_id)
             VALUES (1, ?1)
             ON CONFLICT(singleton) DO UPDATE SET last_device_id = excluded.last_device_id",
            [device_id],
        )?;
    }
    tx.commit()?;
    Ok(exported)
}

/// Queries the local materialized activity view, optionally including deleted entries.
pub fn activities(
    conn: &Connection,
    include_deleted: bool,
) -> Result<Vec<StoredActivity>, StorageError> {
    let sql = if include_deleted {
        "SELECT a.device_id, a.sequence, a.app_id, a.started_at_ms, a.duration_seconds,
                EXISTS(SELECT 1 FROM peer_sync_tombstones t
                       WHERE t.target_device_id = a.device_id
                         AND t.target_sequence = a.sequence)
         FROM peer_sync_activities a
         ORDER BY a.device_id, a.sequence"
    } else {
        "SELECT a.device_id, a.sequence, a.app_id, a.started_at_ms, a.duration_seconds, 0
         FROM peer_sync_activities a
         WHERE NOT EXISTS(SELECT 1 FROM peer_sync_tombstones t
                          WHERE t.target_device_id = a.device_id
                            AND t.target_sequence = a.sequence)
         ORDER BY a.device_id, a.sequence"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |row| {
        Ok(StoredActivity {
            key: EventKey {
                device_id: row.get(0)?,
                sequence: row.get::<_, i64>(1)? as u64,
            },
            payload: ActivityPayload {
                app_id: row.get(2)?,
                started_at_ms: row.get(3)?,
                duration_seconds: row.get::<_, i64>(4)? as u32,
            },
            deleted: row.get::<_, bool>(5)?,
        })
    })?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StorageError::from)
}

fn validate_device_id(device_id: &str) -> Result<(), StorageError> {
    if device_id.trim().is_empty()
        || device_id.len() > MAX_DEVICE_ID_BYTES
        || device_id.chars().any(char::is_control)
    {
        return Err(StorageError::InvalidData(
            "device id must be nonempty, at most 128 bytes, and contain no control characters"
                .into(),
        ));
    }
    Ok(())
}

fn validate_payload(payload: &ActivityPayload) -> Result<(), StorageError> {
    if payload.app_id.trim().is_empty()
        || payload.app_id.len() > MAX_APP_ID_BYTES
        || payload
            .app_id
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
    {
        return Err(StorageError::InvalidData(
            "app_id must be a nonempty identifier, not a path".into(),
        ));
    }
    if payload.started_at_ms < 0 {
        return Err(StorageError::InvalidData(
            "started_at_ms must be a nonnegative Unix timestamp".into(),
        ));
    }
    if payload.duration_seconds == 0 || payload.duration_seconds > MAX_ACTIVITY_SECONDS {
        return Err(StorageError::InvalidData(
            "duration_seconds must be between 1 and 2678400".into(),
        ));
    }
    let end = payload
        .started_at_ms
        .checked_add(i64::from(payload.duration_seconds) * 1000)
        .and_then(chrono::DateTime::from_timestamp_millis);
    if end.is_none() {
        return Err(StorageError::InvalidData(
            "activity end timestamp is out of range".into(),
        ));
    }
    Ok(())
}

fn validate_local_date(
    payload: &ActivityPayload,
    local_date: &str,
    utc_offset_seconds: i32,
) -> Result<(), StorageError> {
    let invalid = || StorageError::InvalidData("invalid source-device local date or offset".into());
    let date = NaiveDate::parse_from_str(local_date, "%Y-%m-%d").map_err(|_| invalid())?;
    if date.format("%Y-%m-%d").to_string() != local_date {
        return Err(invalid());
    }
    let offset = chrono::FixedOffset::east_opt(utc_offset_seconds).ok_or_else(invalid)?;
    let start = offset
        .timestamp_millis_opt(payload.started_at_ms)
        .single()
        .ok_or_else(invalid)?;
    let last_ms = payload
        .started_at_ms
        .checked_add(i64::from(payload.duration_seconds) * 1000 - 1)
        .ok_or_else(invalid)?;
    let last = offset
        .timestamp_millis_opt(last_ms)
        .single()
        .ok_or_else(invalid)?;
    if start.date_naive() != date || last.date_naive() != date {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        init(&conn).unwrap();
        conn
    }

    fn payload(app_id: &str) -> ActivityPayload {
        ActivityPayload {
            app_id: app_id.into(),
            started_at_ms: 1_700_000_000_000,
            duration_seconds: 90,
        }
    }

    fn created(device_id: &str, sequence: u64, app_id: &str) -> ChangeRecord {
        ChangeRecord {
            device_id: device_id.into(),
            sequence,
            change: Change::ActivityCreated {
                payload: payload(app_id),
            },
        }
    }

    fn signing_key() -> Ed25519KeyPair {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
    }

    #[derive(Clone, Copy)]
    struct TestAuthorization {
        approved: bool,
        allow_deletes: bool,
        fail: bool,
    }

    impl TestAuthorization {
        const ALLOW: Self = Self {
            approved: true,
            allow_deletes: true,
            fail: false,
        };
    }

    impl SignedChangeAuthorizer for TestAuthorization {
        fn is_origin_approved(&self, _origin: &str, _public_key: &[u8]) -> Result<bool, String> {
            if self.fail {
                Err("authorization backend unavailable".into())
            } else {
                Ok(self.approved)
            }
        }

        fn may_delete(
            &self,
            _origin: &str,
            _public_key: &[u8],
            _target: &EventKey,
        ) -> Result<bool, String> {
            if self.fail {
                Err("deletion policy unavailable".into())
            } else {
                Ok(self.allow_deletes)
            }
        }
    }

    fn signed_activity(pair: &Ed25519KeyPair, sequence: u64, app_id: &str) -> SignedChangeRecord {
        let record = ChangeRecord {
            device_id: provenance::origin_id(pair.public_key().as_ref()).unwrap(),
            sequence,
            change: Change::ActivityCreated {
                payload: payload(app_id),
            },
        };
        provenance::sign(&record, pair).unwrap()
    }

    #[test]
    fn init_is_idempotent_and_duplicates_are_idempotent_but_conflicts_fail() {
        let conn = db();
        init(&conn).unwrap();
        let record = created("device-a", 1, "browser");
        assert_eq!(
            apply_change(&conn, &record).unwrap(),
            ApplyOutcome::Applied {
                contiguous_through: 1
            }
        );
        assert_eq!(
            apply_change(&conn, &record).unwrap(),
            ApplyOutcome::Duplicate {
                contiguous_through: 1
            }
        );
        assert!(matches!(
            apply_change(&conn, &created("device-a", 1, "editor")),
            Err(StorageError::ConflictingDuplicate { .. })
        ));
        assert_eq!(activities(&conn, false).unwrap().len(), 1);
    }

    #[test]
    fn gaps_and_reordering_do_not_advance_cursor_past_missing_records() {
        let conn = db();
        assert_eq!(
            apply_change(&conn, &created("a", 3, "third")).unwrap(),
            ApplyOutcome::Applied {
                contiguous_through: 0
            }
        );
        assert_eq!(device_cursor(&conn, "a").unwrap().contiguous_sequence, 0);
        apply_change(&conn, &created("a", 1, "first")).unwrap();
        assert_eq!(device_cursor(&conn, "a").unwrap().contiguous_sequence, 1);
        apply_change(&conn, &created("a", 2, "second")).unwrap();
        assert_eq!(device_cursor(&conn, "a").unwrap().contiguous_sequence, 3);
    }

    #[test]
    fn tombstone_applied_before_create_never_allows_resurrection() {
        let conn = db();
        let tombstone = ChangeRecord {
            device_id: "deleter".into(),
            sequence: 1,
            change: Change::ActivityDeleted {
                target: EventKey {
                    device_id: "origin".into(),
                    sequence: 7,
                },
            },
        };
        apply_change(&conn, &tombstone).unwrap();
        apply_change(&conn, &created("origin", 7, "browser")).unwrap();
        assert!(activities(&conn, false).unwrap().is_empty());
        let all = activities(&conn, true).unwrap();
        assert_eq!(all.len(), 1);
        assert!(all[0].deleted);
    }

    #[test]
    fn forwarding_preserves_origin_keys_across_three_peers_and_exports_gaps() {
        let a = db();
        let b = db();
        let c = db();
        let first = create_local_activity(&a, "a", payload("browser")).unwrap();
        let second = create_local_activity(&a, "a", payload("editor")).unwrap();
        let transferred = export_changes(&a, &[], 10).unwrap();
        assert_eq!(transferred, vec![first.clone(), second.clone()]);
        apply_change(&b, &transferred[1]).unwrap();
        assert_eq!(device_cursor(&b, "a").unwrap().contiguous_sequence, 0);
        apply_change(&b, &transferred[0]).unwrap();
        let to_peer_c = export_changes(&b, &[], 10).unwrap();
        for event in to_peer_c.into_iter().rev() {
            apply_change(&c, &event).unwrap();
        }
        assert_eq!(device_cursor(&c, "a").unwrap().contiguous_sequence, 2);
        assert_eq!(activities(&c, false).unwrap().len(), 2);
        assert_eq!(changes_for_device(&c, "a", 1, 10).unwrap(), vec![second]);
    }

    #[test]
    fn export_withholds_sender_gaps_and_fairly_forwards_other_origins_with_limit_one() {
        let sender = db();
        let relay = db();
        let receiver = db();
        let a1 = created("a", 1, "a-one");
        let a3 = created("a", 3, "a-three");
        let b1 = created("b", 1, "b-one");
        apply_change(&sender, &a1).unwrap();
        apply_change(&sender, &a3).unwrap();
        apply_change(&sender, &b1).unwrap();

        let first = export_changes(&sender, &[], 1).unwrap();
        assert_eq!(first, vec![a1.clone()]);
        apply_change(&relay, &first[0]).unwrap();

        // The sender's out-of-order a:3 is beyond its contiguous prefix. The next
        // batch therefore advances origin b instead of repeating a:3 forever.
        let relay_cursors = vec![
            device_cursor(&relay, "a").unwrap(),
            device_cursor(&relay, "b").unwrap(),
        ];
        let second = export_changes(&sender, &relay_cursors, 1).unwrap();
        assert_eq!(second, vec![b1.clone()]);
        apply_change(&relay, &second[0]).unwrap();
        let relay_cursors = vec![
            device_cursor(&relay, "a").unwrap(),
            device_cursor(&relay, "b").unwrap(),
        ];
        assert!(export_changes(&sender, &relay_cursors, 1)
            .unwrap()
            .is_empty());

        let a2 = created("a", 2, "a-two");
        apply_change(&sender, &a2).unwrap();
        let a2_batch = export_changes(&sender, &relay_cursors, 1).unwrap();
        assert_eq!(a2_batch, vec![a2.clone()]);
        apply_change(&relay, &a2_batch[0]).unwrap();
        let relay_cursors = vec![
            device_cursor(&relay, "a").unwrap(),
            device_cursor(&relay, "b").unwrap(),
        ];
        let a3_batch = export_changes(&sender, &relay_cursors, 1).unwrap();
        assert_eq!(a3_batch, vec![a3.clone()]);
        apply_change(&relay, &a3_batch[0]).unwrap();

        // Forwarding through a third peer uses one-record batches and rotates origins
        // at each peer cursor instead of draining one origin's entire backlog first.
        let mut received = Vec::new();
        loop {
            let cursors = vec![
                device_cursor(&receiver, "a").unwrap(),
                device_cursor(&receiver, "b").unwrap(),
            ];
            let batch = export_changes(&relay, &cursors, 1).unwrap();
            if batch.is_empty() {
                break;
            }
            received.extend(batch.iter().cloned());
            apply_change(&receiver, &batch[0]).unwrap();
        }
        assert_eq!(
            received,
            vec![a1, b1, a2, a3],
            "rotation interleaves origins, and all origins reach the relay"
        );
        assert_eq!(
            device_cursor(&receiver, "a").unwrap().contiguous_sequence,
            3
        );
        assert_eq!(
            device_cursor(&receiver, "b").unwrap().contiguous_sequence,
            1
        );
    }

    #[test]
    fn rotating_tie_break_prevents_a_continuously_busy_origin_from_starving_another() {
        let sender = db();
        let receiver = db();
        apply_change(&sender, &created("a", 1, "a-one")).unwrap();
        apply_change(&sender, &created("b", 1, "b-one")).unwrap();

        let first = export_changes(&sender, &[], 1).unwrap();
        assert_eq!(first[0].device_id, "a");
        apply_change(&receiver, &first[0]).unwrap();

        // The busy origin gets another event before the next request. The persisted
        // round-robin marker still allows the already-pending b:1 to make progress.
        apply_change(&sender, &created("a", 2, "a-two")).unwrap();
        let cursors = vec![
            device_cursor(&receiver, "a").unwrap(),
            device_cursor(&receiver, "b").unwrap(),
        ];
        let second = export_changes(&sender, &cursors, 1).unwrap();
        assert_eq!(second[0].device_id, "b");
        apply_change(&receiver, &second[0]).unwrap();
        assert_eq!(
            device_cursor(&receiver, "b").unwrap().contiguous_sequence,
            1
        );
    }

    #[test]
    fn export_rejects_oversized_batches() {
        let conn = db();
        create_local_activity(&conn, "a", payload("browser")).unwrap();
        assert_eq!(export_changes(&conn, &[], 1024).unwrap().len(), 1);
        assert!(matches!(
            export_changes(&conn, &[], 1025),
            Err(StorageError::InvalidData(_))
        ));
    }

    #[test]
    fn signed_records_forward_through_three_peers_and_duplicate_replay_is_safe() {
        let a = db();
        let b = db();
        let c = db();
        let key_a = signing_key();
        let key_b = signing_key();
        let created_a =
            create_local_signed_activity(&a, &key_a, payload("browser"), &TestAuthorization::ALLOW)
                .unwrap();
        let created_b =
            create_local_signed_activity(&b, &key_b, payload("editor"), &TestAuthorization::ALLOW)
                .unwrap();
        let origin_a = created_a.record.device_id.clone();
        let origin_b = created_b.record.device_id.clone();

        fn transfer(
            source: &Connection,
            target: &Connection,
            origins: &[String],
            limit: usize,
        ) -> Vec<SignedChangeRecord> {
            let cursors = origins
                .iter()
                .map(|origin| device_cursor(target, origin).unwrap())
                .collect::<Vec<_>>();
            let batch =
                export_signed_changes(source, &cursors, limit, &TestAuthorization::ALLOW).unwrap();
            for envelope in &batch {
                assert!(matches!(
                    apply_signed_change(target, envelope, &TestAuthorization::ALLOW).unwrap(),
                    ApplyOutcome::Applied { .. }
                ));
                assert!(matches!(
                    apply_signed_change(target, envelope, &TestAuthorization::ALLOW).unwrap(),
                    ApplyOutcome::Duplicate { .. }
                ));
            }
            batch
        }

        transfer(&a, &b, &[origin_a.clone(), origin_b.clone()], 10);
        transfer(&b, &c, &[origin_a.clone(), origin_b.clone()], 10);
        let deleted_a = create_local_signed_delete(
            &a,
            &key_a,
            created_a.record.key(),
            &TestAuthorization::ALLOW,
        )
        .unwrap();
        assert_eq!(deleted_a.record.sequence, 2);
        transfer(&a, &b, &[origin_a.clone(), origin_b.clone()], 10);
        transfer(&b, &c, &[origin_a.clone(), origin_b.clone()], 10);
        transfer(&b, &a, &[origin_a.clone(), origin_b.clone()], 10);

        let relayed = export_signed_changes(&c, &[], 10, &TestAuthorization::ALLOW).unwrap();
        assert!(relayed.iter().any(|change| {
            change.record == created_a.record
                && change.public_key == created_a.public_key
                && change.signature == created_a.signature
        }));
        assert!(relayed
            .iter()
            .any(|change| change.record == created_b.record));
        let visible = activities(&c, false).unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].payload.app_id, "editor");
        assert_eq!(activities(&c, true).unwrap().len(), 2);
    }

    #[test]
    fn signed_tampering_and_conflicting_duplicate_envelopes_are_rejected() {
        let conn = db();
        let pair = signing_key();
        let valid = signed_activity(&pair, 1, "browser");
        let mut tampered = valid.clone();
        tampered.signature[0] ^= 1;
        assert!(matches!(
            apply_signed_change(&conn, &tampered, &TestAuthorization::ALLOW),
            Err(StorageError::Provenance(ProvenanceError::InvalidSignature))
        ));
        assert_eq!(
            device_cursor(&conn, &valid.record.device_id)
                .unwrap()
                .contiguous_sequence,
            0
        );

        apply_signed_change(&conn, &valid, &TestAuthorization::ALLOW).unwrap();
        let conflict = signed_activity(&pair, 1, "different-event");
        assert!(matches!(
            apply_signed_change(&conn, &conflict, &TestAuthorization::ALLOW),
            Err(StorageError::ConflictingDuplicate { .. })
        ));
        assert_eq!(
            activities(&conn, false).unwrap()[0].payload.app_id,
            "browser"
        );
    }

    #[test]
    fn signed_apply_rejects_unknown_origins_and_unauthorized_deletions() {
        let conn = db();
        let pair = signing_key();
        let unknown = signed_activity(&pair, 1, "unknown");
        let denied = TestAuthorization {
            approved: false,
            ..TestAuthorization::ALLOW
        };
        assert!(matches!(
            apply_signed_change(&conn, &unknown, &denied),
            Err(StorageError::UnapprovedOrigin(_))
        ));
        assert_eq!(
            device_cursor(&conn, &unknown.record.device_id)
                .unwrap()
                .contiguous_sequence,
            0
        );
        let relay = db();
        apply_signed_change(&relay, &unknown, &TestAuthorization::ALLOW).unwrap();
        assert!(export_signed_changes(&relay, &[], 10, &denied)
            .unwrap()
            .is_empty());

        let owner = signing_key();
        let created = create_local_signed_activity(
            &conn,
            &owner,
            payload("owned"),
            &TestAuthorization::ALLOW,
        )
        .unwrap();
        let deleter = signing_key();
        let deletion_record = ChangeRecord {
            device_id: provenance::origin_id(deleter.public_key().as_ref()).unwrap(),
            sequence: 1,
            change: Change::ActivityDeleted {
                target: created.record.key(),
            },
        };
        let deletion = provenance::sign(&deletion_record, &deleter).unwrap();
        let no_deletes = TestAuthorization {
            allow_deletes: false,
            ..TestAuthorization::ALLOW
        };
        assert!(matches!(
            apply_signed_change(&conn, &deletion, &no_deletes),
            Err(StorageError::UnauthorizedDelete { .. })
        ));
        assert_eq!(activities(&conn, false).unwrap().len(), 1);
        apply_signed_change(&conn, &deletion, &TestAuthorization::ALLOW).unwrap();
        assert!(activities(&conn, false).unwrap().is_empty());
    }

    #[test]
    fn signed_authorization_failure_rolls_back_event_and_local_sequence() {
        let conn = db();
        let pair = signing_key();
        let failing = TestAuthorization {
            fail: true,
            ..TestAuthorization::ALLOW
        };
        assert!(matches!(
            create_local_signed_activity(&conn, &pair, payload("browser"), &failing),
            Err(StorageError::Authorization(_))
        ));
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM peer_sync_changes", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM peer_sync_signed_changes", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
            0
        );
        let first = create_local_signed_activity(
            &conn,
            &pair,
            payload("browser"),
            &TestAuthorization::ALLOW,
        )
        .unwrap();
        assert_eq!(first.record.sequence, 1);
    }

    #[test]
    fn signed_database_failure_rolls_back_envelope_record_and_materialized_row() {
        let conn = db();
        conn.execute_batch(
            "CREATE TRIGGER peer_sync_test_fail_activity
             BEFORE INSERT ON peer_sync_activities
             BEGIN
                SELECT RAISE(ABORT, 'injected materialization failure');
             END;",
        )
        .unwrap();
        let pair = signing_key();
        let signed = signed_activity(&pair, 1, "browser");
        assert!(matches!(
            apply_signed_change(&conn, &signed, &TestAuthorization::ALLOW),
            Err(StorageError::Sqlite(_))
        ));
        for table in [
            "peer_sync_signed_changes",
            "peer_sync_changes",
            "peer_sync_activities",
        ] {
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "{table} must roll back with the failed event");
        }
        assert_eq!(
            device_cursor(&conn, &signed.record.device_id)
                .unwrap()
                .contiguous_sequence,
            0
        );
        conn.execute_batch("DROP TRIGGER peer_sync_test_fail_activity")
            .unwrap();
        apply_signed_change(&conn, &signed, &TestAuthorization::ALLOW).unwrap();
        assert_eq!(
            device_cursor(&conn, &signed.record.device_id)
                .unwrap()
                .contiguous_sequence,
            1
        );
    }

    #[test]
    fn signed_envelope_and_usage_row_share_the_callers_transaction() {
        let conn = db();
        conn.execute_batch("CREATE TABLE usage_rows (id INTEGER PRIMARY KEY, label TEXT)") // caller-owned table
            .unwrap();
        let pair = signing_key();
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute("INSERT INTO usage_rows (label) VALUES ('rolled back')", [])
            .unwrap();
        create_local_signed_activity_in_transaction(
            &tx,
            &pair,
            payload("browser"),
            &TestAuthorization::ALLOW,
        )
        .unwrap();
        tx.rollback().unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM usage_rows", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM peer_sync_signed_changes", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
            0
        );

        let tx = conn.unchecked_transaction().unwrap();
        tx.execute("INSERT INTO usage_rows (label) VALUES ('committed')", [])
            .unwrap();
        let signed = create_local_signed_activity_in_transaction(
            &tx,
            &pair,
            payload("browser"),
            &TestAuthorization::ALLOW,
        )
        .unwrap();
        tx.commit().unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM usage_rows", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        let stored: String = conn
            .query_row(
                "SELECT signed_json FROM peer_sync_signed_changes
                 WHERE device_id = ?1 AND sequence = ?2",
                params![signed.record.device_id, signed.record.sequence as i64],
                |row| row.get(0),
            )
            .unwrap();
        let persisted: SignedChangeRecord = serde_json::from_str(&stored).unwrap();
        assert_eq!(persisted.public_key, signed.public_key);
        assert_eq!(persisted.signature, signed.signature);
    }

    #[test]
    fn signed_envelope_survives_database_connection_reopen() {
        let uri = format!(
            "file:timelens-signed-persistence-{}?mode=memory&cache=shared",
            uuid::Uuid::new_v4()
        );
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
            | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
            | rusqlite::OpenFlags::SQLITE_OPEN_URI;
        let first = Connection::open_with_flags(&uri, flags).unwrap();
        init(&first).unwrap();
        let pair = signing_key();
        let signed = create_local_signed_activity(
            &first,
            &pair,
            payload("persisted"),
            &TestAuthorization::ALLOW,
        )
        .unwrap();
        let reopened = Connection::open_with_flags(&uri, flags).unwrap();
        let stored: String = reopened
            .query_row(
                "SELECT signed_json FROM peer_sync_signed_changes
                 WHERE device_id = ?1 AND sequence = 1",
                [&signed.record.device_id],
                |row| row.get(0),
            )
            .unwrap();
        let persisted: SignedChangeRecord = serde_json::from_str(&stored).unwrap();
        assert_eq!(persisted.public_key, signed.public_key);
        assert_eq!(persisted.signature, signed.signature);
        provenance::verify(&persisted).unwrap();
    }

    #[test]
    fn signed_export_is_gap_safe_bounded_and_never_downgrades_unsigned_rows() {
        let sender = db();
        let receiver = db();
        let downstream = db();
        let pair = signing_key();
        let first =
            create_local_signed_activity(&sender, &pair, payload("one"), &TestAuthorization::ALLOW)
                .unwrap();
        let second =
            create_local_signed_activity(&sender, &pair, payload("two"), &TestAuthorization::ALLOW)
                .unwrap();
        let third = create_local_signed_activity(
            &sender,
            &pair,
            payload("three"),
            &TestAuthorization::ALLOW,
        )
        .unwrap();
        assert!(export_changes(&sender, &[], 10).unwrap().is_empty());
        assert!(changes_for_device(&sender, &first.record.device_id, 0, 10)
            .unwrap()
            .is_empty());
        let legacy = db();
        apply_change(&legacy, &created("legacy", 1, "unsigned")).unwrap();
        assert!(
            export_signed_changes(&legacy, &[], 10, &TestAuthorization::ALLOW)
                .unwrap()
                .is_empty()
        );

        apply_signed_change(&receiver, &third, &TestAuthorization::ALLOW).unwrap();
        assert_eq!(
            device_cursor(&receiver, &third.record.device_id)
                .unwrap()
                .contiguous_sequence,
            0
        );
        assert!(
            export_signed_changes(&receiver, &[], 1, &TestAuthorization::ALLOW)
                .unwrap()
                .is_empty()
        );
        apply_signed_change(&receiver, &first, &TestAuthorization::ALLOW).unwrap();

        let mut downstream_cursor = device_cursor(&downstream, &first.record.device_id).unwrap();
        let batch = export_signed_changes(
            &receiver,
            &[downstream_cursor.clone()],
            1,
            &TestAuthorization::ALLOW,
        )
        .unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].record, first.record);
        apply_signed_change(&downstream, &batch[0], &TestAuthorization::ALLOW).unwrap();
        downstream_cursor = device_cursor(&downstream, &downstream_cursor.device_id).unwrap();

        apply_signed_change(&receiver, &second, &TestAuthorization::ALLOW).unwrap();
        assert_eq!(
            device_cursor(&receiver, &downstream_cursor.device_id)
                .unwrap()
                .contiguous_sequence,
            3
        );
        let batch = export_signed_changes(
            &receiver,
            &[downstream_cursor.clone()],
            1,
            &TestAuthorization::ALLOW,
        )
        .unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].record.sequence, 2);
        apply_signed_change(&downstream, &batch[0], &TestAuthorization::ALLOW).unwrap();
        downstream_cursor = device_cursor(&downstream, &downstream_cursor.device_id).unwrap();
        let batch = export_signed_changes(
            &receiver,
            &[downstream_cursor],
            1,
            &TestAuthorization::ALLOW,
        )
        .unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].record.sequence, 3);
    }

    #[test]
    fn local_sequence_allocation_and_payload_validation_are_atomic() {
        let conn = db();
        let first = create_local_activity(&conn, "local", payload("browser")).unwrap();
        let rejected = create_local_activity(&conn, "local", payload("C:\\secret\\app.exe"));
        assert!(matches!(rejected, Err(StorageError::InvalidData(_))));
        let mut overflow = payload("browser");
        overflow.started_at_ms = i64::MAX;
        assert!(matches!(
            create_local_activity(&conn, "local", overflow),
            Err(StorageError::InvalidData(_))
        ));
        let second = create_local_activity(&conn, "local", payload("editor")).unwrap();
        assert_eq!((first.sequence, second.sequence), (1, 2));
    }

    #[test]
    fn serialized_payload_rejects_title_and_path_fields() {
        let json = r#"{"device_id":"a","sequence":1,"change":{"type":"activity_created","data":{"payload":{"app_id":"browser","started_at_ms":1,"duration_seconds":1,"title":"private"}}}}"#;
        assert!(serde_json::from_str::<ChangeRecord>(json).is_err());
    }
}
