//! The desktop side: listens for phones, pairs new ones, accepts known ones.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use quinn::crypto::rustls::QuicServerConfig;

use super::grants::{Claim, GrantRefused, HelperGrants, HelperLimits};
use super::media_helper::{self, HelperConnection};
use super::session::{Session, exchange_hello, fail, recv_known, send_body};
use super::tls::{PeerPolicy, server_config};
use super::{
    ALPN, HANDSHAKE_TIMEOUT, MEDIA_ALPN, TransportError, alpn, close_code, peer_id,
    transport_config,
};
use crate::Platform;
use crate::identity::{DeviceId, DeviceIdentity};
use crate::pairing::PairingError;
use crate::pairing::code::{CodeWindow, PairingCode};
use crate::pairing::invite::PairingInvite;
use crate::pairing::window::PairingWindow;
use crate::protocol::v1::{MediaKind, PairCodeConfirm, PairCodeReply, PairResult};
use crate::protocol::{Body, ErrorCode, Hello, LocalInfo};
use crate::trust::{TrustStore, TrustedPeer};

/// Longest peer name we store; longer names are cut.
const MAX_PEER_NAME: usize = 64;

struct DesktopState {
    identity: DeviceIdentity,
    local: LocalInfo,
    trust: Mutex<TrustStore>,
    pairing: Mutex<Option<PairingWindow>>,
    code: Mutex<Option<CodeWindow>>,
    /// Helper connections' grants. Never held while locking the others.
    grants: Mutex<HelperGrants>,
}

impl fmt::Debug for DesktopState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DesktopState")
            .field("id", &self.identity.id())
            .finish_non_exhaustive()
    }
}

impl DesktopState {
    /// Ends the pairing session: neither the QR secret nor the code pairs a
    /// phone any more, and unknown phones are refused at the handshake again.
    fn close_pairing(&self) {
        *lock(&self.pairing) = None;
        *lock(&self.code) = None;
    }
}

impl PeerPolicy for DesktopState {
    /// Paired phones (confirmed or not) may connect; unknown ones only while a
    /// pairing window is open; and a helper's key while its grant waits. The
    /// ALPN, known only after the handshake, decides what each may do.
    fn allow(&self, peer: &DeviceId) -> bool {
        let now = Instant::now();
        lock(&self.trust).get(peer).is_some()
            || lock(&self.pairing).as_ref().is_some_and(|w| w.is_open(now))
            || lock(&self.code).as_ref().is_some_and(|w| w.is_open(now))
            || lock(&self.grants).waiting(peer, now)
    }
}

impl DesktopState {
    /// Claims `helper`'s grant for `connection`, if it has one waiting, its
    /// key still isn't a paired device's, and its phone is still confirmed.
    fn claim_helper(&self, helper: &DeviceId, connection: &quinn::Connection) -> Option<Claim> {
        if lock(&self.trust).get(helper).is_some() {
            return None;
        }
        let claim = lock(&self.grants).claim(helper, connection.clone(), Instant::now())?;
        if !lock(&self.trust).is_trusted(&claim.owner) {
            lock(&self.grants).end(&claim.owner, &claim.session_id);
            return None;
        }
        Some(claim)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().expect("desktop state lock poisoned")
}

/// The desktop's QUIC listener.
pub struct Desktop {
    endpoint: quinn::Endpoint,
    state: Arc<DesktopState>,
}

/// A phone that finished connecting.
#[derive(Debug)]
pub enum Accepted {
    /// A phone paired earlier. Exchange data only if `confirmed`.
    Known { session: Session, confirmed: bool },
    /// A phone that just paired. It's in the trust store, unconfirmed: ask the
    /// user to confirm its name and short ID (`TrustedPeer::id.short()`).
    Paired { session: Session, peer: TrustedPeer },
    /// A helper connection (`tawam-media/1`) on a grant it just claimed: for
    /// the screen session only, never a phone's link.
    Helper(HelperConnection),
}

impl Desktop {
    pub fn bind(
        identity: DeviceIdentity,
        trust: TrustStore,
        local: LocalInfo,
        addr: SocketAddr,
    ) -> Result<Self, TransportError> {
        let state = Arc::new(DesktopState {
            identity,
            local,
            trust: Mutex::new(trust),
            pairing: Mutex::new(None),
            code: Mutex::new(None),
            grants: Mutex::new(HelperGrants::default()),
        });
        let tls = server_config(&state.identity, state.clone())?;
        let quic = QuicServerConfig::try_from(tls)
            .map_err(|e| TransportError::QuicConfig(e.to_string()))?;
        let mut config = quinn::ServerConfig::with_crypto(Arc::new(quic));
        config.transport_config(transport_config());
        let runtime =
            quinn::default_runtime().ok_or_else(|| std::io::Error::other("no async runtime"))?;
        let endpoint = quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            Some(config),
            dual_stack_socket(addr)?,
            runtime,
        )?;
        Ok(Self { endpoint, state })
    }

