//! Mutually authenticated TLS for peers whose certificates were approved elsewhere.
//!
//! This module does not perform pairing, authorization, revocation, or discovery.
//! Callers must obtain both peer certificates through an authenticated channel,
//! confirm them out of band, and close active streams immediately on revocation.
//! Mutual TLS authenticates only the immediate connection peer. Forwarded events
//! need separate origin provenance and authorization; successful TLS does not
//! authenticate their claimed origin.
//! Callers must also bound concurrent handshakes and enforce their own timeouts.

use std::{io, sync::Arc};

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};
use rustls::{
    client::{verify_server_cert_signed_by_trust_anchor, verify_server_name, Resumption},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::{ParsedCertificate, WebPkiClientVerifier},
    ClientConfig, RootCertStore, ServerConfig,
};
use time::{Duration, OffsetDateTime};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::{client, server, TlsAcceptor, TlsConnector};

const SERVER_NAME: &str = "device.timelens.invalid";

fn invalid_data(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

/// A device's public certificates and private leaf key, all encoded as DER.
///
/// The CA key is discarded after issuance. Replacements require confirmation
/// of the new certificate on each peer.
/// Store the private key only in protected local storage, never unencrypted.
pub struct DeviceIdentity {
    ca: CertificateDer<'static>,
    certificate: CertificateDer<'static>,
    private_key: PrivatePkcs8KeyDer<'static>,
}

impl Clone for DeviceIdentity {
    fn clone(&self) -> Self {
        Self {
            ca: self.ca.clone(),
            certificate: self.certificate.clone(),
            private_key: self.private_key.clone_key(),
        }
    }
}

impl DeviceIdentity {
    /// Generates a device CA and a leaf certificate usable for both TLS roles.
    pub fn generate() -> io::Result<Self> {
        let now = OffsetDateTime::now_utc();
        let ca_key = KeyPair::generate().map_err(invalid_data)?;
        let mut ca_params = CertificateParams::default();
        ca_params.distinguished_name = distinguished_name("TimeLens Device CA");
        ca_params.not_before = now - Duration::minutes(5);
        ca_params.not_after = now + Duration::days(365);
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let ca = ca_params.self_signed(&ca_key).map_err(invalid_data)?;

        let key = KeyPair::generate().map_err(invalid_data)?;
        let mut params =
            CertificateParams::new(vec![SERVER_NAME.to_owned()]).map_err(invalid_data)?;
        params.distinguished_name = distinguished_name("TimeLens Device");
        params.not_before = now - Duration::minutes(5);
        params.not_after = now + Duration::days(365);
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];
        let certificate = params.signed_by(&key, &ca, &ca_key).map_err(invalid_data)?;
        Ok(Self {
            ca: ca.der().clone(),
            certificate: certificate.der().clone(),
            private_key: PrivatePkcs8KeyDer::from(key.serialize_der()),
        })
    }

    /// Restores DER previously returned by the accessors. The private key must
    /// come from protected local storage, not from a peer or a backup bundle.
    pub fn from_der(ca: Vec<u8>, certificate: Vec<u8>, private_key_pkcs8: Vec<u8>) -> Self {
        Self {
            ca: CertificateDer::from(ca),
            certificate: CertificateDer::from(certificate),
            private_key: PrivatePkcs8KeyDer::from(private_key_pkcs8),
        }
    }

    pub fn ca_der(&self) -> &[u8] {
        self.ca.as_ref()
    }

    pub fn certificate_der(&self) -> &[u8] {
        self.certificate.as_ref()
    }

    /// Sensitive PKCS#8 key material. Do not log, send, or store unprotected.
    pub fn private_key_der(&self) -> &[u8] {
        self.private_key.secret_pkcs8_der()
    }

    /// Public information to be approved independently by the other device.
    pub fn public_identity(&self) -> TrustedPeer {
        TrustedPeer {
            ca: self.ca.clone(),
            certificate: self.certificate.clone(),
        }
    }

    /// Indicates that the certificate is invalid or will expire within 30 days.
    pub fn needs_rotation(&self) -> io::Result<bool> {
        let mut roots = RootCertStore::empty();
        if roots.add(self.ca.clone()).is_err() {
            return Ok(true);
        }
        let certificate = match ParsedCertificate::try_from(&self.certificate) {
            Ok(certificate) => certificate,
            Err(_) => return Ok(true),
        };
        let name = ServerName::try_from(SERVER_NAME).map_err(invalid_data)?;
        if verify_server_name(&certificate, &name).is_err() {
            return Ok(true);
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(invalid_data)?;
        let future = now
            .checked_add(std::time::Duration::from_secs(30 * 24 * 60 * 60))
            .ok_or_else(|| invalid_data("system time is out of range"))?;
        let provider = rustls::crypto::ring::default_provider();
        Ok([now, future].iter().any(|at| {
            verify_server_cert_signed_by_trust_anchor(
                &certificate,
                &roots,
                &[],
                UnixTime::since_unix_epoch(*at),
                provider.signature_verification_algorithms.all,
            )
            .is_err()
        }))
    }

    fn key(&self) -> PrivateKeyDer<'static> {
        self.private_key.clone_key().into()
    }
}

