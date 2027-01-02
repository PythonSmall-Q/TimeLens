//! One bounded synchronization round over a caller-supplied authenticated stream.
//!
//! The caller must mutually authenticate the stream, bind the peer authorization
//! callback to that exact peer, and abort active connections immediately upon
//! revocation. A callback is checked before each message operation and before
//! processing received data; it is not a substitute for terminating a revoked
//! connection, nor can it make revocation atomic with SQLite commits.
//!
//! A successful send is not an acknowledgement of remote persistence. Errors or
//! disconnects may leave a partially applied batch; retry with fresh cursors.
//! Discard the stream after any error or timeout, because a frame may be partial.
//! Timed-out `spawn_blocking` work cannot be forcibly stopped: at most one database
//! operation already in flight may finish after timeout. Policy callbacks must be
//! fast, nonblocking and not re-enter the database mutex.

use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::Duration;

use rusqlite::Connection;
use tokio::io::{AsyncRead, AsyncWrite};

use super::provenance::SignedChangeRecord;
use super::storage::{
    apply_signed_change, device_cursor, export_signed_changes_filtered, ApplyOutcome, DeviceCursor,
    EventKey, SignedChangeAuthorizer, StorageError,
};
use super::wire::{read_message, write_message, Message, MAX_BATCH, MAX_ORIGINS};

/// Shared database for this engine. Never locked across a network await.
pub type SharedDatabase = Arc<Mutex<Connection>>;

/// Checks current authorization of the exact authenticated transport peer.
/// Return an error if policy cannot be checked; errors are fail-closed.
pub trait PeerAuthorizer: Send + Sync + 'static {
    fn is_peer_authorized(&self) -> Result<bool, String>;
}

/// The authorizer used by database operations must also be safe to share with
/// Tokio's blocking workers, and consult current membership and revocation state.
pub trait OriginAuthorizer: SignedChangeAuthorizer + Send + Sync + 'static {}
impl<T: SignedChangeAuthorizer + Send + Sync + 'static> OriginAuthorizer for T {}

/// Called while the database mutex is held, before each sync database operation.
pub trait DatabaseGuard: Send + Sync + 'static {
    fn check(&self, conn: &Connection) -> Result<(), String>;
}

struct UnrestrictedDatabase;

impl DatabaseGuard for UnrestrictedDatabase {
    fn check(&self, _: &Connection) -> Result<(), String> {
        Ok(())
    }
}

struct AuthorizerRef<'a>(&'a dyn OriginAuthorizer);

