//! TLS 1.3 configuration with trust pinned to device IDs (docs/security.md, "A1 and A2").
//!
//! Certificates are self-signed, so there is no chain to validate. Instead:
//! - the phone (client) accepts the desktop only if its device ID is the one it
//!   pinned (from the QR code or the trust store);
//! - the desktop (server) accepts a phone only if its [`PeerPolicy`] allows the
//!   device ID: a paired phone, any phone while a pairing window is open, or
//!   a helper's key with a grant waiting. Which of those may go on is decided
//!   after the handshake, by the ALPN (see `transport::desktop`).
//!
//! Handshake signatures are still verified normally, so holding a certificate
//! isn't enough: the peer must hold the matching private key. Only Ed25519 is
//! accepted, since that's all Tawam devices use.

use std::fmt;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, Error as TlsError, SignatureScheme,
};

use super::{ALPN, MEDIA_ALPN};
use crate::identity::{DeviceId, DeviceIdentity};

/// Decides which phones the desktop lets finish the TLS handshake.
pub trait PeerPolicy: Send + Sync + fmt::Debug {
    fn allow(&self, peer: &DeviceId) -> bool;
}

/// Which desktop the phone expects on the other end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerPin {
    /// A known desktop: from the QR code, or from the trust store when reconnecting.
    Device(DeviceId),
    /// Code pairing only: the phone can't know the desktop's ID in advance. Safe
    /// because SPAKE2 binds both device IDs, so a man in the middle fails the
    /// code confirmation.
    AnyForCodePairing,
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn identity_der(
    identity: &DeviceIdentity,
) -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    (
        vec![CertificateDer::from(identity.cert_der().to_vec())],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key_der().to_vec())),
    )
}

fn peer_id(cert: &CertificateDer<'_>) -> Result<DeviceId, TlsError> {
    DeviceId::from_cert_der(cert)
        .map_err(|_| TlsError::InvalidCertificate(CertificateError::BadEncoding))
}

fn rejected() -> TlsError {
    TlsError::InvalidCertificate(CertificateError::ApplicationVerificationFailure)
}

fn verify_signature(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
    algorithms: &WebPkiSupportedAlgorithms,
) -> Result<HandshakeSignatureValid, TlsError> {
    if dss.scheme != SignatureScheme::ED25519 {
        return Err(TlsError::PeerMisbehaved(
            rustls::PeerMisbehaved::SignedHandshakeWithUnadvertisedSigScheme,
        ));
    }
    verify_tls13_signature(message, cert, dss, algorithms)
}

fn tls12_unsupported() -> Result<HandshakeSignatureValid, TlsError> {
    Err(TlsError::General("TLS 1.2 is not supported".into()))
}

#[derive(Debug)]
struct PinnedServerVerifier {
    pin: ServerPin,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let id = peer_id(end_entity)?;
        match self.pin {
            ServerPin::Device(expected) if expected == id => Ok(ServerCertVerified::assertion()),
            ServerPin::AnyForCodePairing => Ok(ServerCertVerified::assertion()),
            ServerPin::Device(_) => Err(rejected()),
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        tls12_unsupported()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

#[derive(Debug)]
struct PolicyClientVerifier {
    policy: Arc<dyn PeerPolicy>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for PolicyClientVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        if self.policy.allow(&peer_id(end_entity)?) {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(rejected())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        tls12_unsupported()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// TLS config for the desktop's listener.
pub fn server_config(
    identity: &DeviceIdentity,
    policy: Arc<dyn PeerPolicy>,
) -> Result<rustls::ServerConfig, TlsError> {
    let provider = provider();
    let verifier = PolicyClientVerifier {
        policy,
        algorithms: provider.signature_verification_algorithms,
    };
    let (certs, key) = identity_der(identity);
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_single_cert(certs, key)?;
    config.alpn_protocols = vec![ALPN.to_vec(), MEDIA_ALPN.to_vec()];
    // No 0-RTT: data before the handshake ends would come before the
    // client's certificate is checked, and could be replayed.
    config.max_early_data_size = 0;
    // No resumption: a resumed session skips the client certificate verifier,
    // so a phone since unpaired, or a stranger from an earlier pairing, would
    // get past `policy`.
    config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    Ok(config)
}

/// TLS config for the phone connecting to a desktop.
pub fn client_config(
    identity: &DeviceIdentity,
    pin: ServerPin,
) -> Result<rustls::ClientConfig, TlsError> {
    client_config_for(identity, pin, ALPN)
}

/// TLS config for a helper connection (`tawam-media/1`) to the desktop `pin`.
pub fn helper_client_config(
    identity: &DeviceIdentity,
    pin: DeviceId,
) -> Result<rustls::ClientConfig, TlsError> {
    client_config_for(identity, ServerPin::Device(pin), MEDIA_ALPN)
}

fn client_config_for(
    identity: &DeviceIdentity,
    pin: ServerPin,
    alpn: &[u8],
) -> Result<rustls::ClientConfig, TlsError> {
    let provider = provider();
    let verifier = PinnedServerVerifier {
        pin,
        algorithms: provider.signature_verification_algorithms,
    };
    let (certs, key) = identity_der(identity);
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_auth_cert(certs, key)?;
    config.alpn_protocols = vec![alpn.to_vec()];
    config.enable_early_data = false;
    Ok(config)
}
