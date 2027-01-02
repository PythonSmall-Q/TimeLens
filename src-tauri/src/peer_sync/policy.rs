//! In-memory authorization for one process, independent of transport authentication.
//!
//! The caller populates this policy only from locally approved, validated identities.
//! Populate it before enabling sync; missing, malformed, unavailable, or contended
//! policy fails closed. No callback accesses SQLite or waits for a policy lock.
//!
//! Serialize trust-store and policy changes externally. Publish approvals only after
//! durable approval succeeds; revoke in memory first, abort the peer's active streams,
//! then persist the revocation. On any failure stop synchronization until the policy
//! is rebuilt from trustworthy durable state. Do not hold a policy lock across DB
//! work. Another process modifying the trust store, rollback, and automatic reload
//! are not handled here. An in-flight check/SQLite commit cannot be undone by revoke.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use super::engine::PeerAuthorizer;
use super::provenance;
use super::storage::{EventKey, SignedChangeAuthorizer};

/// Upper bound for each of the independently approved peer and origin sets.
pub const MAX_APPROVALS: usize = 1024;
const MAX_CERT_BYTES: usize = 16 * 1024;
const KEY_BYTES: usize = 32;

#[derive(Clone, Default)]
pub struct AuthorizationPolicy {
    state: Arc<RwLock<State>>,
}

#[derive(Default)]
struct State {
    origins: HashMap<String, [u8; KEY_BYTES]>,
    peers: HashMap<String, PeerApproval>,
    next_generation: u64,
}

#[derive(Clone, PartialEq, Eq)]
struct PeerIdentity {
    key: [u8; KEY_BYTES],
    ca: Vec<u8>,
    leaf: Vec<u8>,
}

struct PeerApproval {
    identity: PeerIdentity,
    generation: u64,
}

/// Bound to the exact identity used to authenticate one connection, not a
/// mutable "current peer". A revoked binding cannot be revived by reapproval.
pub struct BoundPeer {
    state: Arc<RwLock<State>>,
    origin: String,
    identity: PeerIdentity,
    generation: u64,
}

fn checked_key(origin: &str, key: &[u8]) -> Result<[u8; KEY_BYTES], String> {
    let key: [u8; KEY_BYTES] = key.try_into().map_err(|_| "invalid origin key")?;
    if provenance::origin_id(&key).map_err(|_| "invalid origin key")? != origin {
        return Err("origin does not match public key".into());
    }
    Ok(key)
}

fn checked_peer(origin: &str, key: &[u8], ca: &[u8], leaf: &[u8]) -> Result<PeerIdentity, String> {
    let key = checked_key(origin, key)?;
    if ca.is_empty() || leaf.is_empty() || ca.len() > MAX_CERT_BYTES || leaf.len() > MAX_CERT_BYTES
    {
        return Err("invalid peer certificates".into());
    }
    Ok(PeerIdentity {
        key,
        ca: ca.to_vec(),
        leaf: leaf.to_vec(),
    })
}

impl AuthorizationPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    /// Origin approval is separate from permission to connect as a transport peer.
    pub fn approve_origin(&self, origin: &str, key: &[u8]) -> Result<(), String> {
        let key = checked_key(origin, key)?;
        let mut state = self.state.write().map_err(|_| "policy lock poisoned")?;
        if !state.origins.contains_key(origin) && state.origins.len() >= MAX_APPROVALS {
            return Err("origin approval limit reached".into());
        }
        state.origins.insert(origin.to_owned(), key);
        Ok(())
    }

    /// Approve exactly this peer's origin identity and pinned CA and leaf DER.
    /// This does not approve any signed origin. Replacement requires revocation.
    pub fn approve_peer(
        &self,
        origin: &str,
        key: &[u8],
        ca: &[u8],
        leaf: &[u8],
    ) -> Result<(), String> {
        let identity = checked_peer(origin, key, ca, leaf)?;
        let mut state = self.state.write().map_err(|_| "policy lock poisoned")?;
        if let Some(existing) = state.peers.get(origin) {
            return if existing.identity == identity {
                Ok(())
            } else {
                Err("peer already approved with different identity".into())
            };
        }
        if state.peers.len() >= MAX_APPROVALS {
            return Err("peer approval limit reached".into());
        }
        if state
            .peers
            .values()
            .any(|entry| entry.identity.leaf == identity.leaf)
        {
            return Err("peer leaf already approved for another identity".into());
        }
        let generation = state
            .next_generation
            .checked_add(1)
            .ok_or("peer generation exhausted")?;
        state.next_generation = generation;
        state.peers.insert(
            origin.to_owned(),
            PeerApproval {
                identity,
                generation,
            },
        );
        Ok(())
    }

    /// Bind the identity that the caller actually pinned and authenticated on this
    /// stream. The caller must not substitute a different trust-store entry.
    pub fn bind_peer(
        &self,
        origin: &str,
        key: &[u8],
        ca: &[u8],
        leaf: &[u8],
    ) -> Result<BoundPeer, String> {
        let identity = checked_peer(origin, key, ca, leaf)?;
        let state = self.state.try_read().map_err(|_| "policy unavailable")?;
        let approval = state
            .peers
            .get(origin)
            .filter(|entry| entry.identity == identity)
            .ok_or("peer not approved")?;
        Ok(BoundPeer {
            state: Arc::clone(&self.state),
            origin: origin.to_owned(),
            identity,
            generation: approval.generation,
        })
    }

    pub fn revoke_origin(&self, origin: &str) -> Result<(), String> {
        self.state
            .write()
            .map_err(|_| "policy lock poisoned")?
            .origins
            .remove(origin);
        Ok(())
    }

    pub fn revoke_peer(&self, origin: &str) -> Result<(), String> {
        self.state
            .write()
            .map_err(|_| "policy lock poisoned")?
            .peers
            .remove(origin);
        Ok(())
    }

    /// Atomically remove both permissions for a device, then close its streams.
    pub fn revoke_device(&self, origin: &str) -> Result<(), String> {
        let mut state = self.state.write().map_err(|_| "policy lock poisoned")?;
        state.peers.remove(origin);
        state.origins.remove(origin);
        Ok(())
    }
}

