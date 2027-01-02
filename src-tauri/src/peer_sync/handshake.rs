//! First-connection identity exchange, explicit confirmation, and pinned mTLS.
//!
//! The caller must display **all** full local and remote fingerprints and obtain
//! explicit local consent after comparing both devices over an independently
//! authenticated channel. A callback returning `true` is not proof that this
//! happened. The caller must also bound concurrent handshakes, limit any
//! surrounding listener, and keep the confirmation callback nonblocking.
//!
//! No credentials, private keys, authorization, or trust persistence are handled
//! here. The returned peer has proved possession of its TLS and Ed25519 keys,
//! but callers must separately decide whether to persist trust, authenticate the
//! account, enforce membership and revocation, and authorize forwarded records.

use std::{
    future::Future,
    io,
    time::{Duration, Instant},
};

use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_rustls::TlsStream;

use super::{provenance, transport};

const VERSION: u8 = 2;
const MAX_CERT_BYTES: usize = 16 * 1024;
const MAX_IDENTITY_FRAME: usize = 144 * 1024;
const MAX_DURATION: Duration = Duration::from_secs(120);
const CONFIRM_DOMAIN: &[u8] = b"TimeLens first pairing confirmation v1\0";

/// Public identity exchanged before TLS. It is not trusted until independently
/// confirmed and both its TLS and origin keys have proved possession.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicIdentity {
    version: u8,
    tls_ca_der: Vec<u8>,
    tls_leaf_der: Vec<u8>,
    origin_public_key: Vec<u8>,
}

impl PublicIdentity {
    fn new(tls: &transport::DeviceIdentity, key: &Ed25519KeyPair) -> Self {
        Self {
            version: VERSION,
            tls_ca_der: tls.ca_der().to_vec(),
            tls_leaf_der: tls.certificate_der().to_vec(),
            origin_public_key: key.public_key().as_ref().to_vec(),
        }
    }