    pub fn id(&self) -> DeviceId {
        self.state.identity.id()
    }

    /// What this desktop says about itself in `Hello`.
    pub fn local(&self) -> &LocalInfo {
        &self.state.local
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    /// Opens a 2-minute QR pairing window. `hosts` are this machine's LAN
    /// addresses, in the order the phone should try them.
    pub fn open_pairing(&self, hosts: Vec<IpAddr>) -> Result<PairingInvite, TransportError> {
        let port = self.local_addr()?.port();
        let (window, invite) = PairingWindow::open(
            self.id(),
            hosts,
            port,
            self.state.local.name.clone(),
            Instant::now(),
        );
        *lock(&self.state.pairing) = Some(window);
        Ok(invite)
    }

    /// Opens a 2-minute code pairing window; returns the code to show.
    pub fn open_code_pairing(&self) -> PairingCode {
        let window = CodeWindow::open(Instant::now());
        let code = window.code().clone();
        *lock(&self.state.code) = Some(window);
        code
    }

    /// Closes both pairing windows (QR and code) before their 2 minutes are up,
    /// e.g. when the user cancels: the shown code and QR secret stop working.
    pub fn close_pairing(&self) {
        self.state.close_pairing();
    }

    pub fn trusted_peers(&self) -> Vec<TrustedPeer> {
        lock(&self.state.trust).peers().to_vec()
    }

    /// Whether a phone is paired and confirmed, so data may flow to and from it.
    pub fn is_confirmed(&self, peer: &DeviceId) -> bool {
        lock(&self.state.trust).is_trusted(peer)
    }

    /// The user confirmed a newly paired phone.
    pub fn confirm(&self, peer: &DeviceId) -> Result<bool, TransportError> {
        Ok(lock(&self.state.trust).confirm(peer)?)
    }

    /// Gives a phone the name the user chose, cut to the longest we store.
    /// Returns false if the phone is unknown.
    pub fn rename(&self, peer: &DeviceId, name: &str) -> Result<bool, TransportError> {
        let name = name.trim().chars().take(MAX_PEER_NAME).collect();
        Ok(lock(&self.state.trust).rename(peer, name)?)
    }

    /// Forgets a phone; its next connection is refused during the handshake,
    /// and its helpers' grants end.
    pub fn forget(&self, peer: &DeviceId) -> Result<bool, TransportError> {
        let removed = lock(&self.state.trust).remove(peer);
        lock(&self.state.grants).forget_owner(peer);
        Ok(removed?)
    }

    /// This desktop asked `owner` for media session `session_id` (sent its
    /// `MediaStart`). Only a screen session asked for can get a helper.
    pub fn media_asked(&self, owner: &DeviceId, session_id: &[u8], kind: MediaKind) {
        lock(&self.state.grants).asked(*owner, session_id.to_vec(), kind, Instant::now());
    }

    /// Lets the helper key `helper_id` connect for `owner`'s screen session
    /// `session_id` (the phone's `MediaHelper`). Returns how long it has.
    pub fn grant_helper(
        &self,
        owner: &DeviceId,
        session_id: &[u8],
        helper_id: &[u8],
    ) -> Result<std::time::Duration, GrantRefused> {
        let (confirmed, helper_trusted) = {
            let trust = lock(&self.state.trust);
            let helper = DeviceId::from_bytes(helper_id).ok();
            (
                trust.is_trusted(owner),
                helper.is_some_and(|h| trust.get(&h).is_some()),
            )
        };
        lock(&self.state.grants).grant(
            *owner,
            confirmed,
            session_id,
            helper_id,
            |_| helper_trusted,
            Instant::now(),
        )
    }

    /// `owner`'s media session `session_id` is over: its grant ends, and its
    /// helper's connection closes.
    pub fn end_media_session(&self, owner: &DeviceId, session_id: &[u8]) {
        lock(&self.state.grants).end(owner, session_id);
    }

    /// Shorter grant limits, for tests.
    pub fn set_helper_limits(&self, limits: HelperLimits) {
        lock(&self.state.grants).set_limits(limits);
    }

    /// Waits for the next phone. `None` once the listener is closed. Call
    /// [`IncomingConnection::establish`] on a separate task, so one slow phone
    /// can't hold up the others.
    pub async fn accept(&self) -> Option<IncomingConnection> {
        let incoming = self.endpoint.accept().await?;
        Some(IncomingConnection {
            incoming,
            state: self.state.clone(),
        })
    }

    pub fn close(&self) {
        lock(&self.state.grants).clear();
        self.endpoint
            .close(quinn::VarInt::from_u32(0), b"shutting down");
    }
}

pub struct IncomingConnection {
    incoming: quinn::Incoming,
    state: Arc<DesktopState>,
}

impl IncomingConnection {
    /// Where the attempt comes from (as the packets say; not checked).
    pub fn remote_address(&self) -> SocketAddr {
        self.incoming.remote_address()
    }