impl PeerAuthorizer for BoundPeer {
    fn is_peer_authorized(&self) -> Result<bool, String> {
        let state = self.state.try_read().map_err(|_| "policy unavailable")?;
        Ok(state.peers.get(&self.origin).is_some_and(|entry| {
            entry.generation == self.generation && entry.identity == self.identity
        }))
    }
}

impl SignedChangeAuthorizer for AuthorizationPolicy {
    fn is_origin_approved(&self, origin: &str, public_key: &[u8]) -> Result<bool, String> {
        let key = match checked_key(origin, public_key) {
            Ok(key) => key,
            Err(_) => return Ok(false),
        };
        let state = self.state.try_read().map_err(|_| "policy unavailable")?;
        Ok(state.origins.get(origin) == Some(&key))
    }

    fn may_delete(
        &self,
        origin: &str,
        public_key: &[u8],
        target: &EventKey,
    ) -> Result<bool, String> {
        if target.device_id != origin || target.sequence == 0 || target.sequence > i64::MAX as u64 {
            return Ok(false);
        }
        self.is_origin_approved(origin, public_key)
    }
}

#[cfg(test)]
mod tests {
    use super::super::storage::{self, ActivityPayload, Change, ChangeRecord, StorageError};
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::sync::{mpsc, Barrier};
    use std::thread;

    fn identity() -> (Ed25519KeyPair, String) {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let key = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let id = provenance::origin_id(key.public_key().as_ref()).unwrap();
        (key, id)
    }

    fn record(
        origin: &str,
        sequence: u64,
        change: Change,
        key: &Ed25519KeyPair,
    ) -> super::super::provenance::SignedChangeRecord {
        provenance::sign(
            &ChangeRecord {
                device_id: origin.into(),
                sequence,
                change,
            },
            key,
        )
        .unwrap()
    }

    fn activity() -> Change {
        Change::ActivityCreated {
            payload: ActivityPayload {
                app_id: "editor".into(),
                started_at_ms: 10,
                duration_seconds: 30,
            },
        }
    }

    #[test]
    fn exact_connection_and_independent_origin_approval() {
        let policy = AuthorizationPolicy::new();
        let (a, a_id) = identity();
        let (b, b_id) = identity();
        let a_key = a.public_key().as_ref();
        let b_key = b.public_key().as_ref();
        policy
            .approve_peer(&a_id, a_key, b"ca-a", b"leaf-a")
            .unwrap();
        policy
            .approve_peer(&b_id, b_key, b"ca-b", b"leaf-b")
            .unwrap();
        let peer = policy.bind_peer(&a_id, a_key, b"ca-a", b"leaf-a").unwrap();
        assert!(peer.is_peer_authorized().unwrap());
        assert!(policy.bind_peer(&a_id, a_key, b"ca-a", b"leaf-b").is_err());
        assert!(policy.bind_peer(&a_id, b_key, b"ca-a", b"leaf-a").is_err());
        assert!(!policy.is_origin_approved(&a_id, a_key).unwrap());
        policy.approve_origin(&b_id, b_key).unwrap();
        assert!(policy.is_origin_approved(&b_id, b_key).unwrap());
        assert!(!policy.is_origin_approved(&a_id, b_key).unwrap());
        assert!(!policy.is_origin_approved(&b_id, &[0; 31]).unwrap());
        policy.revoke_peer(&b_id).unwrap();
        assert!(peer.is_peer_authorized().unwrap());
        assert!(policy.is_origin_approved(&b_id, b_key).unwrap());
        policy.revoke_peer(&a_id).unwrap();
        assert!(!peer.is_peer_authorized().unwrap());
        policy
            .approve_peer(&a_id, a_key, b"ca-a", b"leaf-a")
            .unwrap();
        assert!(!peer.is_peer_authorized().unwrap());
        assert!(policy
            .bind_peer(&a_id, a_key, b"ca-a", b"leaf-a")
            .unwrap()
            .is_peer_authorized()
            .unwrap());
    }

