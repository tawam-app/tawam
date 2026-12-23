//! The phone side: dials desktops, pairs by QR invite or code, reconnects to
//! paired desktops. The phone always dials (docs/protocol.md, "Roles").

use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use quinn::crypto::rustls::QuicClientConfig;

use super::session::{Session, exchange_hello, recv_known, send_body};
use super::tls::{ServerPin, client_config};
use super::{HANDSHAKE_TIMEOUT, SERVER_NAME, TransportError, peer_id, transport_config};
use crate::Platform;
use crate::discovery::candidate_addrs;
use crate::identity::{DeviceId, DeviceIdentity};
use crate::pairing::PairingError;
use crate::pairing::code::{CodeExchange, CodeRole, PairingCode};
use crate::pairing::invite::PairingInvite;
use crate::protocol::v1::{PairCodeConfirm, PairCodeStart, PairRequest, Unpair};
use crate::protocol::{Body, LocalInfo};
use crate::trust::{TrustStore, TrustedPeer};

/// How long to try each address in an invite before moving to the next.
const PER_ADDRESS_TIMEOUT: Duration = Duration::from_secs(4);

pub struct Phone {
    endpoint: quinn::Endpoint,
    identity: DeviceIdentity,
    local: LocalInfo,
    trust: Mutex<TrustStore>,
}

impl Phone {
    pub fn new(
        identity: DeviceIdentity,
        trust: TrustStore,
        local: LocalInfo,
    ) -> Result<Self, TransportError> {
        // Dual-stack socket reaches IPv4 and IPv6 desktops; fall back to IPv4-only
        // on systems without IPv6.
        let endpoint = quinn::Endpoint::client("[::]:0".parse().expect("valid address"))
            .or_else(|_| quinn::Endpoint::client("0.0.0.0:0".parse().expect("valid address")))?;
        Ok(Self {
            endpoint,
            identity,
            local,
            trust: Mutex::new(trust),
        })
    }

    /// Binds a fresh UDP socket and hands it to the QUIC endpoint. iOS can
    /// close the socket while the app is suspended; the next dial would then
    /// fail until this runs. Android keeps its socket and never calls this.
    pub fn rebind(&self) -> Result<(), TransportError> {
        let socket = client_socket()?;
        self.endpoint.rebind(socket)?;
        Ok(())
    }

    pub fn id(&self) -> DeviceId {
        self.identity.id()
    }

    /// What this phone says about itself in `Hello`.
    pub fn local(&self) -> &LocalInfo {
        &self.local
    }

    pub fn trusted_peers(&self) -> Vec<TrustedPeer> {
        self.trust().peers().to_vec()
    }

    /// Pairs with the desktop whose QR code was scanned. The desktop is pinned to
    /// the ID in the code, so a look-alike on the network can't answer.
    pub async fn pair_with_invite(
        &self,
        invite: &PairingInvite,
    ) -> Result<(TrustedPeer, Session), TransportError> {
        let pin = ServerPin::Device(invite.desktop_id);
        let mut last_error = TransportError::Unreachable;
        for host in &invite.hosts {
            let addr = SocketAddr::new(*host, invite.port);
            match tokio::time::timeout(PER_ADDRESS_TIMEOUT, self.dial(addr, pin)).await {
                Ok(Ok(connection)) => {
                    return tokio::time::timeout(
                        HANDSHAKE_TIMEOUT,
                        self.finish_invite(connection, invite),
                    )
                    .await
                    .map_err(|_| TransportError::Timeout)?;
                }
                Ok(Err(e)) => last_error = e,
                Err(_) => last_error = TransportError::Timeout,
            }
        }
        Err(last_error)
    }

    async fn finish_invite(
        &self,
        connection: quinn::Connection,
        invite: &PairingInvite,
    ) -> Result<(TrustedPeer, Session), TransportError> {
        let desktop = peer_id(&connection)?;
        let (mut send, mut recv) = connection.open_bi().await?;
        let hello = exchange_hello(&connection, &mut send, &mut recv, &self.local, true).await?;
        let proof = invite.secret.proof(&self.id(), &desktop).to_vec();
        send_body(&mut send, 0, None, Body::PairRequest(PairRequest { proof })).await?;
        expect_pair_result(&mut recv).await?;
        let session = Session::new(connection, (send, recv), desktop, hello);
        let peer = self.remember(desktop, &session)?;
        Ok((peer, session))
    }

