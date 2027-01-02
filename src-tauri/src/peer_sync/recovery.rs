//! Fail-closed guard against moving a peer-sync database or restoring an older
//! database while retaining the platform-local marker.
//!
//! The marker must live outside SQLite and outside every application backup.
//! Call [`RecoveryGuard::initialize`] only after the user deliberately creates
//! a new sync identity; never initialize a missing marker automatically for an
//! existing identity. Before enabling sync, call [`RecoveryGuard::check`].
//! Before allocating local sequences, call [`RecoveryGuard::reserve_sequences`]
//! for the complete batch. Persist exactly that contiguous range in one SQLite
//! transaction, then commit and call `check`; no record may be published before
//! `check` succeeds. The caller must serialize this entire sequence against all
//! local writers and sync/export. A split-at-midnight activity may need multiple
//! sequences and must reserve the entire range before its single transaction.
//!
//! Marker updates are written to a sibling file, synced, atomically renamed,
//! and the parent directory is synced on Unix. A crash after reservation but
//! before the SQLite row commits leaves a pending reservation and deliberately
//! blocks further sync; there is no automatic sequence reuse. SQLite is set to
//! `synchronous=FULL` and an immediate transaction serializes guard operations.
//! The caller must commit its subsequent write on a connection configured for
//! FULL synchronization and a durable filesystem. Guarantees rely on the OS
//! and filesystem honoring sync/rename; storage that lies about flushes and
//! platforms without a durable directory-sync implementation are unsupported.
//! Errors never delete or rewrite the database.
//!
//! This detects a database moved without its separate marker (missing marker or
//! identity mismatch), and rollback below a sequence durably reserved by this
//! guard. It cannot detect copying/restoring the database *and* the marker
//! together, a full-machine snapshot that rolls both back, tampering by a local
//! administrator, selective alteration/deletion of already confirmed rows that
//! leaves the maximum unchanged, or rollback before the guard has ever durably
//! observed a sequence. Recovery from a detected condition requires an explicit
//! user action such as restoring the matching database/marker pair or creating
//! a new sync identity and pairing again.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

const MARKER_VERSION: u32 = 1;
const MAX_MARKER_BYTES: u64 = 4096;
const MAX_DEVICE_ID_BYTES: usize = 128;
/// Maximum number of sequences that can be reserved by one transaction.
pub const MAX_RESERVATION_COUNT: u64 = 1024;

#[derive(Debug)]
pub enum RecoveryError {
    Database(rusqlite::Error),
    Io(io::Error),
    #[cfg(not(unix))]
    UnsupportedPlatform,
    InvalidDeviceId,
    MarkerAlreadyExists,
    MarkerMissing,
    InvalidMarker,
    IdentityMismatch,
    IdentityHasHistory {
        sequence: u64,
    },
    RollbackDetected {
        database: u64,
        marker: u64,
    },
    PendingReservation {
        sequence: u64,
    },
    UnexpectedSequence {
        database: u64,
        expected: u64,
    },
    IncompleteReservation {
        first: u64,
        last: u64,
    },
    InvalidReservationCount,
    SequenceExhausted,
}