    #[test]
    fn signed_storage_accepts_multiple_approved_origins_and_only_own_deletes() {
        let policy = AuthorizationPolicy::new();
        let (a, a_id) = identity();
        let (b, b_id) = identity();
        let (c, c_id) = identity();
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        storage::init(&conn).unwrap();
        policy
            .approve_origin(&a_id, a.public_key().as_ref())
            .unwrap();
        policy
            .approve_origin(&b_id, b.public_key().as_ref())
            .unwrap();
        let a_create = record(&a_id, 1, activity(), &a);
        let b_create = record(&b_id, 1, activity(), &b);
        let c_create = record(&c_id, 1, activity(), &c);
        storage::apply_signed_change(&conn, &a_create, &policy).unwrap();
        storage::apply_signed_change(&conn, &b_create, &policy).unwrap();
        assert!(matches!(
            storage::apply_signed_change(&conn, &c_create, &policy),
            Err(StorageError::UnapprovedOrigin(_))
        ));
        let cross_delete = record(
            &a_id,
            2,
            Change::ActivityDeleted {
                target: b_create.record.key(),
            },
            &a,
        );
        assert!(matches!(
            storage::apply_signed_change(&conn, &cross_delete, &policy),
            Err(StorageError::UnauthorizedDelete { .. })
        ));
        let own_delete = record(
            &a_id,
            2,
            Change::ActivityDeleted {
                target: a_create.record.key(),
            },
            &a,
        );
        storage::apply_signed_change(&conn, &own_delete, &policy).unwrap();
        assert_eq!(
            storage::export_signed_changes(&conn, &[], 10, &policy)
                .unwrap()
                .len(),
            3
        );
        policy.revoke_origin(&b_id).unwrap();
        let next = record(&b_id, 2, activity(), &b);
        assert!(matches!(
            storage::apply_signed_change(&conn, &next, &policy),
            Err(StorageError::UnapprovedOrigin(_))
        ));
        assert!(!policy
            .may_delete(&b_id, b.public_key().as_ref(), &b_create.record.key())
            .unwrap());
        assert!(matches!(
            storage::export_signed_changes(&conn, &[], 10, &policy),
            Err(StorageError::UnapprovedOrigin(_))
        ));
    }

    #[test]
    fn invalid_inputs_limits_and_atomic_revocation_fail_closed() {
        let policy = AuthorizationPolicy::new();
        let (key, id) = identity();
        let key = key.public_key().as_ref();
        assert!(policy.approve_origin("other", key).is_err());
        assert!(policy.approve_peer(&id, key, b"", b"leaf").is_err());
        assert!(policy
            .approve_peer(&id, key, &vec![0; MAX_CERT_BYTES + 1], b"leaf")
            .is_err());
        policy.approve_peer(&id, key, b"ca", b"leaf").unwrap();
        policy.approve_origin(&id, key).unwrap();
        let bound = policy.bind_peer(&id, key, b"ca", b"leaf").unwrap();
        assert!(policy.approve_peer(&id, key, b"new-ca", b"leaf").is_err());
        assert!(!policy
            .may_delete(
                &id,
                key,
                &EventKey {
                    device_id: id.clone(),
                    sequence: 0
                }
            )
            .unwrap());
        policy.revoke_device(&id).unwrap();
        assert!(!bound.is_peer_authorized().unwrap());
        assert!(!policy.is_origin_approved(&id, key).unwrap());
    }