    fn validate(&self) -> io::Result<()> {
        if self.version != VERSION {
            return Err(invalid("unsupported peer handshake protocol version"));
        }
        if self.tls_ca_der.is_empty()
            || self.tls_ca_der.len() > MAX_CERT_BYTES
            || self.tls_leaf_der.is_empty()
            || self.tls_leaf_der.len() > MAX_CERT_BYTES
            || self.origin_public_key.len() != 32
        {
            return Err(invalid("invalid public identity"));
        }
        // TLS performs chain, hostname, validity and handshake-signature checks.
        // Parse both inputs now so malformed DER is never presented for consent.
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from(
                self.tls_ca_der.clone(),
            ))
            .map_err(|_| invalid("invalid CA certificate"))?;
        let leaf = rustls::pki_types::CertificateDer::from(self.tls_leaf_der.as_slice());
        rustls::server::ParsedCertificate::try_from(&leaf)
            .map_err(|_| invalid("invalid leaf certificate"))?;
        Ok(())
    }

    /// Full SHA-256 fingerprints of the CA, leaf certificate, and origin key.
    pub fn fingerprints(&self) -> IdentityFingerprints {
        IdentityFingerprints {
            tls_ca_sha256: hex::encode(Sha256::digest(&self.tls_ca_der)),
            tls_leaf_sha256: hex::encode(Sha256::digest(&self.tls_leaf_der)),
            origin_key_sha256: hex::encode(Sha256::digest(&self.origin_public_key)),
        }
    }

    pub fn tls_peer(&self) -> transport::TrustedPeer {
        transport::TrustedPeer::from_der(self.tls_ca_der.clone(), self.tls_leaf_der.clone())
    }

    pub fn origin_public_key(&self) -> &[u8] {
        &self.origin_public_key
    }

    pub fn origin_id(&self) -> io::Result<String> {
        provenance::origin_id(&self.origin_public_key).map_err(|_| invalid("invalid origin key"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityFingerprints {
    pub tls_ca_sha256: String,
    pub tls_leaf_sha256: String,
    pub origin_key_sha256: String,
}

/// Both sides must compare local and remote values against the opposite device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmationRequest {
    pub local: IdentityFingerprints,
    pub remote: IdentityFingerprints,
    /// Unauthenticated public identity corresponding to `remote`. The caller
    /// must not trust it until the handshake completes successfully.
    pub remote_identity: PublicIdentity,
    pub deadline: Instant,
}

/// A mutually authenticated stream and its proven immediate peer.
///
/// This value does not imply account authentication, group membership, or
/// authorization to apply or forward any particular record.
pub struct AuthenticatedConnection<S> {
    pub stream: TlsStream<S>,
    pub remote: PublicIdentity,
}

#[derive(Clone, Copy)]
enum Role {
    Initiator,
    Responder,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

async fn write_identity<S: AsyncWrite + Unpin>(
    stream: &mut S,
    identity: &PublicIdentity,
) -> io::Result<()> {
    identity.validate()?;
    let bytes = serde_json::to_vec(identity).map_err(|_| invalid("invalid identity encoding"))?;
    if bytes.len() > MAX_IDENTITY_FRAME {
        return Err(invalid("identity frame too large"));
    }
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}

async fn read_identity<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<PublicIdentity> {
    let length = stream.read_u32().await? as usize;
    if length == 0 || length > MAX_IDENTITY_FRAME {
        return Err(invalid("invalid identity frame length"));
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    let identity: PublicIdentity =
        serde_json::from_slice(&bytes).map_err(|_| invalid("invalid identity encoding"))?;
    identity.validate()?;
    Ok(identity)
}

fn confirmation_bytes(
    initiator: &PublicIdentity,
    responder: &PublicIdentity,
    initiator_nonce: &[u8; 32],
    responder_nonce: &[u8; 32],
    signer: Role,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(CONFIRM_DOMAIN);
    for identity in [initiator, responder] {
        bytes.push(identity.version);
        for field in [
            &identity.tls_ca_der,
            &identity.tls_leaf_der,
            &identity.origin_public_key,
        ] {
            bytes.extend_from_slice(&(field.len() as u32).to_be_bytes());
            bytes.extend_from_slice(field);
        }
    }
    bytes.extend_from_slice(initiator_nonce);
    bytes.extend_from_slice(responder_nonce);
    bytes.push(match signer {
        Role::Initiator => 0,
        Role::Responder => 1,
    });
    bytes
}

async fn exchange_confirmations<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut TlsStream<S>,
    role: Role,
    local: &PublicIdentity,
    remote: &PublicIdentity,
    key: &Ed25519KeyPair,
) -> io::Result<()> {
    let mut local_nonce = [0; 32];
    SystemRandom::new()
        .fill(&mut local_nonce)
        .map_err(|_| io::Error::new(io::ErrorKind::Other, "random generation failed"))?;
    let mut remote_nonce = [0; 32];
    match role {
        Role::Initiator => {
            stream.write_all(&local_nonce).await?;
            stream.flush().await?;
            stream.read_exact(&mut remote_nonce).await?;
        }
        Role::Responder => {
            stream.read_exact(&mut remote_nonce).await?;
            stream.write_all(&local_nonce).await?;
            stream.flush().await?;
        }
    }
    let (initiator, responder, initiator_nonce, responder_nonce, other_role) = match role {
        Role::Initiator => (local, remote, &local_nonce, &remote_nonce, Role::Responder),
        Role::Responder => (remote, local, &remote_nonce, &local_nonce, Role::Initiator),
    };
    let proof = key.sign(&confirmation_bytes(
        initiator,
        responder,
        initiator_nonce,
        responder_nonce,
        role,
    ));
    let mut remote_proof = [0; 64];
    match role {
        Role::Initiator => {
            stream.write_all(proof.as_ref()).await?;
            stream.flush().await?;
            stream.read_exact(&mut remote_proof).await?;
        }
        Role::Responder => {
            stream.read_exact(&mut remote_proof).await?;
        }
    }
    UnparsedPublicKey::new(&ED25519, &remote.origin_public_key)
        .verify(
            &confirmation_bytes(
                initiator,
                responder,
                initiator_nonce,
                responder_nonce,
                other_role,
            ),
            &remote_proof,
        )
        .map_err(|_| denied("invalid remote identity confirmation"))?;
    if matches!(role, Role::Responder) {
        stream.write_all(proof.as_ref()).await?;
        stream.flush().await?;
    }
    Ok(())
}

async fn run<S, F, Fut>(
    mut stream: S,
    role: Role,
    identity: &transport::DeviceIdentity,
    origin_key: &Ed25519KeyPair,
    confirm: F,
    deadline: Instant,
) -> io::Result<AuthenticatedConnection<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(ConfirmationRequest) -> Fut,
    Fut: Future<Output = bool>,
{
    let local = PublicIdentity::new(identity, origin_key);
    local.validate()?;
    let remote = match role {
        Role::Initiator => {
            write_identity(&mut stream, &local).await?;
            read_identity(&mut stream).await?
        }
        Role::Responder => {
            let remote = read_identity(&mut stream).await?;
            write_identity(&mut stream, &local).await?;
            remote
        }
    };
    if local.tls_leaf_der == remote.tls_leaf_der
        || local.origin_public_key == remote.origin_public_key
    {
        return Err(denied("peer identity duplicates local identity"));
    }
    let request = ConfirmationRequest {
        local: local.fingerprints(),
        remote: remote.fingerprints(),
        remote_identity: remote.clone(),
        deadline,
    };
    if !confirm(request).await {
        return Err(denied("local identity comparison was not approved"));
    }
    let peer = remote.tls_peer();
    let mut tls: TlsStream<S> = match role {
        Role::Initiator => transport::connect(stream, identity, &peer).await?.into(),
        Role::Responder => transport::accept(stream, identity, &peer).await?.into(),
    };
    exchange_confirmations(&mut tls, role, &local, &remote, origin_key).await?;
    Ok(AuthenticatedConnection {
        stream: tls,
        remote,
    })
}

async fn bounded<S, F, Fut>(
    stream: S,
    role: Role,
    identity: &transport::DeviceIdentity,
    origin_key: &Ed25519KeyPair,
    deadline: Duration,
    confirm: F,
) -> io::Result<AuthenticatedConnection<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(ConfirmationRequest) -> Fut,
    Fut: Future<Output = bool>,
{
    if deadline.is_zero() || deadline > MAX_DURATION {
        return Err(invalid("invalid handshake timeout"));
    }
    let expires = Instant::now()
        .checked_add(deadline)
        .ok_or_else(|| invalid("invalid handshake timeout"))?;
    tokio::time::timeout(
        deadline,
        run(stream, role, identity, origin_key, confirm, expires),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "handshake timed out"))?
}

/// Initiates the exchange on an existing stream; no listener is opened.
pub async fn initiate<S, F, Fut>(
    stream: S,
    identity: &transport::DeviceIdentity,
    origin_key: &Ed25519KeyPair,
    deadline: Duration,
    confirm: F,
) -> io::Result<AuthenticatedConnection<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(ConfirmationRequest) -> Fut,
    Fut: Future<Output = bool>,
{
    bounded(
        stream,
        Role::Initiator,
        identity,
        origin_key,
        deadline,
        confirm,
    )
    .await
}

/// Responds on an existing stream; no listener is opened.
pub async fn respond<S, F, Fut>(
    stream: S,
    identity: &transport::DeviceIdentity,
    origin_key: &Ed25519KeyPair,
    deadline: Duration,
    confirm: F,
) -> io::Result<AuthenticatedConnection<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(ConfirmationRequest) -> Fut,
    Fut: Future<Output = bool>,
{
    bounded(
        stream,
        Role::Responder,
        identity,
        origin_key,
        deadline,
        confirm,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use tokio::io::duplex;

    fn key_pair() -> Ed25519KeyPair {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
    }

    #[tokio::test]
    async fn two_independent_devices_confirm_and_exchange_data_over_tcp() {
        let alice = transport::DeviceIdentity::generate().unwrap();
        let bob = transport::DeviceIdentity::generate().unwrap();
        let alice_key = key_pair();
        let bob_key = key_pair();
        let alice_identity = PublicIdentity::new(&alice, &alice_key);
        let bob_identity = PublicIdentity::new(&bob, &bob_key);
        let alice_fingerprint = alice_identity.fingerprints();
        let bob_fingerprint = bob_identity.fingerprints();
        let server_alice_fingerprint = alice_fingerprint.clone();
        let server_bob_fingerprint = bob_fingerprint.clone();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = tokio::net::TcpStream::connect(address).await.unwrap();
        let (server, _) = listener.accept().await.unwrap();
        drop(listener);
        let (client, server) = tokio::join!(
            initiate(
                client,
                &alice,
                &alice_key,
                Duration::from_secs(10),
                |request| async move {
                    assert_eq!(request.remote_identity.fingerprints(), request.remote);
                    request.local == alice_fingerprint && request.remote == bob_fingerprint
                }
            ),
            respond(
                server,
                &bob,
                &bob_key,
                Duration::from_secs(10),
                |request| async move {
                    request.local == server_bob_fingerprint
                        && request.remote == server_alice_fingerprint
                }
            ),
        );
        let mut client = client.unwrap();
        let mut server = server.unwrap();
        assert_eq!(client.remote.fingerprints(), bob_identity.fingerprints());
        assert_eq!(
            server.remote.origin_id().unwrap(),
            provenance::origin_id(alice_key.public_key().as_ref()).unwrap()
        );
        let (send, receive) =
            tokio::join!(async { client.stream.write_all(b"hello").await }, async {
                let mut bytes = [0; 5];
                server.stream.read_exact(&mut bytes).await.unwrap();
                bytes
            });
        send.unwrap();
        assert_eq!(&receive, b"hello");
    }

    #[tokio::test]
    async fn refusal_stops_before_tls_or_post_consent_data() {
        let alice = transport::DeviceIdentity::generate().unwrap();
        let bob = transport::DeviceIdentity::generate().unwrap();
        let alice_key = key_pair();
        let bob_key = key_pair();
        let bob_public = PublicIdentity::new(&bob, &bob_key);
        let (client, mut server) = duplex(32 * 1024);
        let callback_called = Arc::new(AtomicBool::new(false));
        let callback = callback_called.clone();
        let (result, extra) = tokio::join!(
            initiate(
                client,
                &alice,
                &alice_key,
                Duration::from_secs(5),
                move |_| async move {
                    callback.store(true, Ordering::SeqCst);
                    false
                }
            ),
            async {
                let _ = read_identity(&mut server).await.unwrap();
                write_identity(&mut server, &bob_public).await.unwrap();
                let mut byte = [0; 1];
                server.read(&mut byte).await.unwrap()
            }
        );
        assert!(callback_called.load(Ordering::SeqCst));
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::PermissionDenied));
        assert_eq!(extra, 0);
    }

    #[tokio::test]
    async fn comparison_rejects_substituted_identity() {
        let alice = transport::DeviceIdentity::generate().unwrap();
        let bob = transport::DeviceIdentity::generate().unwrap();
        let substituted = transport::DeviceIdentity::generate().unwrap();
        let alice_key = key_pair();
        let bob_key = key_pair();
        let other_key = key_pair();
        let expected = PublicIdentity::new(&bob, &bob_key).fingerprints();
        let (client, server) = duplex(32 * 1024);
        let (client, server) = tokio::join!(
            initiate(
                client,
                &alice,
                &alice_key,
                Duration::from_secs(5),
                |request| async move { request.remote == expected }
            ),
            respond(
                server,
                &substituted,
                &other_key,
                Duration::from_secs(5),
                |_| async { true }
            ),
        );
        assert!(matches!(client, Err(e) if e.kind() == io::ErrorKind::PermissionDenied));
        assert!(server.is_err());
    }

    #[tokio::test]
    async fn rejects_forged_origin_key_after_real_mutual_tls() {
        let alice = transport::DeviceIdentity::generate().unwrap();
        let bob = transport::DeviceIdentity::generate().unwrap();
        let alice_key = key_pair();
        let claimed_key = key_pair();
        let other_key = key_pair();
        let fake_bob = PublicIdentity::new(&bob, &claimed_key);
        let (client, mut server) = duplex(32 * 1024);
        let (result, server_result) = tokio::join!(
            initiate(
                client,
                &alice,
                &alice_key,
                Duration::from_secs(5),
                |_| async { true }
            ),
            async {
                let alice_public = read_identity(&mut server).await?;
                write_identity(&mut server, &fake_bob).await?;
                let mut tls: TlsStream<_> =
                    transport::accept(server, &bob, &alice_public.tls_peer())
                        .await?
                        .into();
                let mut alice_nonce = [0; 32];
                tls.read_exact(&mut alice_nonce).await?;
                let bob_nonce = [42; 32];
                tls.write_all(&bob_nonce).await?;
                tls.flush().await?;
                let mut alice_proof = [0; 64];
                tls.read_exact(&mut alice_proof).await?;
                let bad_proof = other_key.sign(&confirmation_bytes(
                    &alice_public,
                    &fake_bob,
                    &alice_nonce,
                    &bob_nonce,
                    Role::Responder,
                ));
                tls.write_all(bad_proof.as_ref()).await?;
                tls.flush().await
            }
        );
        server_result.unwrap();
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::PermissionDenied));
    }

    #[test]
    fn confirmation_rejects_replay_role_and_identity_changes() {
        let alice = transport::DeviceIdentity::generate().unwrap();
        let bob = transport::DeviceIdentity::generate().unwrap();
        let alice_key = key_pair();
        let bob_key = key_pair();
        let initiator = PublicIdentity::new(&alice, &alice_key);
        let responder = PublicIdentity::new(&bob, &bob_key);
        let message =
            confirmation_bytes(&initiator, &responder, &[1; 32], &[2; 32], Role::Initiator);
        let proof = alice_key.sign(&message);
        let verifier = UnparsedPublicKey::new(&ED25519, alice_key.public_key().as_ref());
        assert!(verifier.verify(&message, proof.as_ref()).is_ok());
        assert!(verifier
            .verify(
                &confirmation_bytes(&initiator, &responder, &[3; 32], &[2; 32], Role::Initiator),
                proof.as_ref()
            )
            .is_err());
        assert!(verifier
            .verify(
                &confirmation_bytes(&initiator, &responder, &[1; 32], &[2; 32], Role::Responder),
                proof.as_ref()
            )
            .is_err());
        let mut changed = responder.clone();
        changed.origin_public_key[0] ^= 1;
        assert!(verifier
            .verify(
                &confirmation_bytes(&initiator, &changed, &[1; 32], &[2; 32], Role::Initiator),
                proof.as_ref()
            )
            .is_err());
    }

    #[tokio::test]
    async fn bounds_frames_and_times_out_stalled_handshake() {
        let (mut client, mut server) = duplex(16);
        client
            .write_u32((MAX_IDENTITY_FRAME + 1) as u32)
            .await
            .unwrap();
        assert!(
            matches!(read_identity(&mut server).await, Err(e) if e.kind() == io::ErrorKind::InvalidData)
        );

        let identity = transport::DeviceIdentity::generate().unwrap();
        let key = key_pair();
        let (client, _server) = duplex(32 * 1024);
        let result = initiate(
            client,
            &identity,
            &key,
            Duration::from_millis(50),
            |_| async { true },
        )
        .await;
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::TimedOut));
    }
}
