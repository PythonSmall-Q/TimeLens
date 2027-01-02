use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrono::Local;
use ring::{rand::SecureRandom, signature::KeyPair};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use tauri::State;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

use crate::commands::storage_cmd::DbState;
use crate::db;

use super::discovery::{Discovery, DiscoveryCandidate};
use super::engine;
use super::handshake;
use super::pairing;
use super::policy::AuthorizationPolicy;
use super::recovery::RecoveryGuard;
use super::secrets::{self, UnlockedIdentity};
use super::storage::{EventKey, SignedChangeAuthorizer};
use super::usage::DeviceUsage;

const LISTEN_PORT: u16 = 45123;
const DISCOVERY_INTERVAL: Duration = Duration::from_secs(1);
const SYNC_UNAVAILABLE: &str =
    "peer pairing and synchronization are unavailable: secure authorization and device anti-rollback are not implemented";

#[derive(Clone, Debug, Serialize)]
pub struct PeerStatus {
    pub device_id: String,
    pub device_name: String,
    pub address: String,
    pub connected: bool,
    pub last_sync_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fingerprints {
    pub ca: String,
    pub leaf: String,
    pub origin: String,
}

impl From<handshake::IdentityFingerprints> for Fingerprints {
    fn from(value: handshake::IdentityFingerprints) -> Self {
        Self {
            ca: value.tls_ca_sha256,
            leaf: value.tls_leaf_sha256,
            origin: value.origin_key_sha256,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PendingStatus {
    pub id: String,
    pub device_name: String,
    pub local_fingerprints: Fingerprints,
    pub remote_fingerprints: Fingerprints,
    pub expires_at: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    pub enabled: bool,
    pub discovery_only: bool,
    pub locked: bool,
    pub account_name: Option<String>,
    pub device_name: Option<String>,
    pub device_id: Option<String>,
    pub listen_address: Option<String>,
    pub peers: Vec<PeerStatus>,
    pub invalid_peer_count: usize,
    pub invalid_address_count: usize,
    pub certificate_needs_rotation: bool,
    pub pending: Vec<PendingStatus>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PeerRuntimeDiscovery {
    pub instance: String,
    pub addresses: Vec<String>,
}

#[derive(Serialize)]
pub struct LocalActivity {
    pub sequence: String,
    pub app_name: String,
    pub started_at_ms: i64,
    pub duration_seconds: i64,
}

#[derive(Serialize)]
pub struct LocalActivityPage {
    pub items: Vec<LocalActivity>,
    pub next_cursor: Option<String>,
}

#[derive(Default)]
struct DiscoveryState {
    candidates: Vec<DiscoveryCandidate>,
    error: Option<String>,
    discovery_error: Option<String>,
    listener_error: Option<String>,
    pending: HashMap<String, PendingRequest>,
    active: HashMap<String, usize>,
}

struct PendingRequest {
    status: PendingStatus,
    decision: oneshot::Sender<bool>,
}

enum WorkerCommand {
    Connect(SocketAddr),
    SyncNow,
    Stop,
}

pub struct Runtime {
    db: DbState,
    identity: Option<Arc<UnlockedIdentity>>,
    recovery_root: PathBuf,
    recovery_guard: Option<RecoveryGuard>,
    sync_ready: bool,
    enabled: bool,
    listen_address: Option<String>,
    device_name: Option<String>,
    error: Option<String>,
    capture_error: Option<String>,
    discovery_state: Arc<Mutex<DiscoveryState>>,
    discovery_stop: Option<mpsc::UnboundedSender<WorkerCommand>>,
    discovery_thread: Option<JoinHandle<Result<(), String>>>,
}

impl Runtime {
    pub fn new(db: DbState, recovery_root: PathBuf) -> Self {
        let enabled = {
            let conn = db.lock().expect("peer sync database mutex poisoned");
            db::get_bool_setting(&conn, "peer_sync_enabled", false).unwrap_or(false)
        };
        Self {
            db,
            identity: None,
            recovery_root,
            recovery_guard: None,
            sync_ready: false,
            enabled: false,
            listen_address: None,
            device_name: None,
            error: None,
            capture_error: None,
            discovery_state: Arc::new(Mutex::new(DiscoveryState::default())),
            discovery_stop: None,
            discovery_thread: None,
        }
        .with_default_enabled(enabled)
    }

    fn with_default_enabled(mut self, enabled: bool) -> Self {
        self.enabled = false;
        if enabled {
            let _ = db::set_bool_setting(
                &self.db.lock().expect("peer sync database mutex poisoned"),
                "peer_sync_enabled",
                false,
            );
        }
        self
    }

    pub fn status(&mut self) -> Result<Status, String> {
        let (discovery_error, active_peers) = {
            let state = self
                .discovery_state
                .lock()
                .map_err(|_| "discovery state mutex was poisoned".to_string())?;
            (
                state
                    .error
                    .clone()
                    .or_else(|| state.discovery_error.clone())
                    .or_else(|| state.listener_error.clone()),
                state.active.keys().cloned().collect::<HashSet<_>>(),
            )
        };
        let conn = self
            .db
            .lock()
            .map_err(|_| "database mutex was poisoned".to_string())?;
        pairing::init(&conn).map_err(|e| e.to_string())?;
        let account_name = conn
            .query_row(
                "SELECT username FROM peer_pairing_account WHERE singleton = 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let invalid_peer_count = if account_name.is_some() {
            pairing::list_trusted_isolated(&conn)
                .map_err(|error| error.to_string())?
                .invalid_origins
                .len()
        } else {
            0
        };
        let device_id = self
            .identity
            .as_ref()
            .and_then(|identity| identity.device_id().ok())
            .or(db::get_setting(&conn, "peer_sync_device_id").map_err(|e| e.to_string())?);
        let device_name = conn
            .query_row(
                "SELECT device_name FROM peer_sync_devices WHERE device_id = ?1",
                params![device_id.as_deref().unwrap_or("")],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .or_else(|| self.device_name.clone());

        let mut statement = conn
            .prepare(
                "SELECT device_id, device_name, address, connected, last_sync_at
             FROM peer_sync_devices ORDER BY device_name, device_id",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok(PeerStatus {
                    device_id: row.get(0)?,
                    device_name: row.get(1)?,
                    address: row.get(2)?,
                    connected: active_peers.contains(&row.get::<_, String>(0)?),
                    last_sync_at: row.get(4)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut peers = Vec::new();
        for row in rows {
            let peer = row.map_err(|e| e.to_string())?;
            if Some(peer.device_id.as_str()) != device_id.as_deref() {
                peers.push(peer);
            }
        }
        let invalid_address_count = peers
            .iter()
            .filter(|peer| !peer.address.is_empty() && usable_peer_address(&peer.address).is_none())
            .count();

        Ok(Status {
            enabled: self.enabled
                && self
                    .discovery_thread
                    .as_ref()
                    .is_some_and(|thread| !thread.is_finished()),
            discovery_only: !self.sync_ready,
            locked: self.identity.is_none(),
            account_name,
            device_name,
            device_id,
            listen_address: self.listen_address.clone(),
            peers,
            invalid_peer_count,
            invalid_address_count,
            certificate_needs_rotation: self
                .identity
                .as_ref()
                .map(|identity| identity.tls().needs_rotation())
                .transpose()
                .map_err(|error| error.to_string())?
                .unwrap_or(false),
            pending: self
                .discovery_state
                .lock()
                .map_err(|_| "discovery state mutex was poisoned".to_string())?
                .pending
                .values()
                .map(|request| request.status.clone())
                .collect(),
            error: self
                .capture_error
                .clone()
                .or(discovery_error)
                .or_else(|| self.error.clone()),
        })
    }

    pub fn create_account(
        &mut self,
        username: &str,
        password: &str,
        device_name: &str,
    ) -> Result<(), String> {
        if username.trim().is_empty() || device_name.trim().is_empty() {
            return Err("invalid account or device name".to_string());
        }
        let mut conn = self
            .db
            .lock()
            .map_err(|_| "database mutex was poisoned".to_string())?;
        pairing::init(&conn).map_err(|e| e.to_string())?;
        secrets::init(&conn).map_err(|e| e.to_string())?;
        let tx = conn.savepoint().map_err(|e| e.to_string())?;
        pairing::create_account_in_transaction(&tx, username.trim(), password)
            .map_err(|e| e.to_string())?;
        let identity = secrets::create(&tx, password).map_err(|e| e.to_string())?;
        let device_id = identity.device_id().map_err(|e| e.to_string())?;
        #[cfg(unix)]
        let recovery_guard = Some(
            RecoveryGuard::initialize_new_in_transaction(
                &tx,
                self.recovery_root.join(format!("{device_id}.json")),
                &device_id,
            )
            .map_err(|error| error.to_string())?,
        );
        #[cfg(not(unix))]
        let recovery_guard = None;
        db::set_setting(&tx, "peer_sync_device_id", &device_id).map_err(|e| e.to_string())?;
        let now = Local::now().to_rfc3339();
        tx.execute(
            "INSERT INTO peer_sync_devices (device_id, device_name, address, connected, last_sync_at, updated_at)
             VALUES (?1, ?2, '', 0, NULL, ?3)
             ON CONFLICT(device_id) DO UPDATE SET device_name=excluded.device_name, updated_at=excluded.updated_at",
            params![device_id, device_name.trim(), now],
        ).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        self.device_name = Some(device_name.trim().to_string());
        self.identity = Some(Arc::new(identity));
        self.recovery_guard = recovery_guard;
        Ok(())
    }

    pub fn unlock(&mut self, password: &str) -> Result<(), String> {
        let mut conn = self
            .db
            .lock()
            .map_err(|_| "database mutex was poisoned".to_string())?;
        pairing::init(&conn).map_err(|e| e.to_string())?;
        let username = account_username(&conn)?;
        pairing::authenticate(&mut conn, &username, password).map_err(|e| e.to_string())?;
        let identity = secrets::unlock(&conn, password).map_err(|e| e.to_string())?;
        let device_id = identity.device_id().map_err(|e| e.to_string())?;
        #[cfg(unix)]
        let recovery_guard = {
            let guard = RecoveryGuard::open(self.recovery_root.join(format!("{device_id}.json")));
            guard.check(&conn, &device_id).map_err(|e| e.to_string())?;
            Some(guard)
        };
        #[cfg(not(unix))]
        let recovery_guard = None;
        db::set_setting(&conn, "peer_sync_device_id", &device_id).map_err(|e| e.to_string())?;
        self.identity = Some(Arc::new(identity));
        self.recovery_guard = recovery_guard;
        Ok(())
    }

    pub fn rotate_certificate(&mut self, password: &str) -> Result<(), String> {
        if self.enabled || self.discovery_thread.is_some() {
            return Err("disable peer synchronization before rotating the certificate".into());
        }
        let device_id = self
            .identity
            .as_ref()
            .ok_or("device identity is locked")?
            .device_id()
            .map_err(|error| error.to_string())?;
        let mut conn = self.db.lock().map_err(|_| "database mutex poisoned")?;
        let username = account_username(&conn)?;
        pairing::authenticate(&mut conn, &username, password).map_err(|error| error.to_string())?;
        if let Some(guard) = &self.recovery_guard {
            guard
                .check(&conn, &device_id)
                .map_err(|error| error.to_string())?;
        }
        let tx = conn
            .unchecked_transaction()
            .map_err(|error| error.to_string())?;
        let identity =
            secrets::rotate_tls(&tx, password, &device_id).map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;
        self.identity = Some(Arc::new(identity));
        Ok(())
    }

    pub fn enable(&mut self) -> Result<(), String> {
        if self.identity.is_none() {
            return Err("device identity is locked".to_string());
        }
        if self.enabled {
            if self
                .discovery_thread
                .as_ref()
                .is_some_and(|thread| !thread.is_finished())
            {
                return Ok(());
            }
            self.stop_discovery()?;
            self.enabled = false;
        }
        let mut listeners = Vec::new();
        let mut listener_errors = Vec::new();
        for ipv6 in [false, true] {
            match bind_peer_listener(ipv6, LISTEN_PORT) {
                Ok(listener) => listeners.push(listener),
                Err(error) => {
                    listener_errors.push(format!("{}: {error}", if ipv6 { "IPv6" } else { "IPv4" }))
                }
            }
        }
        if listeners.is_empty() {
            return Err(format!(
                "peer discovery port {LISTEN_PORT} is unavailable: {}",
                listener_errors.join("; ")
            ));
        }
        let listen_address = listeners
            .iter()
            .map(|listener| listener.local_addr().map(|address| address.to_string()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?
            .join(", ");
        let (discovery, discovery_error) = match Discovery::start(LISTEN_PORT) {
            Ok(discovery) => (Some(discovery), None),
            Err(error) => (None, Some(error)),
        };
        let state = self.discovery_state.clone();
        {
            let mut state = state
                .lock()
                .map_err(|_| "discovery state mutex was poisoned".to_string())?;
            state.candidates.clear();
            state.error = None;
            state.discovery_error = discovery_error;
            state.listener_error = (!listener_errors.is_empty()).then(|| {
                format!(
                    "some peer listeners are unavailable: {}",
                    listener_errors.join("; ")
                )
            });
        }
        let identity = self.identity.as_ref().unwrap().clone();
        let db = self.db.clone();
        let device_id = identity.device_id().map_err(|e| e.to_string())?;
        let device_name = self
            .db
            .lock()
            .map_err(|_| "database mutex was poisoned".to_string())?
            .query_row(
                "SELECT device_name FROM peer_sync_devices WHERE device_id=?1",
                [&device_id],
                |row| row.get::<_, String>(0),
            )
            .map_err(|e| e.to_string())?;
        let (stop, receiver) = mpsc::unbounded_channel();
        let session_guard = if self.sync_ready {
            Some(
                self.recovery_guard
                    .clone()
                    .ok_or("peer sync recovery protection is unavailable")?,
            )
        } else {
            None
        };
        let worker = thread::Builder::new()
            .name("peer-discovery".into())
            .spawn(move || {
                discovery_worker(
                    listeners,
                    discovery,
                    state,
                    receiver,
                    db,
                    identity,
                    device_name,
                    session_guard,
                )
            })
            .map_err(|e| format!("could not start discovery worker: {e}"))?;
        self.discovery_stop = Some(stop);
        self.discovery_thread = Some(worker);
        let setting = self
            .db
            .lock()
            .map_err(|_| "database mutex was poisoned".to_string())
            .and_then(|conn| {
                db::set_bool_setting(&conn, "peer_sync_enabled", true).map_err(|e| e.to_string())
            });
        if let Err(error) = setting {
            let _ = self.stop_discovery();
            return Err(error);
        }
        self.enabled = true;
        self.listen_address = Some(listen_address);
        self.error = (!self.sync_ready).then(|| SYNC_UNAVAILABLE.to_string());
        Ok(())
    }

    pub fn disable(&mut self) -> Result<(), String> {
        self.enabled = false;
        self.listen_address = None;
        self.error = None;
        let stopped = self.stop_discovery();
        let conn = self
            .db
            .lock()
            .map_err(|_| "database mutex was poisoned".to_string())?;
        db::set_bool_setting(&conn, "peer_sync_enabled", false).map_err(|e| e.to_string())?;
        stopped
    }

    pub fn discover(&mut self) -> Result<Vec<PeerRuntimeDiscovery>, String> {
        if !self.enabled || self.identity.is_none() {
            return Err("peer sync is disabled or locked".to_string());
        }
        let state = self
            .discovery_state
            .lock()
            .map_err(|_| "discovery state mutex was poisoned".to_string())?;
        if let Some(error) = &state.discovery_error {
            return Err(error.clone());
        }
        if !self
            .discovery_thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
        {
            return Err("peer discovery is not running".to_string());
        }
        Ok(state
            .candidates
            .iter()
            .map(|candidate| PeerRuntimeDiscovery {
                instance: candidate.instance.clone(),
                addresses: candidate.addresses.clone(),
            })
            .collect())
    }

    pub fn connect(&mut self, address: &str) -> Result<(), String> {
        if !self.enabled || self.identity.is_none() {
            return Err("peer sync is disabled or locked".to_string());
        }
        let address: SocketAddr = address
            .parse()
            .map_err(|_| "invalid peer address".to_string())?;
        if address.port() == 0 || address.ip().is_unspecified() || address.ip().is_multicast() {
            return Err("invalid peer address".to_string());
        }
        self.discovery_state
            .lock()
            .map_err(|_| "discovery state mutex was poisoned".to_string())?
            .error = None;
        self.discovery_stop
            .as_ref()
            .ok_or("peer discovery is not running")?
            .send(WorkerCommand::Connect(address))
            .map_err(|_| "peer discovery is not running".to_string())
    }

    pub fn approve(
        &mut self,
        request_id: &str,
        local: &Fingerprints,
        remote: &Fingerprints,
    ) -> Result<(), String> {
        let mut state = self
            .discovery_state
            .lock()
            .map_err(|_| "discovery state mutex was poisoned".to_string())?;
        let pending = state
            .pending
            .get(request_id)
            .ok_or("no active pairing request")?;
        if &pending.status.local_fingerprints != local
            || &pending.status.remote_fingerprints != remote
        {
            return Err("pairing fingerprints do not match".into());
        }
        let pending = state.pending.remove(request_id).unwrap();
        pending
            .decision
            .send(true)
            .map_err(|_| "pairing request expired".into())
    }

    pub fn reject(&mut self, request_id: &str) -> Result<(), String> {
        let pending = self
            .discovery_state
            .lock()
            .map_err(|_| "discovery state mutex was poisoned".to_string())?
            .pending
            .remove(request_id)
            .ok_or("no active pairing request")?;
        pending
            .decision
            .send(false)
            .map_err(|_| "pairing request expired".into())
    }

    pub fn revoke(&mut self, device_id: &str) -> Result<(), String> {
        if self.identity.is_none() {
            return Err("peer sync is locked".to_string());
        }
        let was_enabled = self.enabled;
        if was_enabled {
            self.enabled = false;
            self.listen_address = None;
            let stopped = self.stop_discovery();
            let conn = self.db.lock().map_err(|_| "database mutex poisoned")?;
            db::set_bool_setting(&conn, "peer_sync_enabled", false)
                .map_err(|error| error.to_string())?;
            drop(conn);
            stopped?;
        }
        let mut conn = self
            .db
            .lock()
            .map_err(|_| "database mutex was poisoned".to_string())?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        pairing::revoke_unlocked_in_transaction(&tx, device_id).map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE peer_sync_devices SET connected=0, address='' WHERE device_id=?1",
            params![device_id],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;
        drop(conn);
        if was_enabled {
            self.enable()?;
        }
        Ok(())
    }

    pub fn usage(&self, date: &str) -> Result<Vec<DeviceUsage>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "database mutex was poisoned".to_string())?;
        let id = self
            .identity
            .as_ref()
            .map(|identity| identity.device_id().map_err(|e| e.to_string()))
            .transpose()?
            .or(db::get_setting(&conn, "peer_sync_device_id").map_err(|e| e.to_string())?)
            .unwrap_or_else(|| "local".to_string());
        let name: Option<String> = conn
            .query_row(
                "SELECT device_name FROM peer_sync_devices WHERE device_id = ?1",
                [&id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        super::usage::for_date_with_local(
            &conn,
            date,
            &chrono::Local,
            &id,
            name.as_deref().unwrap_or(""),
        )
    }

    /// Commits local usage and, when sync is active, its guarded signed events.
    pub fn capture_enabled(&self) -> bool {
        self.sync_ready && self.enabled && self.identity.is_some() && self.recovery_guard.is_some()
    }

    pub fn record_local_segment(
        &mut self,
        segment: &super::capture::UsageSegment<'_>,
        signed: bool,
    ) -> Result<(), super::capture::GuardedCaptureError> {
        use super::capture::GuardedCaptureError;

        let conn = self
            .db
            .lock()
            .map_err(|_| GuardedCaptureError::NotCommitted("database mutex poisoned".into()))?;
        let result = if signed {
            match (&self.identity, &self.recovery_guard) {
                (Some(identity), Some(guard)) => {
                    super::capture::record_guarded(&conn, segment, identity.signing_key(), guard)
                }
                _ => Err(GuardedCaptureError::NotCommitted(
                    "device identity or recovery protection is unavailable".into(),
                )),
            }
        } else {
            super::capture::record(&conn, segment, None).map_err(GuardedCaptureError::NotCommitted)
        };
        if let Err(error) = &result {
            self.capture_error = Some(format!("local usage recording failed: {error}"));
        } else {
            self.capture_error = None;
        }
        result
    }

    pub fn sync_now(&mut self) -> Result<(), String> {
        if !self.enabled || self.identity.is_none() {
            return Err("peer sync is disabled or locked".to_string());
        }
        if !self.sync_ready {
            return Err(SYNC_UNAVAILABLE.to_string());
        }
        self.discovery_stop
            .as_ref()
            .ok_or("peer discovery is not running")?
            .send(WorkerCommand::SyncNow)
            .map_err(|_| "peer discovery is not running".to_string())
    }

    pub fn delete_local_activity(&mut self, sequence: &str) -> Result<(), String> {
        let sequence: u64 = sequence.parse().map_err(|_| "invalid event sequence")?;
        let identity = self.identity.as_ref().ok_or("device identity is locked")?;
        let guard = self
            .recovery_guard
            .as_ref()
            .ok_or("peer sync recovery protection is unavailable")?;
        let target = EventKey {
            device_id: identity.device_id().map_err(|error| error.to_string())?,
            sequence,
        };
        let conn = self.db.lock().map_err(|_| "database mutex poisoned")?;
        super::capture::delete_local_activity_guarded(&conn, identity.signing_key(), guard, &target)
            .map_err(|error| error.to_string())
    }

    pub fn backfill(
        &mut self,
        date: &str,
        offset_minutes: i32,
        confirmed: bool,
    ) -> Result<super::capture::BackfillReport, String> {
        if !confirmed {
            return Err("historical data sharing must be explicitly confirmed".into());
        }
        if !self.capture_enabled() {
            return Err("peer synchronization must be enabled and unlocked for backfill".into());
        }
        let identity = self.identity.as_ref().ok_or("device identity is locked")?;
        let guard = self
            .recovery_guard
            .as_ref()
            .ok_or("peer sync recovery protection is unavailable")?;
        let offset_seconds = offset_minutes
            .checked_mul(60)
            .ok_or("invalid historical UTC offset")?;
        let conn = self.db.lock().map_err(|_| "database mutex poisoned")?;
        super::capture::backfill_guarded(&conn, date, offset_seconds, identity.signing_key(), guard)
            .map_err(|error| error.to_string())
    }

    pub fn local_activities(
        &self,
        date: &str,
        cursor: Option<&str>,
    ) -> Result<LocalActivityPage, String> {
        chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| "invalid usage date")?;
        let before = cursor
            .map(|value| value.parse::<i64>().map_err(|_| "invalid activity cursor"))
            .transpose()?;
        if before.is_some_and(|value| value <= 0) {
            return Err("invalid activity cursor".into());
        }
        let conn = self.db.lock().map_err(|_| "database mutex poisoned")?;
        let local_id =
            db::get_setting(&conn, "peer_sync_device_id").map_err(|error| error.to_string())?;
        let Some(local_id) = local_id else {
            return Ok(LocalActivityPage {
                items: Vec::new(),
                next_cursor: None,
            });
        };
        let mut statement = conn
            .prepare(
                "SELECT m.sequence,
                        COALESCE((SELECT app_name FROM app_usage WHERE id = m.usage_row_id),
                                 (SELECT app_name FROM app_usage_archive WHERE id = m.usage_row_id),
                                 a.app_id),
                        a.started_at_ms, a.duration_seconds
                     FROM peer_sync_local_activity_rows m
                     JOIN peer_sync_activity_dates d ON d.device_id = m.device_id AND d.sequence = m.sequence
                     JOIN peer_sync_activities a ON a.device_id = m.device_id AND a.sequence = m.sequence
                     WHERE m.device_id = ?1 AND d.local_date = ?2 AND (?3 IS NULL OR m.sequence < ?3)
                       AND NOT EXISTS (
                         SELECT 1 FROM peer_sync_tombstones t
                         WHERE t.target_device_id = m.device_id AND t.target_sequence = m.sequence
                       )
                     ORDER BY m.sequence DESC LIMIT 101",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![local_id, date, before], |row| {
                Ok(LocalActivity {
                    sequence: row.get::<_, i64>(0)?.to_string(),
                    app_name: row.get(1)?,
                    started_at_ms: row.get(2)?,
                    duration_seconds: row.get(3)?,
                })
            })
            .map_err(|error| error.to_string())?;
        let mut items = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        let next_cursor = if items.len() > 100 {
            items.pop();
            items.last().map(|item| item.sequence.clone())
        } else {
            None
        };
        Ok(LocalActivityPage { items, next_cursor })
    }

    fn stop_discovery(&mut self) -> Result<(), String> {
        if let Some(stop) = self.discovery_stop.take() {
            let _ = stop.send(WorkerCommand::Stop);
        }
        if let Some(worker) = self.discovery_thread.take() {
            worker
                .join()
                .map_err(|_| "discovery worker panicked".to_string())??;
        }
        let mut state = self
            .discovery_state
            .lock()
            .map_err(|_| "discovery state mutex was poisoned".to_string())?;
        state.candidates.clear();
        state.error = None;
        state.discovery_error = None;
        state.listener_error = None;
        state.active.clear();
        Ok(())
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if let Err(error) = self.stop_discovery() {
            log::warn!("Failed to stop peer discovery: {error}");
        }
    }
}

fn bind_peer_listener(ipv6: bool, port: u16) -> std::io::Result<TcpListener> {
    let domain = if ipv6 {
        socket2::Domain::IPV6
    } else {
        socket2::Domain::IPV4
    };
    let socket = socket2::Socket::new(domain, socket2::Type::STREAM, Some(socket2::Protocol::TCP))?;
    if ipv6 {
        socket.set_only_v6(true)?;
    }
    let ip = if ipv6 {
        IpAddr::V6(Ipv6Addr::UNSPECIFIED)
    } else {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    };
    socket.bind(&SocketAddr::new(ip, port).into())?;
    socket.listen(128)?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

async fn accept_peer(
    listeners: &[tokio::net::TcpListener],
) -> std::io::Result<(tokio::net::TcpStream, SocketAddr)> {
    match listeners {
        [listener] => listener.accept().await,
        [ipv4, ipv6] => tokio::select! {
            result = ipv4.accept() => result,
            result = ipv6.accept() => result,
        },
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid peer listeners",
        )),
    }
}

fn discovery_worker(
    listeners: Vec<TcpListener>,
    mut discovery: Option<Discovery>,
    state: Arc<Mutex<DiscoveryState>>,
    mut commands: mpsc::UnboundedReceiver<WorkerCommand>,
    db: DbState,
    identity: Arc<UnlockedIdentity>,
    device_name: String,
    session_guard: Option<RecoveryGuard>,
) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let result = runtime.block_on(async {
        let listeners = listeners
            .into_iter()
            .map(tokio::net::TcpListener::from_std)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        let port = listeners
            .first()
            .ok_or("no peer listener")?
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let mut tasks = tokio::task::JoinSet::new();
        let mut retry: HashMap<SocketAddr, (Instant, Duration)> = HashMap::new();
        let mut connecting = HashSet::new();
        let mut ticker = tokio::time::interval(DISCOVERY_INTERVAL);
        let mut discovery_delay = Duration::from_secs(5);
        let mut discovery_retry_at = Instant::now() + discovery_delay;
        let mut discovery_started = discovery.as_ref().map(|_| Instant::now());
        let result = loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(WorkerCommand::Connect(address)) if tasks.len() < 16 && connecting.insert(address) => {
                        spawn_outgoing(&mut tasks, address, true, port, db.clone(), identity.clone(), state.clone(), device_name.clone(), session_guard.clone());
                    }
                    Some(WorkerCommand::Connect(address)) => {
                        if let Ok(mut state) = state.lock() {
                            state.error = Some(if connecting.contains(&address) {
                                "connection to this peer is already in progress".into()
                            } else {
                                "too many active peer connections".into()
                            });
                        }
                    }
                    Some(WorkerCommand::SyncNow) => retry.clear(),
                    _ => break Ok(()),
                },
                accepted = accept_peer(&listeners), if tasks.len() < 16 => match accepted {
                    Ok((stream, address)) => {
                        let db = db.clone();
                        let identity = identity.clone();
                        let state = state.clone();
                        let device_name = device_name.clone();
                        let guard = session_guard.clone();
                        tasks.spawn(async move {
                            run_peer(stream, address, false, false, port, db, identity, state, device_name, guard).await;
                            None
                        });
                    }
                    Err(error) => break Err(format!("peer listener failed: {error}")),
                },
                result = tasks.join_next(), if !tasks.is_empty() => {
                    match result {
                        Some(Ok(Some((address, success)))) => {
                            connecting.remove(&address);
                            let delay = if success {
                                Duration::from_secs(30)
                            } else {
                                retry.get(&address).map(|(_, delay)| *delay * 2)
                                    .unwrap_or(Duration::from_secs(5))
                                    .min(Duration::from_secs(300))
                            };
                            retry.insert(address, (Instant::now() + delay, delay));
                        }
                        Some(Err(error)) if !error.is_cancelled() => {
                            connecting.clear();
                            if let Ok(mut state) = state.lock() {
                                state.error = Some(format!("peer connection task failed: {error}"));
                            }
                        }
                        _ => {}
                    }
                },
                _ = ticker.tick() => {
                    if discovery.is_none() && Instant::now() >= discovery_retry_at {
                        match Discovery::start(port) {
                            Ok(daemon) => {
                                discovery = Some(daemon);
                                discovery_started = Some(Instant::now());
                                if let Ok(mut state) = state.lock() {
                                    state.discovery_error = None;
                                } else {
                                    break Err("discovery state mutex was poisoned".into());
                                }
                            }
                            Err(error) => {
                                if let Ok(mut state) = state.lock() {
                                    state.discovery_error = Some(error);
                                } else {
                                    break Err("discovery state mutex was poisoned".into());
                                }
                                discovery_retry_at = Instant::now() + discovery_delay;
                                discovery_delay = (discovery_delay * 2).min(Duration::from_secs(300));
                            }
                        }
                    }
                    let candidates = match discovery.as_mut().map(Discovery::poll).transpose() {
                        Ok(Some(candidates)) => {
                            if discovery_started.is_some_and(|started| started.elapsed() >= Duration::from_secs(60)) {
                                discovery_delay = Duration::from_secs(5);
                            }
                            candidates
                        },
                        Ok(None) => Vec::new(),
                        Err(error) => {
                            let stop_error = discovery.take().and_then(|daemon| daemon.stop().err());
                            discovery_started = None;
                            discovery_retry_at = Instant::now() + discovery_delay;
                            discovery_delay = (discovery_delay * 2).min(Duration::from_secs(300));
                            if let Ok(mut state) = state.lock() {
                                state.discovery_error = Some(match stop_error {
                                    Some(stop_error) => format!("{error}; {stop_error}"),
                                    None => error,
                                });
                            } else {
                                break Err("discovery state mutex was poisoned".into());
                            }
                            Vec::new()
                        }
                    };
                    if let Ok(mut state) = state.lock() {
                        state.candidates = candidates.clone();
                    } else {
                        break Err("discovery state mutex was poisoned".to_string());
                    }
                    let trusted_addresses = match db.lock() {
                        Ok(conn) => match trusted_addresses(&conn) {
                            Ok(addresses) => addresses,
                            Err(error) => break Err(error),
                        },
                        Err(_) => break Err("database mutex poisoned".into()),
                    };
                    if let Some(trusted_addresses) = trusted_addresses {
                        let now = Instant::now();
                        let mut addresses: HashSet<SocketAddr> = candidates.iter()
                            .flat_map(|candidate| candidate.addresses.iter())
                            .filter_map(|address| address.parse().ok()).collect();
                        addresses.extend(trusted_addresses);
                        retry.retain(|address, _| addresses.contains(address));
                        for address in addresses {
                            if tasks.len() >= 16 { break; }
                            if connecting.contains(&address) || retry.get(&address).is_some_and(|(at, _)| *at > now) { continue; }
                            connecting.insert(address);
                            spawn_outgoing(&mut tasks, address, false, port, db.clone(), identity.clone(), state.clone(), device_name.clone(), session_guard.clone());
                        }
                    }
                }
            }
        };
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        result
    });
    let result = match discovery {
        Some(discovery) => match discovery.stop() {
            Ok(()) => result,
            Err(error) => Err(error),
        },
        None => result,
    };
    if let Err(error) = &result {
        if let Ok(mut state) = state.lock() {
            state.error = Some(error.clone());
        }
    }
    result
}

fn usable_peer_address(address: &str) -> Option<SocketAddr> {
    let address: SocketAddr = address.parse().ok()?;
    (address.port() != 0 && !address.ip().is_unspecified() && !address.ip().is_multicast())
        .then_some(address)
}

fn trusted_addresses(conn: &Connection) -> Result<Option<Vec<SocketAddr>>, String> {
    let peers = pairing::list_trusted_isolated(conn)
        .map_err(|error| error.to_string())?
        .devices;
    if peers.is_empty() {
        return Ok(None);
    }
    let mut addresses = Vec::new();
    for peer in peers {
        let address: Option<String> = conn
            .query_row(
                "SELECT address FROM peer_sync_devices WHERE device_id = ?1",
                [&peer.origin_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| error.to_string())?;
        if let Some(address) = address.and_then(|value| usable_peer_address(&value)) {
            addresses.push(address);
        }
    }
    Ok(Some(addresses))
}

fn spawn_outgoing(
    tasks: &mut tokio::task::JoinSet<Option<(SocketAddr, bool)>>,
    address: SocketAddr,
    manual: bool,
    port: u16,
    db: DbState,
    identity: Arc<UnlockedIdentity>,
    state: Arc<Mutex<DiscoveryState>>,
    name: String,
    guard: Option<RecoveryGuard>,
) {
    tasks.spawn(async move {
        let success = match tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::TcpStream::connect(address),
        )
        .await
        {
            Ok(Ok(stream)) => {
                run_peer(
                    stream, address, true, manual, port, db, identity, state, name, guard,
                )
                .await
            }
            result if manual => {
                let error = match result {
                    Ok(Err(error)) => format!("could not connect to {address}: {error}"),
                    Err(_) => format!("connection to {address} timed out"),
                    Ok(Ok(_)) => unreachable!(),
                };
                if let Ok(mut state) = state.lock() {
                    state.error = Some(error);
                }
                false
            }
            _ => false,
        };
        Some((address, success))
    });
}

struct SessionCleanup {
    db: DbState,
    state: Arc<Mutex<DiscoveryState>>,
    request: Arc<Mutex<Option<String>>>,
    transient_request: Arc<Mutex<Option<String>>>,
    active_peer: Arc<Mutex<Option<String>>>,
}

impl Drop for SessionCleanup {
    fn drop(&mut self) {
        let id = self.request.lock().ok().and_then(|id| id.clone());
        if let Some(id) = id {
            if let Ok(mut state) = self.state.lock() {
                state.pending.remove(&id);
            }
            if let Ok(conn) = self.db.lock() {
                let _ = pairing::reject_pairing(&conn, &id);
            }
        }
        let id = self.active_peer.lock().ok().and_then(|id| id.clone());
        if let Some(id) = id {
            if let Ok(mut state) = self.state.lock() {
                if let Some(count) = state.active.get_mut(&id) {
                    *count -= 1;
                    if *count == 0 {
                        state.active.remove(&id);
                    }
                }
            }
        }
        let id = self.transient_request.lock().ok().and_then(|id| id.clone());
        if let Some(id) = id {
            if let Ok(mut state) = self.state.lock() {
                state.pending.remove(&id);
            }
        }
    }
}

struct PeerPinRotation {
    origin_id: String,
    origin_key: Vec<u8>,
    old_ca: Vec<u8>,
    old_leaf: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PeerHello {
    id: String,
    name: String,
    port: u16,
}

struct SessionGuard {
    guard: RecoveryGuard,
    local_id: String,
}

impl engine::DatabaseGuard for SessionGuard {
    fn check(&self, conn: &Connection) -> Result<(), String> {
        self.guard
            .check(conn, &self.local_id)
            .map_err(|error| error.to_string())
    }
}

struct ReceivedOrigins {
    policy: AuthorizationPolicy,
    local_id: String,
}

impl SignedChangeAuthorizer for ReceivedOrigins {
    fn is_origin_approved(&self, origin: &str, key: &[u8]) -> Result<bool, String> {
        if origin == self.local_id {
            return Ok(false);
        }
        self.policy.is_origin_approved(origin, key)
    }