    /// Pairs by the 6-digit code shown on the desktop at `addr`.
    pub async fn pair_with_code(
        &self,
        addr: SocketAddr,
        code: &PairingCode,
    ) -> Result<(TrustedPeer, Session), TransportError> {
        self.pair_with_code_at(&[addr], code).await
    }

    /// Pairs by code with a desktop that may answer at any of `addrs` (e.g.
    /// what mDNS found), trying them in order. Only failing to *connect* moves
    /// on to the next address; once a desktop answers, its answer is final.
    pub async fn pair_with_code_at(
        &self,
        addrs: &[SocketAddr],
        code: &PairingCode,
    ) -> Result<(TrustedPeer, Session), TransportError> {
        let mut last_error = TransportError::Unreachable;
        for &addr in addrs {
            let dial = self.dial(addr, ServerPin::AnyForCodePairing);
            match tokio::time::timeout(PER_ADDRESS_TIMEOUT, dial).await {
                Ok(Ok(connection)) => {
                    return tokio::time::timeout(
                        HANDSHAKE_TIMEOUT,
                        self.finish_code(connection, code),
                    )
                    .await
                    .map_err(|_| TransportError::Timeout)?;
                }
                Ok(Err(e)) => last_error = e,
                Err(_) => last_error = TransportError::Timeout,
            }
        }
        Err(last_error)
    }

    async fn finish_code(
        &self,
        connection: quinn::Connection,
        code: &PairingCode,
    ) -> Result<(TrustedPeer, Session), TransportError> {
        let desktop = peer_id(&connection)?;
        let (mut send, mut recv) = connection.open_bi().await?;
        let hello = exchange_hello(&connection, &mut send, &mut recv, &self.local, true).await?;

        let (exchange, spake_msg) = CodeExchange::start(CodeRole::Phone, code, desktop, self.id());
        send_body(
            &mut send,
            0,
            None,
            Body::PairCodeStart(PairCodeStart { spake_msg }),
        )
        .await?;
        let desktop_message = match recv_known(&mut recv).await?.body {
            Some(Body::PairCodeReply(reply)) => reply.spake_msg,
            _ => return Err(TransportError::Unexpected("expected PairCodeReply")),
        };
        let key = exchange.finish(&desktop_message)?;
        let tag = key.confirmation().to_vec();
        send_body(
            &mut send,
            0,
            None,
            Body::PairCodeConfirm(PairCodeConfirm { tag }),
        )
        .await?;
        // A wrong code makes the desktop answer with Error here (→ Remote).
        match recv_known(&mut recv).await?.body {
            Some(Body::PairCodeConfirm(confirm)) if key.verify_peer(&confirm.tag) => {}
            Some(Body::PairCodeConfirm(_)) => return Err(PairingError::BadProof.into()),
            _ => return Err(TransportError::Unexpected("expected PairCodeConfirm")),
        }
        expect_pair_result(&mut recv).await?;
        let session = Session::new(connection, (send, recv), desktop, hello);
        let peer = self.remember(desktop, &session)?;
        Ok((peer, session))
    }

    /// Reconnects to a paired desktop, trying addresses best first (see
    /// [`candidate_addrs`]): the last one that worked, then `manual`, then
    /// `discovered`. A different device at an address is skipped, and so is a
    /// refusal: it can come from whoever answers there, before the desktop
    /// has proven who it is, so the desktop may still be at another address.
    /// `Refused` only if no address connected and one of them refused.
    pub async fn reconnect(
        &self,
        desktop: DeviceId,
        manual: &[SocketAddr],
        discovered: &[SocketAddr],
    ) -> Result<Session, TransportError> {
        let last = self.last_addr(&desktop);
        let mut last_error = TransportError::Unreachable;
        let mut refused = false;
        for addr in candidate_addrs(last, manual, discovered) {
            match tokio::time::timeout(PER_ADDRESS_TIMEOUT, self.connect(addr, desktop)).await {
                Ok(Ok(session)) => return Ok(session),
                Ok(Err(TransportError::NotPaired)) => return Err(TransportError::NotPaired),
                Ok(Err(TransportError::Refused)) => refused = true,
                Ok(Err(e)) => last_error = e,
                Err(_) => last_error = TransportError::Timeout,
            }
        }
        Err(if refused {
            TransportError::Refused
        } else {
            last_error
        })
    }