impl fmt::Display for RecoveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(error) => write!(f, "peer-sync recovery database error: {error}"),
            Self::Io(error) => write!(f, "peer-sync recovery marker error: {error}"),
            #[cfg(not(unix))]
            Self::UnsupportedPlatform => {
                f.write_str("durable peer-sync recovery markers are unsupported on this platform")
            }
            Self::InvalidDeviceId => f.write_str("peer-sync device identity is invalid"),
            Self::MarkerAlreadyExists => {
                f.write_str("peer-sync recovery marker already exists; refusing to replace it")
            }
            Self::MarkerMissing => f.write_str(
                "peer-sync recovery marker is missing; restore it or explicitly create a new sync identity",
            ),
            Self::InvalidMarker => f.write_str(
                "peer-sync recovery marker is invalid; sync is blocked pending user recovery",
            ),
            Self::IdentityMismatch => f.write_str(
                "database device identity does not match this device's recovery marker",
            ),
            Self::IdentityHasHistory { sequence } => write!(
                f,
                "cannot initialize recovery for an identity with existing sequence {sequence}"
            ),
            Self::RollbackDetected { database, marker } => write!(
                f,
                "peer-sync database rollback detected (database sequence {database}, durable marker sequence {marker})"
            ),
            Self::PendingReservation { sequence } => write!(
                f,
                "peer-sync sequence {sequence} was reserved but is not present in the database; sync is blocked pending user recovery"
            ),
            Self::UnexpectedSequence { database, expected } => write!(
                f,
                "peer-sync database advanced without a matching reservation (database sequence {database}, expected {expected})"
            ),
            Self::IncompleteReservation { first, last } => write!(
                f,
                "peer-sync reserved range {first}..={last} is incomplete"
            ),
            Self::InvalidReservationCount => write!(
                f,
                "peer-sync reservation count must be between 1 and {MAX_RESERVATION_COUNT}"
            ),
            Self::SequenceExhausted => f.write_str("peer-sync sequence space is exhausted"),
        }
    }
}

impl std::error::Error for RecoveryError {}

impl From<rusqlite::Error> for RecoveryError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

impl From<io::Error> for RecoveryError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A durable sequence floor bound to one device identity by a separate local
/// marker file.
#[derive(Debug, Clone)]
pub struct RecoveryGuard {
    marker_path: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    version: u32,
    device_id: String,
    high_water: u64,
    pending: Option<u64>,
}

impl RecoveryGuard {
    /// Points to an existing marker. This does not create or validate it; call
    /// `check` before using the identity. Missing markers fail closed.
    pub fn open(marker_path: impl AsRef<Path>) -> Self {
        Self {
            marker_path: marker_path.as_ref().to_path_buf(),
        }
    }

    /// Establishes the external marker for a freshly-created identity.
    ///
    /// This is a one-time, explicit enrollment step. If an identity already
    /// exists but its marker is absent, do not call this to silently adopt it:
    /// require the user to restore the marker or rotate the identity. The
    /// caller must establish that the identity is newly generated, unused and
    /// exclusively owned; an empty change log alone cannot prove freshness.
    /// Synchronization and all local writers must stay locked until enrollment
    /// succeeds. This method requires an autocommit connection.
    pub fn initialize(
        conn: &Connection,
        marker_path: impl AsRef<Path>,
        device_id: &str,
    ) -> Result<Self, RecoveryError> {
        let marker_path = marker_path.as_ref().to_path_buf();
        with_immediate_transaction(conn, || {
            Self::initialize_new_in_transaction(conn, &marker_path, device_id)
        })
    }

    /// Enroll a freshly generated identity while its creation transaction is
    /// still open. If the database commit fails, the marker may remain orphaned;
    /// it must never be reused for a different identity.
    pub fn initialize_new_in_transaction(
        conn: &Connection,
        marker_path: impl AsRef<Path>,
        device_id: &str,
    ) -> Result<Self, RecoveryError> {
        ensure_supported()?;
        validate_device_id(device_id)?;
        if conn.is_autocommit() {
            return Err(RecoveryError::InvalidMarker);
        }
        let marker_path = marker_path.as_ref().to_path_buf();
        if marker_path.exists() {
            return Err(RecoveryError::MarkerAlreadyExists);
        }
        let sequence = database_sequence(conn, device_id)?;
        if sequence != 0 {
            return Err(RecoveryError::IdentityHasHistory { sequence });
        }
        let marker = Marker {
            version: MARKER_VERSION,
            device_id: device_id.to_owned(),
            high_water: 0,
            pending: None,
        };
        let encoded = encode_marker(&marker)?;
        write_new_marker(&marker_path, &encoded)?;
        Ok(Self { marker_path })
    }