impl SignedChangeAuthorizer for AuthorizerRef<'_> {
    fn is_origin_approved(&self, origin: &str, public_key: &[u8]) -> Result<bool, String> {
        self.0.is_origin_approved(origin, public_key)
    }

    fn may_delete(
        &self,
        origin: &str,
        public_key: &[u8],
        target: &EventKey,
    ) -> Result<bool, String> {
        self.0.may_delete(origin, public_key, target)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RoundOptions {
    /// Maximum records sent in this round (1..=wire::MAX_BATCH).
    pub batch_limit: usize,
    /// Total round deadline, including database operations (nonzero, at most 120s).
    pub timeout: Duration,
}

impl Default for RoundOptions {
    fn default() -> Self {
        Self {
            batch_limit: MAX_BATCH,
            timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RoundResult {
    /// Envelopes written to the stream; not an acknowledgement of receipt.
    pub sent: usize,
    pub applied: usize,
    pub duplicates: usize,
    /// Conservative hint: nonempty transfers or a full batch can require another round.
    pub another_round_may_be_needed: bool,
}

#[derive(Debug)]
pub enum SyncError {
    Io(io::Error),
    Storage(StorageError),
    InvalidOptions(&'static str),
    Protocol(&'static str),
    PeerUnauthorized,
    PeerAuthorization(String),
    DatabaseGuard(String),
    DatabasePoisoned,
    Worker(String),
    Timeout,
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "synchronization I/O: {error}"),
            Self::Storage(error) => write!(f, "synchronization storage: {error}"),
            Self::InvalidOptions(error) => write!(f, "invalid synchronization options: {error}"),
            Self::Protocol(error) => write!(f, "synchronization protocol: {error}"),
            Self::PeerUnauthorized => f.write_str("transport peer is not authorized"),
            Self::PeerAuthorization(error) => write!(f, "peer authorization failed: {error}"),
            Self::DatabaseGuard(error) => write!(f, "synchronization recovery guard: {error}"),
            Self::DatabasePoisoned => f.write_str("synchronization database mutex is poisoned"),
            Self::Worker(error) => write!(f, "database worker failed: {error}"),
            Self::Timeout => f.write_str("synchronization round timed out"),
        }
    }
}

impl std::error::Error for SyncError {}
impl From<io::Error> for SyncError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<StorageError> for SyncError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

fn check_peer(peer: &dyn PeerAuthorizer) -> Result<(), SyncError> {
    match peer
        .is_peer_authorized()
        .map_err(SyncError::PeerAuthorization)?
    {
        true => Ok(()),
        false => Err(SyncError::PeerUnauthorized),
    }
}

fn validate_options(options: RoundOptions) -> Result<(), SyncError> {
    if options.batch_limit == 0 || options.batch_limit > MAX_BATCH {
        return Err(SyncError::InvalidOptions("batch limit must be 1..=128"));
    }
    if options.timeout.is_zero() || options.timeout > Duration::from_secs(120) {
        return Err(SyncError::InvalidOptions("timeout must be in (0, 120s]"));
    }
    Ok(())
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

async fn db_work<T, F>(
    db: SharedDatabase,
    cancelled: Arc<AtomicBool>,
    guard: Arc<dyn DatabaseGuard>,
    work: F,
) -> Result<T, SyncError>
where
    T: Send + 'static,
    F: FnOnce(&Connection) -> Result<T, SyncError> + Send + 'static,
{
    tokio::task::spawn_blocking(move || loop {
        if cancelled.load(Ordering::SeqCst) {
            return Err(SyncError::Timeout);
        }
        match db.try_lock() {
            Ok(conn) => {
                if cancelled.load(Ordering::SeqCst) {
                    return Err(SyncError::Timeout);
                }
                guard.check(&conn).map_err(SyncError::DatabaseGuard)?;
                if cancelled.load(Ordering::SeqCst) {
                    return Err(SyncError::Timeout);
                }
                return work(&conn);
            }
            Err(TryLockError::Poisoned(_)) => return Err(SyncError::DatabasePoisoned),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(2)),
        }
    })
    .await
    .map_err(|error| SyncError::Worker(error.to_string()))?
}

async fn cursors(
    db: SharedDatabase,
    cancelled: Arc<AtomicBool>,
    guard: Arc<dyn DatabaseGuard>,
) -> Result<Vec<DeviceCursor>, SyncError> {
    db_work(db, cancelled, guard, |conn| {
        let mut stmt = conn
            .prepare(
                "SELECT device_id FROM peer_sync_signed_changes
                 GROUP BY device_id ORDER BY device_id LIMIT ?1",
            )
            .map_err(StorageError::from)?;
        let rows = stmt
            .query_map([(MAX_ORIGINS + 1) as i64], |row| row.get::<_, String>(0))
            .map_err(StorageError::from)?;
        let mut cursors = Vec::new();
        for row in rows {
            let origin = row.map_err(StorageError::from)?;
            if cursors.len() == MAX_ORIGINS {
                return Err(SyncError::Protocol(
                    "too many local origins for one request",
                ));
            }
            cursors.push(device_cursor(conn, &origin)?);
        }
        Ok(cursors)
    })
    .await
}

async fn export(
    db: SharedDatabase,
    cancelled: Arc<AtomicBool>,
    guard: Arc<dyn DatabaseGuard>,
    authorizer: Arc<dyn OriginAuthorizer>,
    requested: Vec<DeviceCursor>,
    accepted_origins: Option<Vec<String>>,
    limit: usize,
) -> Result<Vec<SignedChangeRecord>, SyncError> {
    db_work(db, cancelled, guard, move |conn| {
        Ok(export_signed_changes_filtered(
            conn,
            &requested,
            limit,
            &AuthorizerRef(&*authorizer),
            accepted_origins.as_deref(),
        )?)
    })
    .await
}

async fn apply(
    db: SharedDatabase,
    cancelled: Arc<AtomicBool>,
    guard: Arc<dyn DatabaseGuard>,
    authorizer: Arc<dyn OriginAuthorizer>,
    peer: Arc<dyn PeerAuthorizer>,
    batch: Vec<SignedChangeRecord>,
    result: &mut RoundResult,
) -> Result<(), SyncError> {
    for signed in batch {
        check_peer(&*peer)?;
        let auth = Arc::clone(&authorizer);
        let peer_check = Arc::clone(&peer);
        let outcome = db_work(
            Arc::clone(&db),
            Arc::clone(&cancelled),
            Arc::clone(&guard),
            move |conn| {
                check_peer(&*peer_check)?;
                Ok(apply_signed_change(conn, &signed, &AuthorizerRef(&*auth))?)
            },
        )
        .await?;
        match outcome {
            ApplyOutcome::Applied { .. } => result.applied += 1,
            ApplyOutcome::Duplicate { .. } => result.duplicates += 1,
        }
    }
    Ok(())
}

async fn send<S: AsyncWrite + Unpin>(
    stream: &mut S,
    peer: &dyn PeerAuthorizer,
    message: Message,
) -> Result<(), SyncError> {
    check_peer(peer)?;
    write_message(stream, message).await?;
    Ok(())
}

async fn receive<S: AsyncRead + Unpin>(
    stream: &mut S,
    peer: &dyn PeerAuthorizer,
) -> Result<Message, SyncError> {
    check_peer(peer)?;
    let message = read_message(stream).await?;
    check_peer(peer)?;
    Ok(message)
}

fn expect_request(message: Message) -> Result<(Vec<DeviceCursor>, Option<Vec<String>>), SyncError> {
    match message {
        Message::Request {
            cursors,
            accepted_origins,
        } => Ok((cursors, accepted_origins)),
        _ => Err(SyncError::Protocol("expected request")),
    }
}

fn expect_batch(message: Message) -> Result<Vec<SignedChangeRecord>, SyncError> {
    match message {
        Message::Batch { changes } => Ok(changes),
        _ => Err(SyncError::Protocol("expected batch")),
    }
}

/// Run one initiator round: request, receive/apply, then respond to reverse request.
pub async fn initiate<S>(
    stream: &mut S,
    db: SharedDatabase,
    origins: Arc<dyn OriginAuthorizer>,
    peer: Arc<dyn PeerAuthorizer>,
    options: RoundOptions,
) -> Result<RoundResult, SyncError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    initiate_with_authorization(
        stream,
        db,
        origins.clone(),
        origins,
        peer,
        Arc::new(UnrestrictedDatabase),
        None,
        options,
    )
    .await
}

/// Run a round with separate receive and export policies.
pub async fn initiate_with_authorization<S>(
    stream: &mut S,
    db: SharedDatabase,
    receive_origins: Arc<dyn OriginAuthorizer>,
    export_origins: Arc<dyn OriginAuthorizer>,
    peer: Arc<dyn PeerAuthorizer>,
    guard: Arc<dyn DatabaseGuard>,
    accepted_origins: Option<Vec<String>>,
    options: RoundOptions,
) -> Result<RoundResult, SyncError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    validate_options(options)?;
    let cancellation = CancelOnDrop(Arc::new(AtomicBool::new(false)));
    let cancelled = Arc::clone(&cancellation.0);
    tokio::time::timeout(options.timeout, async {
        check_peer(&*peer)?;
        let request = cursors(Arc::clone(&db), Arc::clone(&cancelled), Arc::clone(&guard)).await?;
        send(
            stream,
            &*peer,
            Message::Request {
                cursors: request,
                accepted_origins: accepted_origins.clone(),
            },
        )
        .await?;
        let batch = expect_batch(receive(stream, &*peer).await?)?;
        let mut result = RoundResult::default();
        apply(
            Arc::clone(&db),
            Arc::clone(&cancelled),
            Arc::clone(&guard),
            receive_origins,
            Arc::clone(&peer),
            batch,
            &mut result,
        )
        .await?;
        let (request, remote_accepted) = expect_request(receive(stream, &*peer).await?)?;
        if accepted_origins.is_some() && remote_accepted.is_none() {
            return Err(SyncError::Protocol("peer did not provide approved origins"));
        }
        let batch = export(
            db,
            cancelled,
            guard,
            export_origins,
            request,
            remote_accepted,
            options.batch_limit,
        )
        .await?;
        result.sent = batch.len();
        send(stream, &*peer, Message::Batch { changes: batch }).await?;
        result.another_round_may_be_needed =
            result.sent > 0 || result.applied > 0 || result.duplicates > 0;
        Ok(result)
    })
    .await
    .map_err(|_| SyncError::Timeout)?
}

/// Run one responder round: receive request, send batch, then request/apply reverse.
pub async fn respond<S>(
    stream: &mut S,
    db: SharedDatabase,
    origins: Arc<dyn OriginAuthorizer>,
    peer: Arc<dyn PeerAuthorizer>,
    options: RoundOptions,
) -> Result<RoundResult, SyncError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    respond_with_authorization(
        stream,
        db,
        origins.clone(),
        origins,
        peer,
        Arc::new(UnrestrictedDatabase),
        None,
        options,
    )
    .await
}