    #[test]
    fn contention_and_poison_are_errors_not_authorization() {
        let policy = AuthorizationPolicy::new();
        let (key, id) = identity();
        let public = key.public_key().as_ref();
        policy.approve_origin(&id, public).unwrap();
        policy.approve_peer(&id, public, b"ca", b"leaf").unwrap();
        let bound = policy.bind_peer(&id, public, b"ca", b"leaf").unwrap();
        let guard = policy.state.write().unwrap();
        assert!(bound.is_peer_authorized().is_err());
        assert!(policy.is_origin_approved(&id, public).is_err());
        assert!(policy.bind_peer(&id, public, b"ca", b"leaf").is_err());
        drop(guard);
        let state = Arc::clone(&policy.state);
        let _ = thread::spawn(move || {
            let _guard = state.write().unwrap();
            panic!("poison test");
        })
        .join();
        assert!(bound.is_peer_authorized().is_err());
        assert!(policy.is_origin_approved(&id, public).is_err());
        assert!(policy.revoke_device(&id).is_err());
    }

    #[test]
    fn concurrent_revoke_is_visible_and_old_binding_stays_revoked() {
        let policy = AuthorizationPolicy::new();
        let (key, id) = identity();
        let public = key.public_key().as_ref().to_vec();
        policy.approve_origin(&id, &public).unwrap();
        policy.approve_peer(&id, &public, b"ca", b"leaf").unwrap();
        let bound = policy.bind_peer(&id, &public, b"ca", b"leaf").unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let (tx, rx) = mpsc::channel();
        let worker_policy = policy.clone();
        let worker_barrier = Arc::clone(&barrier);
        let worker_id = id.clone();
        let worker = thread::spawn(move || {
            worker_barrier.wait();
            worker_policy.revoke_device(&worker_id).unwrap();
            tx.send(()).unwrap();
        });
        barrier.wait();
        rx.recv().unwrap();
        assert!(!bound.is_peer_authorized().unwrap());
        assert!(!policy.is_origin_approved(&id, &public).unwrap());
        worker.join().unwrap();
        policy.approve_peer(&id, &public, b"ca", b"leaf").unwrap();
        assert!(!bound.is_peer_authorized().unwrap());
    }

    #[test]
    fn bounded_approval_sets_reject_new_entries_but_allow_idempotent_updates() {
        let policy = AuthorizationPolicy::new();
        for n in 0..MAX_APPROVALS {
            let mut key = [0; KEY_BYTES];
            key[..8].copy_from_slice(&(n as u64).to_le_bytes());
            let id = provenance::origin_id(&key).unwrap();
            policy.approve_origin(&id, &key).unwrap();
            policy
                .approve_peer(&id, &key, b"ca", &(n as u64).to_le_bytes())
                .unwrap();
        }
        let key = [255; KEY_BYTES];
        let id = provenance::origin_id(&key).unwrap();
        assert!(policy.approve_origin(&id, &key).is_err());
        assert!(policy.approve_peer(&id, &key, b"ca", b"leaf").is_err());
        let key = [0; KEY_BYTES];
        let id = provenance::origin_id(&key).unwrap();
        policy.approve_origin(&id, &key).unwrap();
        policy.approve_peer(&id, &key, b"ca", &[0; 8]).unwrap();
        policy.revoke_device(&id).unwrap();
        let key = [255; KEY_BYTES];
        let id = provenance::origin_id(&key).unwrap();
        policy.approve_origin(&id, &key).unwrap();
        policy.approve_peer(&id, &key, b"ca", b"leaf").unwrap();
    }

    #[test]
    fn readers_fail_closed_during_concurrent_updates() {
        let policy = AuthorizationPolicy::new();
        let (key, id) = identity();
        let public = key.public_key().as_ref().to_vec();
        policy.approve_origin(&id, &public).unwrap();
        policy.approve_peer(&id, &public, b"ca", b"leaf").unwrap();
        let bound = policy.bind_peer(&id, &public, b"ca", b"leaf").unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let other_policy = policy.clone();
        let other_barrier = Arc::clone(&barrier);
        let other_id = id.clone();
        let other_key = public.clone();
        let worker = thread::spawn(move || {
            other_barrier.wait();
            for _ in 0..200 {
                other_policy.revoke_device(&other_id).unwrap();
                other_policy.approve_origin(&other_id, &other_key).unwrap();
                other_policy
                    .approve_peer(&other_id, &other_key, b"ca", b"leaf")
                    .unwrap();
            }
            other_policy.revoke_device(&other_id).unwrap();
        });
        barrier.wait();
        for _ in 0..2000 {
            let _ = bound.is_peer_authorized();
            let _ = policy.is_origin_approved(&id, &public);
        }
        worker.join().unwrap();
        assert!(!bound.is_peer_authorized().unwrap());
        assert!(!policy.is_origin_approved(&id, &public).unwrap());
    }
}