    fn may_delete(&self, origin: &str, key: &[u8], target: &EventKey) -> Result<bool, String> {
        if origin == self.local_id {
            return Ok(false);
        }
        self.policy.may_delete(origin, key, target)
    }
}

async fn synchronize_session(
    connection: &mut handshake::AuthenticatedConnection<tokio::net::TcpStream>,
    db: DbState,
    identity: &UnlockedIdentity,
    guard: RecoveryGuard,
    outgoing: bool,
) -> Result<(), String> {
    let local_id = identity.device_id().map_err(|error| error.to_string())?;
    let policy = AuthorizationPolicy::new();
    policy.approve_origin(&local_id, identity.signing_key().public_key().as_ref())?;
    let mut accepted_origins = Vec::new();
    {
        let conn = db.lock().map_err(|_| "database mutex poisoned")?;
        guard
            .check(&conn, &local_id)
            .map_err(|error| error.to_string())?;
        for peer in pairing::list_trusted_isolated(&conn)
            .map_err(|error| error.to_string())?
            .devices
        {
            policy.approve_peer(
                &peer.origin_id,
                &peer.origin_public_key,
                peer.tls.ca_der(),
                peer.tls.certificate_der(),
            )?;
            policy.approve_origin(&peer.origin_id, &peer.origin_public_key)?;
            if peer.origin_id != local_id {
                accepted_origins.push(peer.origin_id);
            }
        }
    }
    let remote_id = connection
        .remote
        .origin_id()
        .map_err(|error| error.to_string())?;
    let tls = connection.remote.tls_peer();
    let peer = Arc::new(policy.bind_peer(
        &remote_id,
        connection.remote.origin_public_key(),
        tls.ca_der(),
        tls.certificate_der(),
    )?);
    let received = Arc::new(ReceivedOrigins {
        policy: policy.clone(),
        local_id: local_id.clone(),
    });
    let exported = Arc::new(policy);
    let guard = Arc::new(SessionGuard { guard, local_id });
    for _ in 0..8 {
        let result = if outgoing {
            engine::initiate_with_authorization(
                &mut connection.stream,
                db.clone(),
                received.clone(),
                exported.clone(),
                peer.clone(),
                guard.clone(),
                Some(accepted_origins.clone()),
                engine::RoundOptions::default(),
            )
            .await
        } else {
            engine::respond_with_authorization(
                &mut connection.stream,
                db.clone(),
                received.clone(),
                exported.clone(),
                peer.clone(),
                guard.clone(),
                Some(accepted_origins.clone()),
                engine::RoundOptions::default(),
            )
            .await
        }
        .map_err(|error| error.to_string())?;
        if !result.another_round_may_be_needed {
            break;
        }
    }
    let conn = db.lock().map_err(|_| "database mutex poisoned")?;
    conn.execute(
        "UPDATE peer_sync_devices SET last_sync_at = ?1 WHERE device_id = ?2",
        params![Local::now().to_rfc3339(), remote_id],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

async fn run_peer(
    mut stream: tokio::net::TcpStream,
    address: SocketAddr,
    outgoing: bool,
    manual: bool,
    port: u16,
    db: DbState,
    identity: Arc<UnlockedIdentity>,
    state: Arc<Mutex<DiscoveryState>>,
    name: String,
    guard: Option<RecoveryGuard>,
) -> bool {
    let request = Arc::new(Mutex::new(None));
    let transient_request = Arc::new(Mutex::new(None));
    let active_peer = Arc::new(Mutex::new(None));
    let rotation = Arc::new(Mutex::new(None::<PeerPinRotation>));
    let confirmation_error = Arc::new(Mutex::new(None::<String>));
    let _cleanup = SessionCleanup {
        db: db.clone(),
        state: state.clone(),
        request: request.clone(),
        transient_request: transient_request.clone(),
        active_peer: active_peer.clone(),
    };
    let future = async {
        let manual = if outgoing {
            stream
                .write_u8(if manual { 1 } else { 0 })
                .await
                .map_err(|e| e.to_string())?;
            manual
        } else {
            match stream.read_u8().await.map_err(|e| e.to_string())? {
                0 => false,
                1 => true,
                _ => return Err("invalid connection type".to_string()),
            }
        };
        let confirm = |confirmation: handshake::ConfirmationRequest| {
            let db = db.clone();
            let state = state.clone();
            let request = request.clone();
            let transient_request = transient_request.clone();
            let rotation = rotation.clone();
            let confirmation_error = confirmation_error.clone();
            async move {
                let prepared = (|| -> Result<Option<(oneshot::Receiver<bool>, bool)>, String> {
                    let mut conn = db.lock().map_err(|_| "database mutex poisoned")?;
                    let peers = pairing::list_trusted_isolated(&conn).map_err(|e| e.to_string())?;
                    let remote = &confirmation.remote_identity;
                    let id = remote.origin_id().map_err(|e| e.to_string())?;
                    if peers.invalid_origins.iter().any(|origin| origin == &id) {
                        return Err(
                            "this peer's trust record is invalid and requires recovery".into()
                        );
                    }
                    let tls = remote.tls_peer();
                    let expires_at = (Local::now()
                        + chrono::Duration::from_std(
                            confirmation
                                .deadline
                                .saturating_duration_since(Instant::now()),
                        )
                        .map_err(|_| "invalid pairing deadline")?)
                    .to_rfc3339();
                    let mut known = None;
                    for peer in peers.devices {
                        if peer.origin_id == id {
                            known = Some(peer);
                        } else if peer.tls.certificate_der() == tls.certificate_der()
                            || peer.origin_public_key.as_slice() == remote.origin_public_key()
                        {
                            return Err("trusted peer identity mismatch".into());
                        }
                    }
                    if let Some(peer) = known {
                        if peer.origin_public_key.as_slice() != remote.origin_public_key() {
                            return Err("trusted peer identity mismatch".into());
                        }
                        let changed = peer.tls.ca_der() != tls.ca_der()
                            || peer.tls.certificate_der() != tls.certificate_der();
                        if changed && !manual {
                            state.lock().map_err(|_| "discovery state mutex poisoned")?.error =
                                Some("peer certificate changed; manual fingerprint confirmation is required".into());
                            return Err("peer certificate changed".into());
                        }
                        if !manual {
                            return Ok(None);
                        }
                        if changed {
                            *rotation
                                .lock()
                                .map_err(|_| "peer rotation mutex poisoned")? =
                                Some(PeerPinRotation {
                                    origin_id: id,
                                    origin_key: peer.origin_public_key,
                                    old_ca: peer.tls.ca_der().to_vec(),
                                    old_leaf: peer.tls.certificate_der().to_vec(),
                                });
                        }
                        let mut random = [0u8; 16];
                        ring::rand::SystemRandom::new()
                            .fill(&mut random)
                            .map_err(|_| "could not generate confirmation request")?;
                        let id = format!("manual-{}", hex::encode(random));
                        let (decision, receiver) = oneshot::channel();
                        let status = PendingStatus {
                            id: id.clone(),
                            device_name: address.to_string(),
                            local_fingerprints: confirmation.local.into(),
                            remote_fingerprints: confirmation.remote.into(),
                            expires_at: expires_at.clone(),
                        };
                        *transient_request
                            .lock()
                            .map_err(|_| "request mutex poisoned")? = Some(id.clone());
                        state
                            .lock()
                            .map_err(|_| "discovery state mutex poisoned")?
                            .pending
                            .insert(id, PendingRequest { status, decision });
                        return Ok(Some((receiver, false)));
                    }
                    if !manual {
                        return Err("untrusted automatic connection".into());
                    }
                    let offer =
                        pairing::request_pairing(&mut conn, &tls, remote.origin_public_key())
                            .map_err(|e| e.to_string())?;
                    *request.lock().map_err(|_| "request mutex poisoned")? =
                        Some(offer.request_id.clone());
                    let (decision, receiver) = oneshot::channel();
                    let status = PendingStatus {
                        id: offer.request_id.clone(),
                        device_name: address.to_string(),
                        local_fingerprints: confirmation.local.into(),
                        remote_fingerprints: confirmation.remote.into(),
                        expires_at,
                    };
                    state
                        .lock()
                        .map_err(|_| "discovery state mutex poisoned")?
                        .pending
                        .insert(offer.request_id, PendingRequest { status, decision });
                    Ok(Some((receiver, true)))
                })();
                match prepared {
                    Ok(None) => true,
                    Ok(Some((receiver, persistent))) => {
                        match receiver.await {
                            Ok(true) => {}
                            Ok(false) => {
                                if let Ok(mut error) = confirmation_error.lock() {
                                    *error = Some("pairing was rejected".into());
                                }
                                return false;
                            }
                            Err(_) => {
                                if let Ok(mut error) = confirmation_error.lock() {
                                    *error = Some("pairing confirmation expired".into());
                                }
                                return false;
                            }
                        }
                        if !persistent {
                            return true;
                        }
                        let confirmed = (|| -> Result<(), String> {
                            let id = request
                                .lock()
                                .map_err(|_| "request mutex poisoned")?
                                .clone()
                                .ok_or("pairing request is missing")?;
                            let mut conn = db.lock().map_err(|_| "database mutex poisoned")?;
                            let offer = pairing::list_pending(&conn)
                                .map_err(|error| error.to_string())?
                                .into_iter()
                                .find(|offer| offer.request_id == id)
                                .ok_or("pairing confirmation expired")?;
                            pairing::confirm_local(&mut conn, &id, &offer.fingerprints())
                                .map_err(|error| error.to_string())
                        })();
                        match confirmed {
                            Ok(()) => true,
                            Err(reason) => {
                                if let Ok(mut error) = confirmation_error.lock() {
                                    *error = Some(reason);
                                }
                                false
                            }
                        }
                    }
                    Err(reason) => {
                        if let Ok(mut error) = confirmation_error.lock() {
                            *error = Some(reason);
                        }
                        false
                    }
                }
            }
        };
        let mut connection = if outgoing {
            handshake::initiate(
                stream,
                identity.tls(),
                identity.signing_key(),
                Duration::from_secs(90),
                confirm,
            )
            .await
        } else {
            handshake::respond(
                stream,
                identity.tls(),
                identity.signing_key(),
                Duration::from_secs(90),
                confirm,
            )
            .await
        }
        .map_err(|error| {
            confirmation_error
                .lock()
                .ok()
                .and_then(|mut reason| reason.take())
                .unwrap_or_else(|| error.to_string())
        })?;
        if let Some(previous) = rotation
            .lock()
            .map_err(|_| "peer rotation mutex poisoned")?
            .take()
        {
            let tls = connection.remote.tls_peer();
            let conn = db.lock().map_err(|_| "database mutex poisoned")?;
            let updated = conn.execute(
                "UPDATE peer_pairing_trusted SET tls_ca = ?1, tls_leaf = ?2
                 WHERE origin_id = ?3 AND origin_key = ?4 AND tls_ca = ?5 AND tls_leaf = ?6 AND revoked = 0",
                params![tls.ca_der(), tls.certificate_der(), previous.origin_id,
                    previous.origin_key, previous.old_ca, previous.old_leaf],
            ).map_err(|error| error.to_string())?;
            if updated != 1 {
                return Err("peer trust changed during certificate confirmation".into());
            }
        }
        let local = PeerHello {
            id: identity.device_id().map_err(|e| e.to_string())?,
            name,
            port,
        };
        let encoded = serde_json::to_vec(&local).map_err(|e| e.to_string())?;
        if encoded.len() > 4096 {
            return Err("invalid local device name".into());
        }
        connection
            .stream
            .write_u32(encoded.len() as u32)
            .await
            .map_err(|e| e.to_string())?;
        connection
            .stream
            .write_all(&encoded)
            .await
            .map_err(|e| e.to_string())?;
        connection.stream.flush().await.map_err(|e| e.to_string())?;
        let len = connection
            .stream
            .read_u32()
            .await
            .map_err(|e| e.to_string())? as usize;
        if len == 0 || len > 4096 {
            return Err("invalid peer metadata".into());
        }
        let mut bytes = vec![0; len];
        connection
            .stream
            .read_exact(&mut bytes)
            .await
            .map_err(|e| e.to_string())?;
        let remote: PeerHello = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if remote.id != connection.remote.origin_id().map_err(|e| e.to_string())?
            || remote.name.trim().is_empty()
            || remote.name.len() > 256
            || remote.port == 0
        {
            return Err("invalid peer metadata".into());
        }
        let request_id = request
            .lock()
            .map_err(|_| "request mutex poisoned")?
            .clone();
        pairing::exchange_optional_confirmations(
            &mut connection,
            db.clone(),
            request_id.as_deref(),
            identity.tls(),
            identity.signing_key(),
            Duration::from_secs(20),
        )
        .await
        .map_err(|e| e.to_string())?;
        let mut authenticated_address = address;
        authenticated_address.set_port(remote.port);
        {
            let conn = db.lock().map_err(|_| "database mutex poisoned")?;
            conn.execute(
                "INSERT INTO peer_sync_devices (device_id, device_name, address, connected, last_sync_at, updated_at)
                 VALUES (?1, ?2, ?3, 0, NULL, ?4)
                 ON CONFLICT(device_id) DO UPDATE SET device_name=excluded.device_name, address=excluded.address, updated_at=excluded.updated_at",
                params![remote.id, remote.name, authenticated_address.to_string(), Local::now().to_rfc3339()],
            ).map_err(|e| e.to_string())?;
        }
        {
            let mut active = active_peer
                .lock()
                .map_err(|_| "peer session mutex poisoned")?;
            let mut state = state.lock().map_err(|_| "discovery state mutex poisoned")?;
            let count = state.active.entry(remote.id.clone()).or_default();
            *count = count
                .checked_add(1)
                .ok_or("too many active peer sessions")?;
            *active = Some(remote.id.clone());
        }
        if let Some(guard) = guard {
            synchronize_session(&mut connection, db.clone(), &identity, guard, outgoing).await?;
        }
        Ok::<(), String>(())
    };
    let result = tokio::time::timeout(Duration::from_secs(120), future).await;
    let has_request = request.lock().map(|id| id.is_some()).unwrap_or(false);
    let error = match result {
        Ok(Ok(())) => None,
        Ok(Err(error)) => Some(error),
        Err(_) => Some("peer pairing timed out".into()),
    };
    if manual || has_request {
        if let Some(error) = &error {
            if let Ok(mut state) = state.lock() {
                state.error = Some(error.clone());
            }
        }
    }
    error.is_none()
}

fn account_username(conn: &Connection) -> Result<String, String> {
    conn.query_row(
        "SELECT username FROM peer_pairing_account WHERE singleton = 1",
        [],
        |row| row.get::<_, String>(0),
    )
    .map_err(|_| "peer sync account is not created".to_string())
}

#[tauri::command]
pub fn peer_sync_status(state: State<'_, Arc<Mutex<Runtime>>>) -> Result<Status, String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .status()
}

#[tauri::command]
pub fn peer_sync_usage(
    state: State<'_, Arc<Mutex<Runtime>>>,
    date: String,
) -> Result<Vec<DeviceUsage>, String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .usage(&date)
}

#[tauri::command]
pub fn peer_sync_create_account(
    state: State<'_, Arc<Mutex<Runtime>>>,
    username: String,
    password: String,
    #[allow(non_snake_case)] deviceName: String,
) -> Result<(), String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .create_account(&username, &password, &deviceName)
}

#[tauri::command]
pub fn peer_sync_unlock(
    state: State<'_, Arc<Mutex<Runtime>>>,
    password: String,
) -> Result<(), String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .unlock(&password)
}

#[tauri::command]
pub fn peer_sync_rotate_certificate(
    state: State<'_, Arc<Mutex<Runtime>>>,
    password: String,
) -> Result<(), String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .rotate_certificate(&password)
}

#[tauri::command]
pub fn peer_sync_enable(state: State<'_, Arc<Mutex<Runtime>>>) -> Result<(), String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .enable()
}

#[tauri::command]
pub fn peer_sync_disable(state: State<'_, Arc<Mutex<Runtime>>>) -> Result<(), String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .disable()
}

#[tauri::command]
pub fn peer_sync_connect(
    state: State<'_, Arc<Mutex<Runtime>>>,
    address: String,
) -> Result<(), String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .connect(&address)
}