/// Run a responder round with separate receive and export policies.
pub async fn respond_with_authorization<S>(
    stream: &mut S,
    db: SharedDatabase,
    receive_origins: Arc<dyn OriginAuthorizer>,
    export_origins: Arc<dyn OriginAuthorizer>,
    peer: Arc<dyn PeerAuthorizer>,
    guard: Arc<dyn DatabaseGuard>,
    accepted_origins: Option<Vec<String>>,
    options: RoundOptions,
) -> Result<RoundResult, SyncError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    validate_options(options)?;
    let cancellation = CancelOnDrop(Arc::new(AtomicBool::new(false)));
    let cancelled = Arc::clone(&cancellation.0);
    tokio::time::timeout(options.timeout, async {
        let (request, remote_accepted) = expect_request(receive(stream, &*peer).await?)?;
        if accepted_origins.is_some() && remote_accepted.is_none() {
            return Err(SyncError::Protocol("peer did not provide approved origins"));
        }
        let batch = export(
            Arc::clone(&db),
            Arc::clone(&cancelled),
            Arc::clone(&guard),
            export_origins,
            request,
            remote_accepted,
            options.batch_limit,
        )
        .await?;
        let mut result = RoundResult {
            sent: batch.len(),
            ..RoundResult::default()
        };
        send(stream, &*peer, Message::Batch { changes: batch }).await?;
        let request = cursors(Arc::clone(&db), Arc::clone(&cancelled), Arc::clone(&guard)).await?;
        send(
            stream,
            &*peer,
            Message::Request {
                cursors: request,
                accepted_origins,
            },
        )
        .await?;
        let batch = expect_batch(receive(stream, &*peer).await?)?;
        apply(
            db,
            cancelled,
            guard,
            receive_origins,
            peer,
            batch,
            &mut result,
        )
        .await?;
        result.another_round_may_be_needed =
            result.sent > 0 || result.applied > 0 || result.duplicates > 0;
        Ok(result)
    })
    .await
    .map_err(|_| SyncError::Timeout)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer_sync::provenance;
    use crate::peer_sync::storage::{self, ActivityPayload, Change, ChangeRecord};
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{duplex, AsyncWriteExt};

    struct Policy {
        peer_allowed: AtomicBool,
        origin_allowed: AtomicBool,
    }

    impl Policy {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                peer_allowed: AtomicBool::new(true),
                origin_allowed: AtomicBool::new(true),
            })
        }
    }

    impl PeerAuthorizer for Policy {
        fn is_peer_authorized(&self) -> Result<bool, String> {
            Ok(self.peer_allowed.load(Ordering::SeqCst))
        }
    }

    impl SignedChangeAuthorizer for Policy {
        fn is_origin_approved(&self, _: &str, _: &[u8]) -> Result<bool, String> {
            Ok(self.origin_allowed.load(Ordering::SeqCst))
        }

        fn may_delete(&self, _: &str, _: &[u8], _: &EventKey) -> Result<bool, String> {
            Ok(true)
        }
    }

    fn db() -> SharedDatabase {
        let conn = Connection::open_in_memory().unwrap();
        storage::init(&conn).unwrap();
        Arc::new(Mutex::new(conn))
    }

    fn key() -> Ed25519KeyPair {
        let bytes = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(bytes.as_ref()).unwrap()
    }

    fn create(
        db: &SharedDatabase,
        key: &Ed25519KeyPair,
        name: &str,
        policy: &Policy,
    ) -> SignedChangeRecord {
        storage::create_local_signed_activity(
            &db.lock().unwrap(),
            key,
            ActivityPayload {
                app_id: name.into(),
                started_at_ms: 100,
                duration_seconds: 10,
            },
            policy,
        )
        .unwrap()
    }

    async fn round(
        a: SharedDatabase,
        b: SharedDatabase,
        policy_a: Arc<Policy>,
        policy_b: Arc<Policy>,
        options: RoundOptions,
    ) -> (
        Result<RoundResult, SyncError>,
        Result<RoundResult, SyncError>,
    ) {
        let (mut client, mut server) = duplex(1024 * 1024);
        tokio::join!(
            initiate(&mut client, a, policy_a.clone(), policy_a, options),
            respond(&mut server, b, policy_b.clone(), policy_b, options)
        )
    }

    #[tokio::test]
    async fn exchanges_both_directions_and_reports_counts() {
        let a = db();
        let b = db();
        let policy = Policy::new();
        create(&a, &key(), "a", &policy);
        create(&b, &key(), "b", &policy);
        let (left, right) = round(
            a.clone(),
            b.clone(),
            policy.clone(),
            policy.clone(),
            RoundOptions::default(),
        )
        .await;
        let (left, right) = (left.unwrap(), right.unwrap());
        assert_eq!(
            (left.sent, left.applied, right.sent, right.applied),
            (1, 1, 1, 1)
        );
        assert!(left.another_round_may_be_needed);
        assert_eq!(
            storage::activities(&a.lock().unwrap(), false)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            storage::activities(&b.lock().unwrap(), false)
                .unwrap()
                .len(),
            2
        );
        let (left, right) = round(a, b, policy.clone(), policy, RoundOptions::default()).await;
        assert!(!left.unwrap().another_round_may_be_needed);
        assert!(!right.unwrap().another_round_may_be_needed);
    }

    #[tokio::test]
    async fn works_over_authenticated_tls_streams() {
        use crate::peer_sync::transport::{accept, connect, DeviceIdentity};

        let a = db();
        let b = db();
        let policy = Policy::new();
        create(&a, &key(), "tls", &policy);
        let alice = DeviceIdentity::generate().unwrap();
        let bob = DeviceIdentity::generate().unwrap();
        let alice_peer = alice.public_identity();
        let bob_peer = bob.public_identity();
        let (client_io, server_io) = duplex(64 * 1024);
        let (client, server) = tokio::join!(
            async {
                let mut stream = connect(client_io, &alice, &bob_peer).await.unwrap();
                initiate(
                    &mut stream,
                    a,
                    policy.clone(),
                    policy.clone(),
                    RoundOptions::default(),
                )
                .await
            },
            async {
                let mut stream = accept(server_io, &bob, &alice_peer).await.unwrap();
                respond(
                    &mut stream,
                    b.clone(),
                    policy.clone(),
                    policy.clone(),
                    RoundOptions::default(),
                )
                .await
            }
        );
        assert_eq!(client.unwrap().sent, 1);
        assert_eq!(server.unwrap().applied, 1);
    }

    #[tokio::test]
    async fn preserves_origin_signature_when_forwarded_across_three_peers() {
        let a = db();
        let b = db();
        let c = db();
        let policy = Policy::new();
        let original = create(&a, &key(), "forwarded", &policy);
        let (a_result, b_result) = round(
            a,
            b.clone(),
            policy.clone(),
            policy.clone(),
            RoundOptions::default(),
        )
        .await;
        a_result.unwrap();
        b_result.unwrap();
        let (b_result, c_result) = round(
            b,
            c.clone(),
            policy.clone(),
            policy.clone(),
            RoundOptions::default(),
        )
        .await;
        b_result.unwrap();
        c_result.unwrap();
        let forwarded =
            storage::export_signed_changes(&c.lock().unwrap(), &[], 10, &*policy).unwrap();
        assert_eq!(forwarded.len(), 1);
        assert_eq!(forwarded[0].record, original.record);
        assert_eq!(forwarded[0].public_key, original.public_key);
        assert_eq!(forwarded[0].signature, original.signature);
    }

    #[tokio::test]
    async fn retry_after_disconnect_preserves_prior_apply_and_is_idempotent() {
        let a = db();
        let b = db();
        let policy = Policy::new();
        let event = create(&b, &key(), "event", &policy);
        let replay = event.clone();
        let (mut left, mut right) = duplex(8192);
        let fake = async move {
            assert!(matches!(
                read_message(&mut right).await.unwrap(),
                Message::Request { .. }
            ));
            write_message(
                &mut right,
                Message::Batch {
                    changes: vec![replay],
                },
            )
            .await
            .unwrap();
            drop(right);
        };
        let (result, ()) = tokio::join!(
            initiate(
                &mut left,
                a.clone(),
                policy.clone(),
                policy.clone(),
                RoundOptions {
                    timeout: Duration::from_secs(2),
                    ..RoundOptions::default()
                }
            ),
            fake
        );
        assert!(
            matches!(result, Err(SyncError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof)
        );
        assert_eq!(
            storage::device_cursor(&a.lock().unwrap(), &event.record.device_id)
                .unwrap()
                .contiguous_sequence,
            1
        );
        let (result_a, result_b) = round(
            a.clone(),
            b,
            policy.clone(),
            policy.clone(),
            RoundOptions::default(),
        )
        .await;
        assert_eq!(result_a.unwrap().applied, 0);
        result_b.unwrap();
        assert_eq!(
            storage::activities(&a.lock().unwrap(), false)
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn repeated_envelope_is_counted_as_duplicate() {
        let target = db();
        let source = db();
        let policy = Policy::new();
        let event = create(&source, &key(), "event", &policy);
        let (mut client, mut remote) = duplex(8192);
        let fake = async move {
            read_message(&mut remote).await.unwrap();
            write_message(
                &mut remote,
                Message::Batch {
                    changes: vec![event.clone(), event],
                },
            )
            .await
            .unwrap();
            write_message(
                &mut remote,
                Message::Request {
                    cursors: vec![],
                    accepted_origins: None,
                },
            )
            .await
            .unwrap();
            assert!(matches!(
                read_message(&mut remote).await.unwrap(),
                Message::Batch { .. }
            ));
        };
        let (result, ()) = tokio::join!(
            initiate(
                &mut client,
                target.clone(),
                policy.clone(),
                policy.clone(),
                RoundOptions::default()
            ),
            fake
        );
        let result = result.unwrap();
        assert_eq!((result.applied, result.duplicates), (1, 1));
        assert_eq!(
            storage::activities(&target.lock().unwrap(), false)
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn rejects_untrusted_peer_and_unapproved_signed_origin() {
        let policy = Policy::new();
        policy.peer_allowed.store(false, Ordering::SeqCst);
        let (mut left, _right) = duplex(64);
        assert!(matches!(
            initiate(
                &mut left,
                db(),
                policy.clone(),
                policy.clone(),
                RoundOptions::default()
            )
            .await,
            Err(SyncError::PeerUnauthorized)
        ));
        let sender_policy = Policy::new();
        let receiver_policy = Policy::new();
        receiver_policy
            .origin_allowed
            .store(false, Ordering::SeqCst);
        let source = db();
        let target = db();
        let event = create(&source, &key(), "blocked", &sender_policy);
        let (result, _) = round(
            target.clone(),
            source,
            receiver_policy,
            sender_policy,
            RoundOptions {
                timeout: Duration::from_millis(300),
                ..RoundOptions::default()
            },
        )
        .await;
        assert!(matches!(
            result,
            Err(SyncError::Storage(StorageError::UnapprovedOrigin(_)))
        ));
        assert_eq!(
            storage::device_cursor(&target.lock().unwrap(), &event.record.device_id)
                .unwrap()
                .contiguous_sequence,
            0
        );
    }

    #[tokio::test]
    async fn checks_revocation_again_after_receiving_and_rejects_bad_order() {
        let policy = Policy::new();
        let (mut left, mut right) = duplex(8192);
        let p = policy.clone();
        let fake = async move {
            assert!(matches!(
                read_message(&mut right).await.unwrap(),
                Message::Request { .. }
            ));
            p.peer_allowed.store(false, Ordering::SeqCst);
            write_message(&mut right, Message::Batch { changes: vec![] })
                .await
                .unwrap();
        };
        let (result, ()) = tokio::join!(
            initiate(
                &mut left,
                db(),
                policy.clone(),
                policy.clone(),
                RoundOptions::default()
            ),
            fake
        );
        assert!(matches!(result, Err(SyncError::PeerUnauthorized)));

        let policy = Policy::new();
        let (mut left, mut right) = duplex(8192);
        let fake = async {
            read_message(&mut right).await.unwrap();
            write_message(
                &mut right,
                Message::Request {
                    cursors: vec![],
                    accepted_origins: None,
                },
            )
            .await
            .unwrap();
        };
        let (result, ()) = tokio::join!(
            initiate(
                &mut left,
                db(),
                policy.clone(),
                policy.clone(),
                RoundOptions::default()
            ),
            fake
        );
        assert!(matches!(result, Err(SyncError::Protocol("expected batch"))));
    }

    #[tokio::test]
    async fn validates_limits_timeouts_and_truncated_frames() {
        let policy = Policy::new();
        let (mut left, _right) = duplex(128);
        assert!(matches!(
            initiate(
                &mut left,
                db(),
                policy.clone(),
                policy.clone(),
                RoundOptions {
                    batch_limit: MAX_BATCH + 1,
                    ..RoundOptions::default()
                }
            )
            .await,
            Err(SyncError::InvalidOptions(_))
        ));
        let (mut left, _right) = duplex(1024);
        assert!(matches!(
            initiate(
                &mut left,
                db(),
                policy.clone(),
                policy.clone(),
                RoundOptions {
                    timeout: Duration::from_millis(10),
                    ..RoundOptions::default()
                }
            )
            .await,
            Err(SyncError::Timeout)
        ));
        let (mut left, mut right) = duplex(128);
        let fake = async {
            read_message(&mut right).await.unwrap();
            right.write_u32(20).await.unwrap();
            right.write_all(b"short").await.unwrap();
            drop(right);
        };
        let (result, ()) = tokio::join!(
            initiate(
                &mut left,
                db(),
                policy.clone(),
                policy.clone(),
                RoundOptions::default()
            ),
            fake
        );
        assert!(
            matches!(result, Err(SyncError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof)
        );
    }

    #[tokio::test]
    async fn rejects_invalid_and_oversized_requests_and_honors_batch_pagination() {
        let policy = Policy::new();
        let (mut left, mut right) = duplex(8192);
        let fake = async {
            write_message(
                &mut right,
                Message::Request {
                    cursors: vec![
                        DeviceCursor {
                            device_id: "a".into(),
                            contiguous_sequence: 0,
                        },
                        DeviceCursor {
                            device_id: "a".into(),
                            contiguous_sequence: 0,
                        },
                    ],
                    accepted_origins: None,
                },
            )
            .await
            .unwrap();
        };
        let (result, ()) = tokio::join!(
            respond(
                &mut left,
                db(),
                policy.clone(),
                policy.clone(),
                RoundOptions::default()
            ),
            fake
        );
        assert!(matches!(
            result,
            Err(SyncError::Storage(StorageError::InvalidData(_)))
        ));

        let (mut left, mut right) = duplex(8192);
        let oversized = serde_json::json!({
            "version": 1,
            "message": { "type": "request", "cursors": (0..=MAX_ORIGINS)
                .map(|n| serde_json::json!({"device_id": n.to_string(), "contiguous_sequence": 0}))
                .collect::<Vec<_>>() }
        })
        .to_string();
        let fake = async {
            right.write_u32(oversized.len() as u32).await.unwrap();
            right.write_all(oversized.as_bytes()).await.unwrap();
        };
        let (result, ()) = tokio::join!(
            respond(
                &mut left,
                db(),
                policy.clone(),
                policy.clone(),
                RoundOptions::default()
            ),
            fake
        );
        assert!(
            matches!(result, Err(SyncError::Io(error)) if error.kind() == io::ErrorKind::InvalidData)
        );

        let source = db();
        let target = db();
        let pair = key();
        for _ in 0..3 {
            create(&source, &pair, "event", &policy);
        }
        let options = RoundOptions {
            batch_limit: 1,
            ..RoundOptions::default()
        };
        for expected in 1..=3 {
            let (left, right) = round(
                target.clone(),
                source.clone(),
                policy.clone(),
                policy.clone(),
                options,
            )
            .await;
            assert_eq!(left.unwrap().applied, 1);
            assert_eq!(right.unwrap().sent, 1);
            assert_eq!(
                storage::activities(&target.lock().unwrap(), false)
                    .unwrap()
                    .len(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn rejects_too_many_local_origins_without_holding_db_lock_on_network() {
        let policy = Policy::new();
        let data = db();
        {
            let conn = data.lock().unwrap();
            let tx = conn.unchecked_transaction().unwrap();
            for index in 0..=MAX_ORIGINS {
                tx.execute(
                    "INSERT INTO peer_sync_signed_changes (device_id, sequence, signed_json)
                     VALUES (?1, 1, '{}')",
                    [format!("origin-{index:04}")],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        let (mut client, _server) = duplex(8192);
        assert!(matches!(
            initiate(
                &mut client,
                data,
                policy.clone(),
                policy.clone(),
                RoundOptions::default()
            )
            .await,
            Err(SyncError::Protocol(
                "too many local origins for one request"
            ))
        ));

        let data = db();
        let (mut client, mut server) = duplex(8192);
        let check = async {
            assert!(matches!(
                read_message(&mut server).await.unwrap(),
                Message::Request { .. }
            ));
            assert!(data.try_lock().is_ok());
            drop(server);
        };
        let (result, ()) = tokio::join!(
            initiate(
                &mut client,
                data.clone(),
                policy.clone(),
                policy.clone(),
                RoundOptions::default()
            ),
            check
        );
        assert!(matches!(result, Err(SyncError::Io(_))));
    }

    #[tokio::test]
    async fn rejects_tampered_signed_batch() {
        let policy = Policy::new();
        let pair = key();
        let record = ChangeRecord {
            device_id: provenance::origin_id(pair.public_key().as_ref()).unwrap(),
            sequence: 1,
            change: Change::ActivityCreated {
                payload: ActivityPayload {
                    app_id: "app".into(),
                    started_at_ms: 1,
                    duration_seconds: 1,
                },
            },
        };
        let mut signed = provenance::sign(&record, &pair).unwrap();
        signed.signature[0] ^= 1;
        let (mut left, mut right) = duplex(8192);
        let fake = async {
            read_message(&mut right).await.unwrap();
            write_message(
                &mut right,
                Message::Batch {
                    changes: vec![signed],
                },
            )
            .await
            .unwrap();
        };
        let (result, ()) = tokio::join!(
            initiate(
                &mut left,
                db(),
                policy.clone(),
                policy.clone(),
                RoundOptions::default()
            ),
            fake
        );
        assert!(matches!(
            result,
            Err(SyncError::Storage(StorageError::Provenance(_)))
        ));
    }
}