    /// Connects to a paired desktop at one address.
    pub async fn connect(
        &self,
        addr: SocketAddr,
        desktop: DeviceId,
    ) -> Result<Session, TransportError> {
        if !self.trust().is_trusted(&desktop) {
            return Err(TransportError::NotPaired);
        }
        tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            let connection = self.dial(addr, ServerPin::Device(desktop)).await?;
            let (mut send, mut recv) = connection.open_bi().await?;
            let hello =
                exchange_hello(&connection, &mut send, &mut recv, &self.local, true).await?;
            let session = Session::new(connection, (send, recv), desktop, hello);
            self.trust()
                .set_last_addr(&desktop, session.connection().remote_address())?;
            Ok(session)
        })
        .await
        .map_err(|_| TransportError::Timeout)?
    }

    /// Unpairs: tells the desktop (if the session is live) and forgets it here.
    pub async fn unpair(&self, mut session: Session) -> Result<(), TransportError> {
        let desktop = session.peer();
        let _ = session.send(Body::Unpair(Unpair {})).await;
        session.close().await;
        self.forget(&desktop)?;
        Ok(())
    }

    /// The address `desktop` was last reached at.
    pub fn last_addr(&self, desktop: &DeviceId) -> Option<SocketAddr> {
        self.trust().get(desktop).and_then(|p| p.last_addr)
    }

    pub fn forget(&self, desktop: &DeviceId) -> Result<bool, TransportError> {
        Ok(self.trust().remove(desktop)?)
    }

    async fn dial(
        &self,
        addr: SocketAddr,
        pin: ServerPin,
    ) -> Result<quinn::Connection, TransportError> {
        let tls = client_config(&self.identity, pin)?;
        let quic = QuicClientConfig::try_from(tls)
            .map_err(|e| TransportError::QuicConfig(e.to_string()))?;
        let mut config = quinn::ClientConfig::new(Arc::new(quic));
        config.transport_config(transport_config());
        Ok(self
            .endpoint
            .connect_with(config, addr, SERVER_NAME)?
            .await?)
    }

    /// The user chose this desktop (scanned its code or typed its code), so it's
    /// trusted right away on the phone side.
    fn remember(
        &self,
        desktop: DeviceId,
        session: &Session,
    ) -> Result<TrustedPeer, TransportError> {
        let hello = session.peer_hello();
        let name = if hello.device_name.trim().is_empty() {
            "Unnamed device".to_string()
        } else {
            hello.device_name.chars().take(64).collect()
        };
        let platform = Platform::try_from(hello.platform()).unwrap_or(Platform::Linux);
        let mut peer = TrustedPeer::new(desktop, name, platform);
        peer.confirmed = true;
        peer.last_addr = Some(session.connection().remote_address());
        self.trust().add(peer.clone())?;
        Ok(peer)
    }

    fn trust(&self) -> std::sync::MutexGuard<'_, TrustStore> {
        self.trust.lock().expect("phone trust lock poisoned")
    }
}

/// Dual-stack client socket, IPv4-only if the system has no IPv6.
fn client_socket() -> Result<UdpSocket, TransportError> {
    UdpSocket::bind("[::]:0")
        .or_else(|_| UdpSocket::bind("0.0.0.0:0"))
        .map_err(Into::into)
}

async fn expect_pair_result(recv: &mut quinn::RecvStream) -> Result<(), TransportError> {
    match recv_known(recv).await?.body {
        Some(Body::PairResult(result)) if result.ok => Ok(()),
        Some(Body::PairResult(_)) => Err(PairingError::BadProof.into()),
        _ => Err(TransportError::Unexpected("expected PairResult")),
    }
}