    /// Finishes TLS, `Hello`, and pairing if the phone is new.
    pub async fn establish(self) -> Result<Accepted, TransportError> {
        tokio::time::timeout(HANDSHAKE_TIMEOUT, self.run())
            .await
            .map_err(|_| TransportError::Timeout)?
    }

    async fn run(self) -> Result<Accepted, TransportError> {
        let state = self.state;
        // TLS runs here; PeerPolicy has already refused unknown phones outside pairing.
        let connection = self.incoming.await?;
        let peer = peer_id(&connection)?;
        let refuse = |connection: &quinn::Connection| {
            connection.close(close_code(ErrorCode::UnknownPeer), b"not paired");
            TransportError::NotPaired
        };
        match alpn(&connection).as_deref() {
            Some(ALPN) => {}
            // Only a live grant for this exact key, whatever else is open.
            Some(MEDIA_ALPN) => {
                let Some(claim) = state.claim_helper(&peer, &connection) else {
                    return Err(refuse(&connection));
                };
                let helper = media_helper::admit(connection, peer, claim).await?;
                return Ok(Accepted::Helper(helper));
            }
            _ => return Err(refuse(&connection)),
        }
        // A helper's key is never a phone, even while pairing is open.
        let paired = lock(&state.trust).get(&peer).is_some();
        if !paired && lock(&state.grants).is_helper(&peer) {
            return Err(refuse(&connection));
        }
        let (mut send, mut recv) = connection.accept_bi().await?;
        let hello = exchange_hello(&connection, &mut send, &mut recv, &state.local, false).await?;

        let known = lock(&state.trust).get(&peer).map(|p| p.confirmed);
        if let Some(confirmed) = known {
            let session = Session::new(connection, (send, recv), peer, hello);
            return Ok(Accepted::Known { session, confirmed });
        }

        let request = recv_known(&mut recv).await?;
        let paired = match request.body {
            Some(Body::PairRequest(request)) => {
                // Named guard, dropped at the end of this block: never held across an await.
                let mut pairing = lock(&state.pairing);
                match pairing.as_mut() {
                    Some(window) => window.accept(&peer, &request.proof, Instant::now()),
                    None => Err(PairingError::Expired),
                }
            }
            Some(Body::PairCodeStart(start)) => {
                pair_with_code(&state, &mut send, &mut recv, peer, start.spake_msg).await
            }
            _ => {
                fail(&mut send, &connection, ErrorCode::UnknownPeer, "not paired").await;
                return Err(TransportError::NotPaired);
            }
        };
        if let Err(e) = paired {
            let code = match e {
                PairingError::RateLimited => ErrorCode::PairingRateLimited,
                _ => ErrorCode::PairingFailed,
            };
            fail(&mut send, &connection, code, "pairing failed").await;
            return Err(e.into());
        }
        // One pairing uses up the whole session: the other method's code or QR
        // secret must not pair a second phone.
        state.close_pairing();

        let trusted = TrustedPeer::new(peer, peer_name(&hello), peer_platform(&hello));
        lock(&state.trust).add(trusted.clone())?;
        send_body(
            &mut send,
            0,
            None,
            Body::PairResult(PairResult { ok: true }),
        )
        .await?;
        let session = Session::new(connection, (send, recv), peer, hello);
        Ok(Accepted::Paired {
            session,
            peer: trusted,
        })
    }
}

/// Desktop half of code pairing: answer the phone's SPAKE2 message, check its
/// confirmation tag (each wrong one costs an attempt), then send ours.
async fn pair_with_code(
    state: &DesktopState,
    send: &mut quinn::SendStream,
    recv: &mut quinn::RecvStream,
    peer: DeviceId,
    phone_message: Vec<u8>,
) -> Result<(), PairingError> {
    let started = match lock(&state.code).as_ref() {
        Some(window) => window.start(state.identity.id(), peer, Instant::now()),
        None => Err(PairingError::Expired),
    };
    let (exchange, our_message) = started?;
    let io = |_| PairingError::Malformed;
    send_body(
        send,
        0,
        None,
        Body::PairCodeReply(PairCodeReply {
            spake_msg: our_message,
        }),
    )
    .await
    .map_err(io)?;
    let key = exchange.finish(&phone_message)?;

    let phone_tag = match recv_known(recv).await.map_err(io)?.body {
        Some(Body::PairCodeConfirm(confirm)) => confirm.tag,
        _ => return Err(PairingError::Malformed),
    };
    let confirmed = match lock(&state.code).as_mut() {
        Some(window) => window.confirm(&key, &phone_tag, Instant::now()),
        None => Err(PairingError::Expired),
    };
    confirmed?;
    let tag = key.confirmation().to_vec();
    send_body(
        send,
        0,
        None,
        Body::PairCodeConfirm(PairCodeConfirm { tag }),
    )
    .await
    .map_err(io)?;
    Ok(())
}

fn peer_name(hello: &Hello) -> String {
    let name: String = hello.device_name.chars().take(MAX_PEER_NAME).collect();
    if name.trim().is_empty() {
        "Unnamed device".to_string()
    } else {
        name
    }
}

fn peer_platform(hello: &Hello) -> Platform {
    Platform::try_from(hello.platform()).unwrap_or(Platform::Android)
}

/// A UDP socket on `addr`. An IPv6 wildcard takes IPv4 too: Linux does that
/// by default, Windows and the BSDs don't (`IPV6_V6ONLY` is on there), and
/// phones mostly reach desktops over IPv4.
fn dual_stack_socket(addr: SocketAddr) -> std::io::Result<std::net::UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    if addr.is_ipv6() {
        socket.set_only_v6(false)?;
    }
    socket.bind(&addr.into())?;
    Ok(socket.into())
}