    /// Checks marker identity and database sequence, finalizing a committed
    /// reservation only when its entire range exists and ends at the exact
    /// expected database maximum.
    pub fn check(&self, conn: &Connection, device_id: &str) -> Result<(), RecoveryError> {
        ensure_supported()?;
        validate_device_id(device_id)?;
        with_immediate_transaction(conn, || {
            let database = database_sequence(conn, device_id)?;
            let mut marker = self.read_marker()?;
            self.check_identity(&marker, device_id)?;
            reconcile(conn, device_id, &mut marker, database)?;
            self.write_marker(&marker)
        })
    }

    /// Durably reserves one sequence; equivalent to `reserve_sequences(..., 1)`.
    ///
    /// The caller must persist exactly this sequence before calling `check`
    /// again. If storage fails after this call, the unresolved reservation
    /// blocks future checks rather than risking sequence reuse.
    pub fn reserve_next_sequence(
        &self,
        conn: &Connection,
        device_id: &str,
    ) -> Result<u64, RecoveryError> {
        Ok(*self.reserve_sequences(conn, device_id, 1)?.start())
    }

    /// Durably reserves an inclusive contiguous range of local sequences.
    ///
    /// The caller must commit every sequence in the range in one FULL-sync
    /// SQLite transaction, with exclusive coordination against other writers
    /// and publication until `check` succeeds. Failed/incomplete writes leave
    /// the pending range unresolved and require explicit recovery.
    pub fn reserve_sequences(
        &self,
        conn: &Connection,
        device_id: &str,
        count: u64,
    ) -> Result<std::ops::RangeInclusive<u64>, RecoveryError> {
        ensure_supported()?;
        validate_device_id(device_id)?;
        if count == 0 || count > MAX_RESERVATION_COUNT {
            return Err(RecoveryError::InvalidReservationCount);
        }
        with_immediate_transaction(conn, || {
            let database = database_sequence(conn, device_id)?;
            let mut marker = self.read_marker()?;
            self.check_identity(&marker, device_id)?;
            reconcile(conn, device_id, &mut marker, database)?;
            let last = database
                .checked_add(count)
                .filter(|sequence| *sequence <= i64::MAX as u64)
                .ok_or(RecoveryError::SequenceExhausted)?;
            let first = database + 1;
            marker.pending = Some(last);
            self.write_marker(&marker)?;
            Ok(first..=last)
        })
    }

    fn check_identity(&self, marker: &Marker, device_id: &str) -> Result<(), RecoveryError> {
        if marker.device_id != device_id {
            return Err(RecoveryError::IdentityMismatch);
        }
        Ok(())
    }

    fn read_marker(&self) -> Result<Marker, RecoveryError> {
        let metadata = match fs::symlink_metadata(&self.marker_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(RecoveryError::MarkerMissing)
            }
            Err(error) => return Err(RecoveryError::Io(error)),
        };
        if !metadata.file_type().is_file() || metadata.len() > MAX_MARKER_BYTES {
            return Err(RecoveryError::InvalidMarker);
        }
        let file = File::open(&self.marker_path)?;
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(MAX_MARKER_BYTES + 1).read_to_end(&mut bytes)?;
        let marker: Marker =
            serde_json::from_slice(&bytes).map_err(|_| RecoveryError::InvalidMarker)?;
        if marker.version != MARKER_VERSION
            || validate_device_id(&marker.device_id).is_err()
            || marker.high_water > i64::MAX as u64
            || marker.pending.is_some_and(|sequence| {
                sequence > i64::MAX as u64
                    || sequence <= marker.high_water
                    || sequence - marker.high_water > MAX_RESERVATION_COUNT
            })
        {
            return Err(RecoveryError::InvalidMarker);
        }
        Ok(marker)
    }

    fn write_marker(&self, marker: &Marker) -> Result<(), RecoveryError> {
        let encoded = encode_marker(marker)?;
        atomic_replace(&self.marker_path, &encoded)
    }
}

