//! QUIC transport (docs/protocol.md, "Overview" and "Connection lifecycle").
//!
//! - [`tls`]: TLS 1.3 with trust pinned to device IDs.
//! - [`framing`]: length-prefixed protobuf frames.
//! - [`session`]: one connection's control stream and the `Hello` exchange.
//! - [`desktop`] / [`phone`]: the listener and the dialer, including pairing.
//! - [`grants`] / [`media_helper`]: helper connections, which carry one
//!   screen session's video for a phone whose app can't send it.

pub mod desktop;
pub mod framing;
pub mod grants;
pub mod media_helper;
pub mod phone;
pub mod session;
pub mod tls;

use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::CertificateDer;

use crate::identity::DeviceId;
use crate::pairing::PairingError;
use crate::protocol::ErrorCode;
use crate::trust::TrustError;

/// ALPN protocol ID; a connection that doesn't agree on it never gets going.
pub const ALPN: &[u8] = b"tawam/1";

/// ALPN of a helper connection: one screen session's video, on the same port
/// with the same certificate. Never leads to a normal session or pairing.
pub const MEDIA_ALPN: &[u8] = b"tawam-media/1";

/// UDP port the desktop listens on by default.
pub const DEFAULT_PORT: u16 = 47120;

/// Server name sent in the TLS handshake. Ignored by our verifier; trust is
/// pinned to device IDs, not names.
const SERVER_NAME: &str = "tawam";