fn distinguished_name(common_name: &str) -> DistinguishedName {
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, common_name);
    name
}

/// Exact public certificates for one peer, approved before making a connection.
///
/// Constructing this value does not verify approval or establish group membership.
#[derive(Clone)]
pub struct TrustedPeer {
    ca: CertificateDer<'static>,
    certificate: CertificateDer<'static>,
}

impl TrustedPeer {
    pub fn from_der(ca: Vec<u8>, certificate: Vec<u8>) -> Self {
        Self {
            ca: CertificateDer::from(ca),
            certificate: CertificateDer::from(certificate),
        }
    }

    pub fn ca_der(&self) -> &[u8] {
        self.ca.as_ref()
    }

    pub fn certificate_der(&self) -> &[u8] {
        self.certificate.as_ref()
    }

    fn roots(&self) -> io::Result<Arc<RootCertStore>> {
        let mut roots = RootCertStore::empty();
        roots.add(self.ca.clone()).map_err(invalid_data)?;
        Ok(Arc::new(roots))
    }

    fn check_leaf(&self, certificates: Option<&[CertificateDer<'_>]>) -> io::Result<()> {
        match certificates.and_then(|chain| chain.first()) {
            Some(certificate) if certificate.as_ref() == self.certificate.as_ref() => Ok(()),
            _ => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "peer certificate does not match the approved certificate",
            )),
        }
    }
}

/// Connect over an already-established stream. No application stream is returned
/// until rustls has verified the server and its leaf matches the approved pin.
pub async fn connect<S>(
    stream: S,
    identity: &DeviceIdentity,
    peer: &TrustedPeer,
) -> io::Result<client::TlsStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(invalid_data)?
        .with_root_certificates(peer.roots()?)
        .with_client_auth_cert(vec![identity.certificate.clone()], identity.key())
        .map_err(invalid_data)?;
    config.resumption = Resumption::disabled();
    config.enable_early_data = false;
    let name = ServerName::try_from(SERVER_NAME)
        .map_err(invalid_data)?
        .to_owned();
    let tls = TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await?;
    peer.check_leaf(tls.get_ref().1.peer_certificates())?;
    Ok(tls)
}