#[cfg(unix)]
fn ensure_supported() -> Result<(), RecoveryError> {
    Ok(())
}

#[cfg(not(unix))]
fn ensure_supported() -> Result<(), RecoveryError> {
    Err(RecoveryError::UnsupportedPlatform)
}

fn validate_device_id(device_id: &str) -> Result<(), RecoveryError> {
    if device_id.is_empty() || device_id.len() > MAX_DEVICE_ID_BYTES {
        return Err(RecoveryError::InvalidDeviceId);
    }
    Ok(())
}

fn encode_marker(marker: &Marker) -> Result<Vec<u8>, RecoveryError> {
    serde_json::to_vec(marker).map_err(|_| RecoveryError::InvalidMarker)
}

fn database_sequence(conn: &Connection, device_id: &str) -> Result<u64, RecoveryError> {
    let sequence: i64 = conn.query_row(
        "SELECT COALESCE(MAX(sequence), 0)
         FROM peer_sync_changes WHERE device_id = ?1",
        [device_id],
        |row| row.get(0),
    )?;
    u64::try_from(sequence).map_err(|_| RecoveryError::InvalidMarker)
}

fn reconcile(
    conn: &Connection,
    device_id: &str,
    marker: &mut Marker,
    database: u64,
) -> Result<(), RecoveryError> {
    if database < marker.high_water {
        return Err(RecoveryError::RollbackDetected {
            database,
            marker: marker.high_water,
        });
    }
    if let Some(pending) = marker.pending {
        if database < pending {
            return Err(RecoveryError::PendingReservation { sequence: pending });
        }
        if database > pending {
            return Err(RecoveryError::UnexpectedSequence {
                database,
                expected: pending,
            });
        }
        let first = marker.high_water + 1;
        let count: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT sequence) FROM peer_sync_changes
             WHERE device_id = ?1 AND sequence >= ?2 AND sequence <= ?3",
            rusqlite::params![device_id, first as i64, pending as i64],
            |row| row.get(0),
        )?;
        if count as u64 != pending - marker.high_water {
            return Err(RecoveryError::IncompleteReservation {
                first,
                last: pending,
            });
        }
        marker.pending = None;
        marker.high_water = pending;
    } else if database != marker.high_water {
        return Err(RecoveryError::UnexpectedSequence {
            database,
            expected: marker.high_water,
        });
    }
    Ok(())
}

fn with_immediate_transaction<T>(
    conn: &Connection,
    operation: impl FnOnce() -> Result<T, RecoveryError>,
) -> Result<T, RecoveryError> {
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let result = operation();
    match result {
        Ok(value) => match conn.execute_batch("COMMIT") {
            Ok(()) => Ok(value),
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(RecoveryError::Database(error))
            }
        },
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

fn write_new_marker(path: &Path, contents: &[u8]) -> Result<(), RecoveryError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(contents)?;
    file.sync_all()?;
    sync_directory(parent)?;
    Ok(())
}