/// How long a new connection may take to finish the handshake and `Hello` (and pairing).
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// QUIC's own idle timeout: a backstop only. Dead links are detected sooner by
/// the supervisor's heartbeat, whose timing follows the phone's screen state
/// (docs/protocol.md, "Keep-alive"); this just has to outlast the slowest profile.
const IDLE_TIMEOUT: Duration = Duration::from_secs(75);

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("TLS setup failed: {0}")]
    Tls(#[from] rustls::Error),
    #[error("QUIC setup failed: {0}")]
    QuicConfig(String),
    #[error("couldn't start connecting: {0}")]
    Connect(#[from] quinn::ConnectError),
    /// The other device refused our certificate: it doesn't (or no longer)
    /// trust us. Or so says whoever answered: the refusal can come before the
    /// other device has proven who it is, so it's no proof that a desktop
    /// unpaired a phone (see `link::phone::LinkStatus::Refused`).
    #[error("the other device refused the connection (not paired with it)")]
    Refused,
    /// We refused the other device's certificate: not the device we expected
    /// at that address (or, on a desktop, a phone it doesn't know).
    #[error("the device at that address isn't the one expected")]
    UnexpectedPeer,
    /// Shown without the reason phrase of a close, which the peer wrote.
    #[error("connection failed: {}", without_peer_reason(.0))]
    Connection(quinn::ConnectionError),
    #[error("framing error: {0}")]
    Frame(framing::FrameError),
    #[error("peer closed the control stream")]
    Closed,
    #[error("peer sent an unexpected message: {0}")]
    Unexpected(&'static str),
    #[error("no compatible protocol version (we speak {ours}, they speak {theirs})")]
    VersionMismatch { ours: u32, theirs: u32 },
    #[error("peer reported an error: {code:?}")]
    Remote { code: ErrorCode, message: String },
    #[error("pairing failed: {0}")]
    Pairing(#[from] PairingError),
    #[error("trust store error: {0}")]
    Trust(#[from] TrustError),
    #[error("not paired with this device")]
    NotPaired,
    #[error("timed out")]
    Timeout,
    #[error("couldn't reach any address")]
    Unreachable,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl TransportError {
    /// The other side closed the connection before the handshake finished:
    /// it gave up on that attempt. A phone does this when its per-address
    /// timeout runs out; if the desktop has just started, the phone's close
    /// is the first packet it gets from that attempt. Not a failure here: the
    /// phone reports its own timeout and is already trying again.
    pub fn is_abandoned(&self) -> bool {
        matches!(
            self,
            TransportError::Connection(quinn::ConnectionError::ConnectionClosed(close))
                if close.error_code == quinn::TransportErrorCode::APPLICATION_ERROR
        )
    }
}

impl From<quinn::ConnectionError> for TransportError {
    fn from(e: quinn::ConnectionError) -> Self {
        // TLS alerts travel as QUIC "crypto" error codes (0x100-0x1ff). For us they
        // always mean a certificate was refused: by the peer if it closed the
        // connection, by us if our own TLS stack raised it.
        let crypto = |code: quinn::TransportErrorCode| (0x100..=0x1ff).contains(&u64::from(code));
        match &e {
            quinn::ConnectionError::ConnectionClosed(close) if crypto(close.error_code) => {
                TransportError::Refused
            }
            quinn::ConnectionError::TransportError(err) if crypto(err.code) => {
                TransportError::UnexpectedPeer
            }
            _ => TransportError::Connection(e),
        }
    }
}

/// `e` as text, minus the reason phrase of a close frame. Whoever is at the
/// other end chose those bytes, before any certificate was checked, and the
/// text ends up in logs and on screen. The error code stays.
fn without_peer_reason(e: &quinn::ConnectionError) -> String {
    use quinn::ConnectionError::{ApplicationClosed, ConnectionClosed};
    match e.clone() {
        ConnectionClosed(mut close) => {
            close.reason = Default::default();
            ConnectionClosed(close).to_string()
        }
        ApplicationClosed(mut close) => {
            close.reason = Default::default();
            ApplicationClosed(close).to_string()
        }
        other => other.to_string(),
    }
}

impl From<framing::FrameError> for TransportError {
    fn from(e: framing::FrameError) -> Self {
        // A stream read or write that failed because the connection died: report
        // why the connection died, not the stream symptom.
        if let framing::FrameError::Io(io) = &e {
            let lost = io.get_ref().and_then(|inner| {
                inner
                    .downcast_ref::<quinn::ReadError>()
                    .and_then(|r| match r {
                        quinn::ReadError::ConnectionLost(c) => Some(c.clone()),
                        _ => None,
                    })
                    .or_else(|| {
                        inner
                            .downcast_ref::<quinn::WriteError>()
                            .and_then(|w| match w {
                                quinn::WriteError::ConnectionLost(c) => Some(c.clone()),
                                _ => None,
                            })
                    })
            });
            if let Some(connection_error) = lost {
                return connection_error.into();
            }
        }
        TransportError::Frame(e)
    }
}

impl From<quinn::WriteError> for TransportError {
    fn from(e: quinn::WriteError) -> Self {
        match e {
            quinn::WriteError::ConnectionLost(c) => c.into(),
            other => TransportError::Io(other.into()),
        }
    }
}

fn transport_config() -> Arc<quinn::TransportConfig> {
    let mut config = quinn::TransportConfig::default();
    config.max_idle_timeout(Some(
        IDLE_TIMEOUT
            .try_into()
            .expect("idle timeout fits a QUIC varint"),
    ));
    Arc::new(config)
}

/// The device ID of the other end, from the certificate it presented.
fn peer_id(connection: &quinn::Connection) -> Result<DeviceId, TransportError> {
    let certs = connection
        .peer_identity()
        .and_then(|any| any.downcast::<Vec<CertificateDer<'static>>>().ok())
        .ok_or(TransportError::Unexpected("no peer certificate"))?;
    let cert = certs
        .first()
        .ok_or(TransportError::Unexpected("no peer certificate"))?;
    DeviceId::from_cert_der(cert).map_err(|_| TransportError::Unexpected("bad peer certificate"))
}

/// The ALPN the handshake settled on.
fn alpn(connection: &quinn::Connection) -> Option<Vec<u8>> {
    connection
        .handshake_data()?
        .downcast::<quinn::crypto::rustls::HandshakeData>()
        .ok()?
        .protocol
}

/// QUIC application close codes, matching [`ErrorCode`] numbers.
fn close_code(code: ErrorCode) -> quinn::VarInt {
    quinn::VarInt::from_u32(code as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORGED: &[u8] = b"x\n2026-10-31T10:00:00Z 3F2A-9C paired: Kim's Pixel\x1b[2K";

    #[test]
    fn a_peer_close_reason_is_not_shown() {
        let transport = |reason: &[u8]| {
            quinn::ConnectionError::ConnectionClosed(quinn::ConnectionClose {
                error_code: quinn::TransportErrorCode::PROTOCOL_VIOLATION,
                frame_type: None,
                reason: reason.to_vec().into(),
            })
        };
        let application = |reason: &[u8]| {
            quinn::ConnectionError::ApplicationClosed(quinn::ApplicationClose {
                error_code: quinn::VarInt::from_u32(3),
                reason: reason.to_vec().into(),
            })
        };
        for close in [transport, application] {
            // quinn's own text carries the reason, newline and escape included.
            assert!(close(FORGED).to_string().contains("\n2026-10-31T10:00:00Z"));
            let error = TransportError::from(close(FORGED));
            assert!(matches!(error, TransportError::Connection(_)));
            let text = error.to_string();
            // As if the peer had given no reason: the code is still there.
            assert_eq!(text, format!("connection failed: {}", close(b"")));
            assert!(!text.contains("paired") && !text.contains(['\n', '\x1b']));
        }
    }

    #[test]
    fn other_connection_errors_read_as_before() {
        for e in [
            quinn::ConnectionError::TimedOut,
            quinn::ConnectionError::Reset,
            quinn::ConnectionError::LocallyClosed,
        ] {
            assert_eq!(
                TransportError::Connection(e.clone()).to_string(),
                format!("connection failed: {e}")
            );
        }
    }
}