/// Accept over an already-established stream, requiring and checking a client
/// certificate before returning an application stream.
pub async fn accept<S>(
    stream: S,
    identity: &DeviceIdentity,
    peer: &TrustedPeer,
) -> io::Result<server::TlsStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = WebPkiClientVerifier::builder_with_provider(peer.roots()?, provider.clone())
        .build()
        .map_err(invalid_data)?;
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(invalid_data)?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.certificate.clone()], identity.key())
        .map_err(invalid_data)?;
    config.send_tls13_tickets = 0;
    config.max_early_data_size = 0;
    let tls = TlsAcceptor::from(Arc::new(config)).accept(stream).await?;
    peer.check_leaf(tls.get_ref().1.peer_certificates())?;
    Ok(tls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn approved_devices_exchange_data_after_authentication() {
        let alice = DeviceIdentity::generate().unwrap();
        let bob = DeviceIdentity::generate().unwrap();
        let restored = DeviceIdentity::from_der(
            alice.ca_der().to_vec(),
            alice.certificate_der().to_vec(),
            alice.private_key_der().to_vec(),
        );
        let alice_peer =
            TrustedPeer::from_der(alice.ca_der().to_vec(), alice.certificate_der().to_vec());
        let bob_peer = bob.public_identity();
        let (client_io, server_io) = duplex(16 * 1024);
        let (client, server) = tokio::join!(
            async {
                let mut tls = connect(client_io, &restored, &bob_peer).await.unwrap();
                tls.write_all(b"hello").await.unwrap();
                let mut reply = [0; 2];
                tls.read_exact(&mut reply).await.unwrap();
                assert_eq!(&reply, b"ok");
            },
            async {
                let mut tls = accept(server_io, &bob, &alice_peer).await.unwrap();
                let mut message = [0; 5];
                tls.read_exact(&mut message).await.unwrap();
                assert_eq!(&message, b"hello");
                tls.write_all(b"ok").await.unwrap();
            },
        );
        assert_eq!((client, server), ((), ()));
    }

    #[tokio::test]
    async fn rejects_an_unknown_server() {
        let client_identity = DeviceIdentity::generate().unwrap();
        let server_identity = DeviceIdentity::generate().unwrap();
        let unknown = DeviceIdentity::generate().unwrap();
        let unknown_peer = unknown.public_identity();
        let client_peer = client_identity.public_identity();
        let (client_io, server_io) = duplex(16 * 1024);
        let (client, _) = tokio::join!(
            connect(client_io, &client_identity, &unknown_peer),
            accept(server_io, &server_identity, &client_peer),
        );
        assert!(client.is_err());
    }

    #[tokio::test]
    async fn rejects_an_unknown_client() {
        let client_identity = DeviceIdentity::generate().unwrap();
        let server_identity = DeviceIdentity::generate().unwrap();
        let unknown = DeviceIdentity::generate().unwrap();
        let unknown_peer = unknown.public_identity();
        let server_peer = server_identity.public_identity();
        let (client_io, server_io) = duplex(16 * 1024);
        let (_, server) = tokio::join!(
            connect(client_io, &client_identity, &server_peer),
            accept(server_io, &server_identity, &unknown_peer),
        );
        assert!(server.is_err());
    }

    #[tokio::test]
    async fn rejects_mismatched_leaf_even_with_approved_ca() {
        let client_identity = DeviceIdentity::generate().unwrap();
        let server_identity = DeviceIdentity::generate().unwrap();
        let other = DeviceIdentity::generate().unwrap();
        let wrong_pin = TrustedPeer::from_der(
            server_identity.ca_der().to_vec(),
            other.certificate_der().to_vec(),
        );
        let client_peer = client_identity.public_identity();
        let (client_io, server_io) = duplex(16 * 1024);
        let (client, _) = tokio::join!(
            connect(client_io, &client_identity, &wrong_pin),
            accept(server_io, &server_identity, &client_peer),
        );
        assert!(matches!(client, Err(e) if e.kind() == io::ErrorKind::PermissionDenied));
    }

    #[tokio::test]
    async fn server_rejects_mismatched_leaf_even_with_approved_ca() {
        let client_identity = DeviceIdentity::generate().unwrap();
        let server_identity = DeviceIdentity::generate().unwrap();
        let other = DeviceIdentity::generate().unwrap();
        let wrong_pin = TrustedPeer::from_der(
            client_identity.ca_der().to_vec(),
            other.certificate_der().to_vec(),
        );
        let server_peer = server_identity.public_identity();
        let (client_io, server_io) = duplex(16 * 1024);
        let (_, server) = tokio::join!(
            connect(client_io, &client_identity, &server_peer),
            accept(server_io, &server_identity, &wrong_pin),
        );
        assert!(matches!(server, Err(e) if e.kind() == io::ErrorKind::PermissionDenied));
    }

    #[tokio::test]
    async fn rejects_certificate_and_private_key_mismatch() {
        let alice = DeviceIdentity::generate().unwrap();
        let bob = DeviceIdentity::generate().unwrap();
        let invalid = DeviceIdentity::from_der(
            alice.ca_der().to_vec(),
            alice.certificate_der().to_vec(),
            bob.private_key_der().to_vec(),
        );
        let bob_peer = bob.public_identity();
        let (client_io, _server_io) = duplex(16 * 1024);
        assert!(connect(client_io, &invalid, &bob_peer).await.is_err());
    }
}