fn atomic_replace(path: &Path, contents: &[u8]) -> Result<(), RecoveryError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let temp_path = parent.join(format!(
        ".timelens-peer-sync-recovery-{}.tmp",
        uuid::Uuid::new_v4()
    ));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp_path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, path)?;
        sync_directory(parent)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> Result<(), RecoveryError> {
    File::open(path)?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> Result<(), RecoveryError> {
    Err(RecoveryError::UnsupportedPlatform)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rusqlite::params;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::current_dir()
                .unwrap()
                .join("target")
                .join(format!("peer-sync-recovery-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn database(path: &Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=DELETE;
             CREATE TABLE peer_sync_changes (
                 device_id TEXT NOT NULL,
                 sequence INTEGER NOT NULL,
                 PRIMARY KEY(device_id, sequence)
             );",
        )
        .unwrap();
        conn
    }

    fn insert_sequence(conn: &Connection, device_id: &str, sequence: u64) {
        conn.execute(
            "INSERT INTO peer_sync_changes (device_id, sequence) VALUES (?1, ?2)",
            params![device_id, sequence as i64],
        )
        .unwrap();
    }

    #[test]
    fn marker_survives_reopen_and_committed_reservations() {
        let dir = TestDir::new();
        let db_path = dir.path("db.sqlite");
        let marker_path = dir.path("marker.json");
        let conn = database(&db_path);
        let guard = RecoveryGuard::initialize(&conn, &marker_path, "device-a").unwrap();

        assert_eq!(guard.reserve_next_sequence(&conn, "device-a").unwrap(), 1);
        insert_sequence(&conn, "device-a", 1);
        drop(conn);

        let reopened = Connection::open(&db_path).unwrap();
        let reopened_guard = RecoveryGuard {
            marker_path: marker_path.clone(),
        };
        reopened_guard.check(&reopened, "device-a").unwrap();
        assert!(matches!(
            RecoveryGuard::initialize(&reopened, marker_path, "device-a"),
            Err(RecoveryError::MarkerAlreadyExists)
        ));
    }

    #[test]
    fn moved_database_without_local_marker_fails_closed() {
        let dir = TestDir::new();
        let source = dir.path("source.sqlite");
        let copied = dir.path("copied.sqlite");
        let conn = database(&source);
        let marker = dir.path("source-marker.json");
        let _guard = RecoveryGuard::initialize(&conn, marker, "device-a").unwrap();
        insert_sequence(&conn, "device-a", 1);
        drop(conn);
        fs::copy(source, &copied).unwrap();

        let copied_db = Connection::open(copied).unwrap();
        let absent_local_marker = RecoveryGuard {
            marker_path: dir.path("other-device-marker.json"),
        };
        assert!(matches!(
            absent_local_marker.check(&copied_db, "device-a"),
            Err(RecoveryError::MarkerMissing)
        ));
    }

    #[test]
    fn marker_for_a_different_identity_rejects_a_database_copy() {
        let dir = TestDir::new();
        let db_path = dir.path("db.sqlite");
        let conn = database(&db_path);
        let marker = dir.path("marker.json");
        let guard = RecoveryGuard::initialize(&conn, &marker, "device-a").unwrap();
        assert!(matches!(
            guard.check(&conn, "device-b"),
            Err(RecoveryError::IdentityMismatch)
        ));
    }

    #[test]
    fn older_database_snapshot_is_detected_by_marker_floor() {
        let dir = TestDir::new();
        let db_path = dir.path("db.sqlite");
        let old_snapshot = dir.path("old.sqlite");
        let conn = database(&db_path);
        let marker_path = dir.path("marker.json");
        let guard = RecoveryGuard::initialize(&conn, &marker_path, "device-a").unwrap();
        assert_eq!(guard.reserve_next_sequence(&conn, "device-a").unwrap(), 1);
        insert_sequence(&conn, "device-a", 1);
        guard.check(&conn, "device-a").unwrap();
        drop(conn);
        fs::copy(&db_path, &old_snapshot).unwrap();

        let latest = Connection::open(&db_path).unwrap();
        let reopened_guard = RecoveryGuard {
            marker_path: marker_path.clone(),
        };
        assert_eq!(
            reopened_guard
                .reserve_next_sequence(&latest, "device-a")
                .unwrap(),
            2
        );
        insert_sequence(&latest, "device-a", 2);
        reopened_guard.check(&latest, "device-a").unwrap();
        drop(latest);

        fs::copy(old_snapshot, &db_path).unwrap();
        let restored = Connection::open(db_path).unwrap();
        assert!(matches!(
            reopened_guard.check(&restored, "device-a"),
            Err(RecoveryError::RollbackDetected {
                database: 1,
                marker: 2
            })
        ));
        let still_present: i64 = restored
            .query_row(
                "SELECT MAX(sequence) FROM peer_sync_changes WHERE device_id = 'device-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(still_present, 1);
    }

    #[test]
    fn failed_marker_read_preserves_database_and_pending_reservation_fails_closed() {
        let dir = TestDir::new();
        let db_path = dir.path("db.sqlite");
        let conn = database(&db_path);
        let marker_path = dir.path("marker.json");
        let guard = RecoveryGuard::initialize(&conn, &marker_path, "device-a").unwrap();

        assert_eq!(guard.reserve_next_sequence(&conn, "device-a").unwrap(), 1);
        assert!(matches!(
            guard.check(&conn, "device-a"),
            Err(RecoveryError::PendingReservation { sequence: 1 })
        ));
        let row_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM peer_sync_changes", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(row_count, 0);

        fs::remove_file(&marker_path).unwrap();
        fs::create_dir(&marker_path).unwrap();
        assert!(guard.check(&conn, "device-a").is_err());
        let row_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM peer_sync_changes", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(row_count, 0);
    }

    #[test]
    fn initialization_refuses_a_source_with_history_without_creating_a_marker() {
        let dir = TestDir::new();
        let conn = database(&dir.path("db.sqlite"));
        let marker = dir.path("marker.json");
        insert_sequence(&conn, "device-a", 3);
        assert!(matches!(
            RecoveryGuard::initialize(&conn, &marker, "device-a"),
            Err(RecoveryError::IdentityHasHistory { sequence: 3 })
        ));
        assert!(!marker.exists());
        assert_eq!(database_sequence(&conn, "device-a").unwrap(), 3);
        RecoveryGuard::initialize(&conn, &marker, "device-b").unwrap();
    }

    #[test]
    fn unreserved_database_advance_fails_without_changing_marker() {
        let dir = TestDir::new();
        let conn = database(&dir.path("db.sqlite"));
        let path = dir.path("marker.json");
        let guard = RecoveryGuard::initialize(&conn, &path, "device-a").unwrap();
        let original_marker = fs::read(&path).unwrap();
        insert_sequence(&conn, "device-a", 1);
        assert!(matches!(
            guard.check(&conn, "device-a"),
            Err(RecoveryError::UnexpectedSequence {
                database: 1,
                expected: 0
            })
        ));
        assert!(matches!(
            guard.reserve_next_sequence(&conn, "device-a"),
            Err(RecoveryError::UnexpectedSequence { .. })
        ));
        assert_eq!(fs::read(path).unwrap(), original_marker);
        assert_eq!(database_sequence(&conn, "device-a").unwrap(), 1);
    }

    #[test]
    fn batch_reservation_is_confirmed_only_after_full_transaction_and_reopen() {
        let dir = TestDir::new();
        let db_path = dir.path("db.sqlite");
        let marker_path = dir.path("marker.json");
        let conn = database(&db_path);
        let guard = RecoveryGuard::initialize(&conn, &marker_path, "device-a").unwrap();
        assert_eq!(
            guard.reserve_sequences(&conn, "device-a", 3).unwrap(),
            1..=3
        );
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        for sequence in 1..=3 {
            insert_sequence(&conn, "device-a", sequence);
        }
        conn.execute_batch("COMMIT").unwrap();
        drop(conn);
        let conn = Connection::open(db_path).unwrap();
        let guard = RecoveryGuard::open(marker_path);
        guard.check(&conn, "device-a").unwrap();
        assert_eq!(guard.reserve_next_sequence(&conn, "device-a").unwrap(), 4);
        insert_sequence(&conn, "device-a", 4);
        guard.check(&conn, "device-a").unwrap();
    }

    #[test]
    fn missing_reserved_sequence_is_not_confirmed_despite_matching_maximum() {
        let dir = TestDir::new();
        let conn = database(&dir.path("db.sqlite"));
        let path = dir.path("marker.json");
        let guard = RecoveryGuard::initialize(&conn, &path, "device-a").unwrap();
        assert_eq!(
            guard.reserve_sequences(&conn, "device-a", 3).unwrap(),
            1..=3
        );
        insert_sequence(&conn, "device-a", 1);
        insert_sequence(&conn, "device-a", 3);
        let pending_marker = fs::read(&path).unwrap();
        assert!(matches!(
            guard.check(&conn, "device-a"),
            Err(RecoveryError::IncompleteReservation { first: 1, last: 3 })
        ));
        assert!(matches!(
            guard.reserve_next_sequence(&conn, "device-a"),
            Err(RecoveryError::IncompleteReservation { .. })
        ));
        assert_eq!(fs::read(path).unwrap(), pending_marker);
    }

    #[test]
    fn extra_sequence_after_pending_is_never_accepted() {
        let dir = TestDir::new();
        let conn = database(&dir.path("db.sqlite"));
        let path = dir.path("marker.json");
        let guard = RecoveryGuard::initialize(&conn, &path, "device-a").unwrap();
        guard.reserve_sequences(&conn, "device-a", 2).unwrap();
        for sequence in 1..=3 {
            insert_sequence(&conn, "device-a", sequence);
        }
        let pending_marker = fs::read(&path).unwrap();
        assert!(matches!(
            guard.check(&conn, "device-a"),
            Err(RecoveryError::UnexpectedSequence {
                database: 3,
                expected: 2
            })
        ));
        assert_eq!(fs::read(path).unwrap(), pending_marker);
    }

    #[test]
    fn invalid_counts_and_rolled_back_batch_fail_closed() {
        let dir = TestDir::new();
        let conn = database(&dir.path("db.sqlite"));
        let path = dir.path("marker.json");
        let guard = RecoveryGuard::initialize(&conn, &path, "device-a").unwrap();
        let original_marker = fs::read(&path).unwrap();
        for count in [0, MAX_RESERVATION_COUNT + 1, u64::MAX] {
            assert!(matches!(
                guard.reserve_sequences(&conn, "device-a", count),
                Err(RecoveryError::InvalidReservationCount)
            ));
        }
        assert_eq!(fs::read(&path).unwrap(), original_marker);
        guard.reserve_sequences(&conn, "device-a", 2).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        insert_sequence(&conn, "device-a", 1);
        conn.execute_batch("ROLLBACK").unwrap();
        assert!(matches!(
            RecoveryGuard::open(path).check(&conn, "device-a"),
            Err(RecoveryError::PendingReservation { sequence: 2 })
        ));
        assert_eq!(database_sequence(&conn, "device-a").unwrap(), 0);
    }

    #[test]
    fn maximum_batch_is_accepted_and_sequence_overflow_is_rejected() {
        let dir = TestDir::new();
        let conn = database(&dir.path("db.sqlite"));
        let path = dir.path("marker.json");
        let guard = RecoveryGuard::initialize(&conn, &path, "device-a").unwrap();
        assert_eq!(
            guard
                .reserve_sequences(&conn, "device-a", MAX_RESERVATION_COUNT)
                .unwrap(),
            1..=MAX_RESERVATION_COUNT
        );
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        for sequence in 1..=MAX_RESERVATION_COUNT {
            insert_sequence(&conn, "device-a", sequence);
        }
        conn.execute_batch("COMMIT").unwrap();
        guard.check(&conn, "device-a").unwrap();

        conn.execute("DELETE FROM peer_sync_changes", []).unwrap();
        insert_sequence(&conn, "device-a", i64::MAX as u64);
        let marker = Marker {
            version: MARKER_VERSION,
            device_id: "device-a".into(),
            high_water: i64::MAX as u64,
            pending: None,
        };
        fs::write(&path, encode_marker(&marker).unwrap()).unwrap();
        let before = fs::read(&path).unwrap();
        assert!(matches!(
            guard.reserve_next_sequence(&conn, "device-a"),
            Err(RecoveryError::SequenceExhausted)
        ));
        assert_eq!(fs::read(path).unwrap(), before);
    }
}