#[tauri::command]
pub fn peer_sync_approve(
    state: State<'_, Arc<Mutex<Runtime>>>,
    #[allow(non_snake_case)] requestId: String,
    #[allow(non_snake_case)] localFingerprints: Fingerprints,
    #[allow(non_snake_case)] remoteFingerprints: Fingerprints,
) -> Result<(), String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .approve(&requestId, &localFingerprints, &remoteFingerprints)
}

#[tauri::command]
pub fn peer_sync_reject(
    state: State<'_, Arc<Mutex<Runtime>>>,
    #[allow(non_snake_case)] requestId: String,
) -> Result<(), String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .reject(&requestId)
}

#[tauri::command]
pub fn peer_sync_revoke(
    state: State<'_, Arc<Mutex<Runtime>>>,
    #[allow(non_snake_case)] deviceId: String,
) -> Result<(), String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .revoke(&deviceId)
}

#[tauri::command]
pub fn peer_sync_sync_now(state: State<'_, Arc<Mutex<Runtime>>>) -> Result<(), String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .sync_now()
}

#[tauri::command]
pub fn peer_sync_delete_local_activity(
    state: State<'_, Arc<Mutex<Runtime>>>,
    sequence: String,
) -> Result<(), String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .delete_local_activity(&sequence)
}

#[tauri::command]
pub fn peer_sync_local_activities(
    state: State<'_, Arc<Mutex<Runtime>>>,
    date: String,
    cursor: Option<String>,
) -> Result<LocalActivityPage, String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .local_activities(&date, cursor.as_deref())
}

#[tauri::command]
pub fn peer_sync_backfill(
    state: State<'_, Arc<Mutex<Runtime>>>,
    date: String,
    #[allow(non_snake_case)] offsetMinutes: i32,
    confirmed: bool,
) -> Result<super::capture::BackfillReport, String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .backfill(&date, offsetMinutes, confirmed)
}

#[tauri::command]
pub fn peer_sync_discover(
    state: State<'_, Arc<Mutex<Runtime>>>,
) -> Result<Vec<PeerRuntimeDiscovery>, String> {
    state
        .lock()
        .map_err(|_| "peer sync state mutex was poisoned".to_string())?
        .discover()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> Runtime {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE app_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE peer_sync_devices (
                 device_id TEXT PRIMARY KEY, device_name TEXT NOT NULL, address TEXT NOT NULL,
                 connected INTEGER NOT NULL, last_sync_at TEXT, updated_at TEXT NOT NULL
             );
             CREATE TABLE app_usage (
                 id INTEGER PRIMARY KEY, date TEXT, app_name TEXT, exe_path TEXT,
                 window_title TEXT, active_seconds INTEGER, first_seen_at TEXT, last_seen_at TEXT
             );
             CREATE TABLE daily_app_usage (
                 date TEXT, app_name TEXT, exe_path TEXT, total_seconds INTEGER,
                 first_seen_at TEXT, last_seen_at TEXT, UNIQUE(date, app_name, exe_path)
             );",
        )
        .unwrap();
        super::super::storage::init(&conn).unwrap();
        Runtime::new(
            Arc::new(Mutex::new(conn)),
            std::env::temp_dir().join(format!("timelens-runtime-test-{}", uuid::Uuid::new_v4())),
        )
    }

    #[test]
    fn unlocked_runtime_never_allows_unsafe_pairing_or_sync() {
        let mut runtime = runtime();
        runtime
            .create_account("alice", "long local password", "Laptop")
            .unwrap();
        let id = runtime.status().unwrap().device_id.unwrap();
        let status = runtime.status().unwrap();
        assert!(!status.enabled);
        assert!(status.listen_address.is_none());
        assert!(status.pending.is_empty());
        assert!(runtime.connect("127.0.0.1:45123").is_err());
        assert!(runtime.discover().is_err());
        assert!(runtime.sync_now().is_err());
        let fingerprints = Fingerprints {
            ca: "a".repeat(64),
            leaf: "b".repeat(64),
            origin: "c".repeat(64),
        };
        assert!(runtime
            .approve("invented", &fingerprints, &fingerprints)
            .is_err());
        assert!(runtime.reject("invented").is_err());
        assert!(pairing::list_trusted(&runtime.db.lock().unwrap())
            .unwrap()
            .is_empty());
        runtime.identity = None;
        assert_eq!(
            runtime.status().unwrap().device_id.as_deref(),
            Some(id.as_str())
        );
    }

    #[test]
    fn discovery_only_closes_connections_and_stops_when_disabled() {
        use std::io::Read;

        let mut runtime = runtime();
        runtime
            .create_account("alice", "long local password", "Laptop")
            .unwrap();
        runtime.enable().unwrap();
        let status = runtime.status().unwrap();
        assert!(status.enabled && status.discovery_only);
        assert_eq!(status.error.as_deref(), Some(SYNC_UNAVAILABLE));
        assert!(runtime.sync_now().is_err());
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", LISTEN_PORT)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut byte = [0];
        match stream.read(&mut byte) {
            Ok(0) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                ) => {}
            other => panic!("discovery listener did not close the connection: {other:?}"),
        }
        runtime.disable().unwrap();
        assert!(std::net::TcpStream::connect(("127.0.0.1", LISTEN_PORT)).is_err());
        assert!(runtime.discover().is_err());
        assert!(!runtime.status().unwrap().enabled);
    }

    #[test]
    fn failed_identity_creation_rolls_back_account() {
        let mut runtime = runtime();
        runtime
            .db
            .lock()
            .unwrap()
            .execute("DROP TABLE peer_sync_devices", [])
            .unwrap();
        assert!(runtime
            .create_account("alice", "long local password", "Laptop")
            .is_err());
        let conn = runtime.db.lock().unwrap();
        let accounts: i64 = conn
            .query_row("SELECT COUNT(*) FROM peer_pairing_account", [], |row| {
                row.get(0)
            })
            .unwrap();
        let identities: i64 = conn
            .query_row("SELECT COUNT(*) FROM peer_sync_identity", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!((accounts, identities), (0, 0));
    }
}
