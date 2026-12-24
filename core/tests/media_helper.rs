//! Helper connections (docs/protocol.md, "Helper connections"): a phone names
//! a key for one screen session, the desktop grants it, and the key connects
//! on `tawam-media/1` to send the screen. Everything else is refused: other
//! keys, late or second claims, the key on `tawam/1`, strangers while pairing
//! is open, and anything a helper may not send.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tawam_core::Platform;
use tawam_core::capabilities::{self, MIRROR_HELPER};
use tawam_core::files;
use tawam_core::identity::{DeviceId, DeviceIdentity};
use tawam_core::link::desktop::{DesktopEvent, DesktopHub};
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::link::{Heartbeat, LinkConfig};
use tawam_core::media::{self, FrameQueue};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::{Body, Envelope, ErrorCode, LocalInfo, v1};
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::framing;
use tawam_core::transport::grants::{GrantRefused, HelperLimits};
use tawam_core::transport::media_helper::{
    HelperConnection, HelperControl, HelperEnd, HelperEvent, HelperLink,
};
use tawam_core::transport::phone::Phone;
use tawam_core::transport::tls::{self, PeerPolicy, ServerPin};
use tawam_core::transport::{ALPN, TransportError};
use tawam_core::trust::TrustStore;
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;

mod common;
use common::{LOCALHOST, Proxy};

fn config() -> LinkConfig {
    LinkConfig {
        active: Heartbeat {
            ping_every: Duration::from_millis(50),
            dead_after: Duration::from_millis(400),
        },
        idle: Heartbeat {
            ping_every: Duration::from_millis(1500),
            dead_after: Duration::from_millis(6000),
        },
        max_backoff: Duration::from_millis(200),
    }
}

/// A phone that sends its screen over a helper, as an iPhone will.
fn helper_phone() -> LocalInfo {
    let mut info = LocalInfo::new("Test phone", Platform::Android);
    info.capabilities.push(MIRROR_HELPER.into());
    info
}

struct Pair {
    dir: TempDir,
    identity: (Vec<u8>, Vec<u8>),
    desktop: Arc<Desktop>,
    desktop_id: DeviceId,
    addr: SocketAddr,
    hub: Arc<DesktopHub>,
    events: UnboundedReceiver<DesktopEvent>,
    link: PhoneLink,
    phone_id: DeviceId,
}

impl Pair {
    async fn new() -> Self {
        Self::with(LocalInfo::new("Test desktop", Platform::Linux)).await
    }

    async fn with(desktop_info: LocalInfo) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let generated = DeviceIdentity::generate().unwrap();
        let identity = (generated.cert_der().to_vec(), generated.key_der().to_vec());
        let desktop = Arc::new(
            Desktop::bind(
                generated,
                TrustStore::open(dir.path().join("desktop.json")).unwrap(),
                desktop_info,
                SocketAddr::new(LOCALHOST, 0),
            )
            .unwrap(),
        );
        let desktop_id = desktop.id();
        let addr = desktop.local_addr().unwrap();
        let phone = Arc::new(
            Phone::new(
                DeviceIdentity::generate().unwrap(),
                TrustStore::open(dir.path().join("phone.json")).unwrap(),
                helper_phone(),
            )
            .unwrap(),
        );
        let phone_id = phone.id();
        let invite = desktop.open_pairing(vec![LOCALHOST]).unwrap();
        let (hub, mut events) = DesktopHub::spawn(
            desktop.clone(),
            config(),
            Outbox::open(dir.path().join("d-outbox")),
        );
        let (peer, session) = phone.pair_with_invite(&invite).await.unwrap();
        session.close().await;
        desktop.confirm(&phone_id).unwrap();
        desktop.close_pairing();
        let link = PhoneLink::spawn(
            phone,
            peer.id,
            config(),
            false,
            Outbox::open(dir.path().join("p-outbox")),
        );
        link.set_manual_addresses(vec![addr]);
        status_connected(&link).await;
        loop {
            if matches!(next(&mut events).await, DesktopEvent::Connected { .. }) {
                break;
            }
        }
        Self {
            dir,
            identity,
            desktop,
            desktop_id,
            addr,
            hub,
            events,
            link,
            phone_id,
        }
    }

    /// Asks the phone for its screen; the session's ID once it heard.
    async fn ask(&mut self) -> Vec<u8> {
        self.ask_for(v1::MediaKind::Screen).await
    }

    async fn ask_for(&mut self, kind: v1::MediaKind) -> Vec<u8> {
        let session_id = media::new_session_id();
        let mut start = v1::MediaStart {
            session_id: session_id.clone(),
            ..Default::default()
        };
        start.set_kind(kind);
        assert!(self.hub.send(&self.phone_id, Body::MediaStart(start)));
        loop {
            match self.phone_next().await {
                Body::MediaStart(start) => break assert_eq!(start.session_id, session_id),
                // Stops of sessions before.
                Body::MediaStop(_) => continue,
                other => panic!("not a start: {other:?}"),
            }
        }
        session_id
    }

    /// The phone names `helper` for `session_id`; what the desktop's
    /// grant says.
    async fn offer(
        &mut self,
        session_id: &[u8],
        helper: DeviceId,
    ) -> Result<Duration, GrantRefused> {
        let offer = v1::MediaHelper {
            session_id: session_id.to_vec(),
            helper_id: helper.as_bytes().to_vec(),
        };
        self.link.send(Body::MediaHelper(offer));
        let offer = loop {
            match next(&mut self.events).await {
                DesktopEvent::Message {
                    envelope:
                        Envelope {
                            body: Some(Body::MediaHelper(offer)),
                            ..
                        },
                    ..
                } => break offer,
                _ => continue,
            }
        };
        let granted = self.hub.grant_helper(&self.phone_id, &offer);
        if let Ok(ttl) = granted {
            match self.phone_next().await {
                Body::MediaHelperReady(ready) => {
                    assert_eq!(ready.session_id, session_id);
                    assert_eq!(u128::from(ready.connect_ttl_ms), ttl.as_millis());
                }
                other => panic!("not ready: {other:?}"),
            }
        }
        granted
    }

    /// A new screen session with a helper granted for it.
    async fn granted(&mut self) -> (Vec<u8>, DeviceIdentity) {
        let session_id = self.ask().await;
        let helper = DeviceIdentity::generate().unwrap();
        self.offer(&session_id, helper.id()).await.unwrap();
        (session_id, helper)
    }

    async fn connect(
        &self,
        helper: &DeviceIdentity,
        session_id: &[u8],
    ) -> Result<HelperLink, TransportError> {
        connect_to(helper, self.desktop_id, self.addr, session_id).await
    }

    /// The helper connection the desktop admitted.
    async fn admitted(&mut self) -> HelperConnection {
        loop {
            if let DesktopEvent::MediaHelper(helper) = next(&mut self.events).await {
                return helper;
            }
        }
    }

    /// No helper is admitted for a while.
    async fn none_admitted(&mut self) {
        let wait = tokio::time::timeout(Duration::from_millis(500), async {
            loop {
                if let Some(DesktopEvent::MediaHelper(helper)) = self.events.recv().await {
                    return helper;
                }
            }
        });
        if let Ok(helper) = wait.await {
            panic!("admitted: {helper:?}");
        }
    }

    /// The next media message the phone's app gets.
    async fn phone_next(&mut self) -> Body {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let envelope = self.link.recv().await.expect("link open");
                if let Some(
                    body @ (Body::MediaStart(_) | Body::MediaStop(_) | Body::MediaHelperReady(_)),
                ) = envelope.body
                {
                    return body;
                }
            }
        })
        .await
        .expect("a media message")
    }

    fn stop(&self, session_id: &[u8]) {
        let mut stop = v1::MediaStop {
            session_id: session_id.to_vec(),
            ..Default::default()
        };
        stop.set_reason(v1::MediaStopReason::User);
        self.hub.send(&self.phone_id, Body::MediaStop(stop));
    }
}

async fn connect_to(
    helper: &DeviceIdentity,
    desktop: DeviceId,
    addr: SocketAddr,
    session_id: &[u8],
) -> Result<HelperLink, TransportError> {
    let info = v1::MediaInfo {
        session_id: session_id.to_vec(),
        ..Default::default()
    };
    HelperLink::connect(helper, desktop, addr, info).await
}

async fn next(events: &mut UnboundedReceiver<DesktopEvent>) -> DesktopEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("desktop event within 5 s")
        .expect("hub running")
}

async fn status_connected(link: &PhoneLink) {
    let mut watch = link.watch_status();
    tokio::time::timeout(
        Duration::from_secs(5),
        watch.wait_for(|s| matches!(s, LinkStatus::Connected { .. })),
    )
    .await
    .expect("connected")
    .expect("link running");
}

/// The next event of a running helper connection.
async fn event(events: &mut tokio::sync::mpsc::Receiver<HelperEvent>) -> HelperEvent {
    tokio::time::timeout(Duration::from_secs(15), events.recv())
        .await
        .expect("helper event in time")
        .expect("an event before the end")
}

/// The connection's end, skipping what comes before it.
async fn ended(events: &mut tokio::sync::mpsc::Receiver<HelperEvent>) -> HelperEnd {
    loop {
        if let HelperEvent::Ended(end) = event(events).await {
            return end;
        }
    }
}

/// What the desktop sends the helper next.
async fn control(link: &HelperLink) -> Result<HelperControl, TransportError> {
    tokio::time::timeout(Duration::from_secs(5), link.recv())
        .await
        .expect("a control in time")
}

fn refused(result: Result<HelperLink, TransportError>) {
    match result {
        Ok(link) => panic!("let in: {link:?}"),
        Err(TransportError::Refused | TransportError::Tls(_)) => {}
        // A TLS alert can surface as the connection failing.
        Err(TransportError::Connection(_)) => {}
        Err(e) => panic!("not refused but {e}"),
    }
}

fn packet(data: &[u8], keyframe: bool, config: bool) -> v1::MediaPacket {
    v1::MediaPacket {
        keyframe,
        config,
        data: data.to_vec(),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_granted_helper_sends_the_screen_and_outlives_the_phones_link() {
    let mut pair = Pair::new().await;
    assert!(!pair.hub.refuses(&pair.phone_id, MIRROR_HELPER));
    let (session_id, helper) = pair.granted().await;
    let link = pair.connect(&helper, &session_id).await.unwrap();
    // Admitted: the desktop asks for a keyframe.
    match control(&link).await.unwrap() {
        HelperControl::Control(c) => assert!(c.request_keyframe),
        other => panic!("not admitted: {other:?}"),
    }
    let connection = pair.admitted().await;
    assert_eq!(connection.owner(), pair.phone_id);
    assert_eq!(connection.helper(), helper.id());
    assert_eq!(connection.session_id(), session_id);
    // The phone's own link is still there, and nothing else came of it.
    assert_eq!(pair.hub.connected(), vec![pair.phone_id]);
    let (controls, mut events) = connection.start();
    match event(&mut events).await {
        HelperEvent::Info(info) => assert_eq!(info.session_id, session_id),
        other => panic!("not the info: {other:?}"),
    }

    let queue = link.open_video(864, 1920).await.unwrap();
    queue.push(packet(b"\0\0\0\x01\x67sps", false, true));
    queue.push(packet(b"\0\0\0\x01\x65idr", true, false));
    let HelperEvent::Video(header, stream) = event(&mut events).await else {
        panic!("not the video");
    };
    assert_eq!((header.width, header.height), (864, 1920));
    assert_eq!(header.kind(), v1::MediaKind::Screen);
    let frames = Arc::new(FrameQueue::new(media::QUEUE_LIMIT));
    let receiving = frames.clone();
    tokio::spawn(async move { media::receive(stream, &receiving, || {}, |_| {}).await });
    let first = tokio::time::timeout(Duration::from_secs(5), frames.pop())
        .await
        .unwrap()
        .unwrap();
    assert!(first.config);

    // The phone's link drops: the helper goes on.
    pair.link.shutdown().await;
    loop {
        if let DesktopEvent::Disconnected { .. } = next(&mut pair.events).await {
            break;
        }
    }
    queue.push(packet(b"\0\0\0\x01\x41p", false, false));
    let mut got = Vec::new();
    while got.len() < 2 {
        let packet = tokio::time::timeout(Duration::from_secs(5), frames.pop())
            .await
            .unwrap()
            .unwrap();
        got.push(packet.data);
    }
    assert_eq!(got[1], b"\0\0\0\x01\x41p");
    // Keyframes and the like go to the helper.
    assert!(controls.control(v1::MediaControl {
        max_fps: 30,
        ..Default::default()
    }));
    match control(&link).await.unwrap() {
        HelperControl::Control(c) => {
            assert_eq!(c.max_fps, 30);
            assert_eq!(c.session_id, session_id);
        }
        other => panic!("not the control: {other:?}"),
    }
    // Sound too, once.
    let sound = link.open_sound().await.unwrap();
    sound.push(packet(&[0x11, 0x90], true, true));
    let HelperEvent::Sound(header, _sound_stream) = event(&mut events).await else {
        panic!("not the sound");
    };
    assert_eq!(header.kind(), v1::MediaKind::ScreenSound);

    // The desktop stops it: the helper hears why.
    controls.stop(v1::MediaStopReason::User);
    assert_eq!(
        control(&link).await.unwrap(),
        HelperControl::Stop(v1::MediaStopReason::User)
    );
    assert_eq!(ended(&mut events).await, HelperEnd::Ended);
    // A second connection on the spent grant is refused.
    drop(link);
    refused(connect_to(&helper, pair.desktop_id, pair.addr, &session_id).await);
}

#[tokio::test]
async fn the_helper_stopping_ends_it() {
    let mut pair = Pair::new().await;
    let (session_id, helper) = pair.granted().await;
    let link = pair.connect(&helper, &session_id).await.unwrap();
    let (_controls, mut events) = pair.admitted().await.start();
    link.stop(v1::MediaStopReason::Background).await;
    assert_eq!(
        ended(&mut events).await,
        HelperEnd::Stopped(v1::MediaStopReason::Background)
    );

    // Just hanging up ends it too.
    let (session_id, helper) = pair.granted().await;
    let link = pair.connect(&helper, &session_id).await.unwrap();
    let (_controls, mut events) = pair.admitted().await.start();
    drop(link);
    assert_eq!(ended(&mut events).await, HelperEnd::Closed);
}

#[tokio::test]
async fn only_the_granted_key_to_the_right_desktop_gets_in() {
    let mut pair = Pair::new().await;
    let (session_id, helper) = pair.granted().await;
    // A desktop it didn't expect: the helper hangs up.
    let other = DeviceIdentity::generate().unwrap().id();
    assert!(
        connect_to(&helper, other, pair.addr, &session_id)
            .await
            .is_err()
    );
    // Another key.
    let stranger = DeviceIdentity::generate().unwrap();
    refused(pair.connect(&stranger, &session_id).await);
    pair.none_admitted().await;
    // The grant is still there for the right one.
    let link = pair.connect(&helper, &session_id).await.unwrap();
    pair.admitted().await;
    drop(link);

    // A key nobody granted.
    let session_id = pair.ask().await;
    refused(
        pair.connect(&DeviceIdentity::generate().unwrap(), &session_id)
            .await,
    );
    pair.none_admitted().await;
}

#[tokio::test]
async fn a_grant_runs_out() {
    let mut pair = Pair::new().await;
    pair.desktop.set_helper_limits(HelperLimits {
        connect: Duration::from_millis(300),
        max: Duration::from_secs(2),
    });
    let (session_id, helper) = pair.granted().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    refused(pair.connect(&helper, &session_id).await);
    pair.none_admitted().await;

    // Connected, it ends at the most a session may last.
    pair.desktop.set_helper_limits(HelperLimits {
        connect: Duration::from_secs(5),
        max: Duration::from_millis(1500),
    });
    let (session_id, helper) = pair.granted().await;
    let link = pair.connect(&helper, &session_id).await.unwrap();
    let (_controls, mut events) = pair.admitted().await.start();
    assert_eq!(ended(&mut events).await, HelperEnd::Expired);
    // Admitted, then told it's over.
    assert!(matches!(
        control(&link).await,
        Ok(HelperControl::Control(_))
    ));
    assert!(matches!(
        control(&link).await,
        Ok(HelperControl::Stop(v1::MediaStopReason::User))
    ));
}

#[tokio::test]
async fn a_grant_is_claimed_once() {
    let mut pair = Pair::new().await;
    let (session_id, helper) = pair.granted().await;
    let (a, b) = tokio::join!(
        pair.connect(&helper, &session_id),
        pair.connect(&helper, &session_id)
    );
    assert!(a.is_ok() != b.is_ok(), "{a:?} {b:?}");
    pair.admitted().await;
    pair.none_admitted().await;
    // Again, after the first hung up.
    drop((a, b));
    refused(pair.connect(&helper, &session_id).await);
}

/// Connects with ALPN `tawam/1`; whether the desktop hung up on it at once
/// with `UNKNOWN_PEER` (or TLS refused it), rather than waiting for `Hello`.
async fn refused_on_main(identity: &DeviceIdentity, desktop: DeviceId, addr: SocketAddr) -> bool {
    let tls = tls::client_config(identity, ServerPin::Device(desktop)).unwrap();
    let quic = quinn::crypto::rustls::QuicClientConfig::try_from(tls).unwrap();
    let mut endpoint = quinn::Endpoint::client(SocketAddr::new(LOCALHOST, 0)).unwrap();
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(quic)));
    let Ok(connection) = endpoint.connect(addr, "tawam").unwrap().await else {
        return true;
    };
    match tokio::time::timeout(Duration::from_secs(3), connection.closed()).await {
        Ok(quinn::ConnectionError::ApplicationClosed(close)) => {
            close.error_code == quinn::VarInt::from_u32(ErrorCode::UnknownPeer as u32)
        }
        _ => false,
    }
}

#[tokio::test]
async fn a_helper_key_is_nobody_on_the_main_protocol() {
    let mut pair = Pair::new().await;
    let (session_id, helper) = pair.granted().await;
    assert!(refused_on_main(&helper, pair.desktop_id, pair.addr).await);
    // Not even to pair while pairing is open.
    let _code = pair.desktop.open_code_pairing();
    assert!(refused_on_main(&helper, pair.desktop_id, pair.addr).await);
    // A stranger, there, would be heard out.
    let stranger = DeviceIdentity::generate().unwrap();
    assert!(!refused_on_main(&stranger, pair.desktop_id, pair.addr).await);
    // A stranger on the helpers' protocol is not, pairing or not.
    refused(pair.connect(&stranger, &session_id).await);
    pair.none_admitted().await;
    // The helper's grant still stands.
    let link = pair.connect(&helper, &session_id).await.unwrap();
    pair.admitted().await;
    drop(link);
    assert!(!pair.desktop.is_confirmed(&helper.id()));
}

#[tokio::test]
async fn grants_only_for_a_screen_this_desktop_asked_for() {
    let mut pair = Pair::new().await;
    let helper = DeviceIdentity::generate().unwrap();
    // Never asked.
    assert_eq!(
        pair.offer(&media::new_session_id(), helper.id()).await,
        Err(GrantRefused::NotAsked)
    );
    // The camera has no helper.
    let camera = pair.ask_for(v1::MediaKind::Camera).await;
    assert_eq!(
        pair.offer(&camera, helper.id()).await,
        Err(GrantRefused::Camera)
    );
    // A paired device's own key.
    let session_id = pair.ask().await;
    assert_eq!(
        pair.offer(&session_id, pair.phone_id).await,
        Err(GrantRefused::BadHelper)
    );
    // One grant per session.
    pair.offer(&session_id, helper.id()).await.unwrap();
    assert_eq!(
        pair.offer(&session_id, DeviceIdentity::generate().unwrap().id())
            .await,
        Err(GrantRefused::AlreadyGranted)
    );
    // Its key, saying another session's ID, is cut off, and its grant spent.
    assert!(
        pair.connect(&helper, &media::new_session_id())
            .await
            .is_err()
    );
    pair.none_admitted().await;
    refused(pair.connect(&helper, &session_id).await);
}

#[tokio::test]
async fn stopping_and_unpairing_end_grants() {
    let mut pair = Pair::new().await;
    // Stopped before it connected.
    let (session_id, helper) = pair.granted().await;
    pair.stop(&session_id);
    refused(pair.connect(&helper, &session_id).await);
    // Stopped while it sends.
    let (session_id, helper) = pair.granted().await;
    let link = pair.connect(&helper, &session_id).await.unwrap();
    let (_controls, mut events) = pair.admitted().await.start();
    pair.stop(&session_id);
    assert_eq!(ended(&mut events).await, HelperEnd::Ended);
    assert!(matches!(
        control(&link).await,
        Ok(HelperControl::Control(_))
    ));
    assert!(control(&link).await.is_err());
    // The phone saying stop ends it as well.
    let (session_id, helper) = pair.granted().await;
    let mut stop = v1::MediaStop {
        session_id: session_id.clone(),
        ..Default::default()
    };
    stop.set_reason(v1::MediaStopReason::Background);
    pair.link.send(Body::MediaStop(stop));
    tokio::time::sleep(Duration::from_millis(300)).await;
    refused(pair.connect(&helper, &session_id).await);
    // A new session replaces the one waiting.
    let (session_id, helper) = pair.granted().await;
    pair.ask().await;
    refused(pair.connect(&helper, &session_id).await);

    // Unpaired while it sends.
    let (session_id, helper) = pair.granted().await;
    let link = pair.connect(&helper, &session_id).await.unwrap();
    let (_controls, mut events) = pair.admitted().await.start();
    pair.hub.unpair(&pair.phone_id);
    assert_eq!(ended(&mut events).await, HelperEnd::Ended);
    assert!(matches!(
        control(&link).await,
        Ok(HelperControl::Control(_))
    ));
    assert!(control(&link).await.is_err());
}

#[tokio::test]
async fn unpairing_ends_a_grant_not_yet_used() {
    let mut pair = Pair::new().await;
    let (session_id, helper) = pair.granted().await;
    pair.hub.unpair(&pair.phone_id);
    tokio::time::sleep(Duration::from_millis(200)).await;
    refused(pair.connect(&helper, &session_id).await);
}

#[tokio::test]
async fn a_restart_forgets_grants() {
    let mut pair = Pair::new().await;
    let (session_id, helper) = pair.granted().await;
    pair.desktop.close();
    drop(pair.hub);
    let desktop = Desktop::bind(
        DeviceIdentity::from_parts(pair.identity.0.clone(), pair.identity.1.clone()).unwrap(),
        TrustStore::open(pair.dir.path().join("desktop.json")).unwrap(),
        LocalInfo::new("Test desktop", Platform::Linux),
        SocketAddr::new(LOCALHOST, 0),
    )
    .unwrap();
    let addr = desktop.local_addr().unwrap();
    let (_hub, mut events) = DesktopHub::spawn(
        Arc::new(desktop),
        config(),
        Outbox::open(pair.dir.path().join("d-outbox-2")),
    );
    refused(connect_to(&helper, pair.desktop_id, addr, &session_id).await);
    let admitted = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            if let Some(DesktopEvent::MediaHelper(h)) = events.recv().await {
                return h;
            }
        }
    })
    .await;
    assert!(admitted.is_err());
}

/// Opens the control stream and says `MediaInfo`, as a helper does, on a
/// connection made by hand; returns once admitted.
async fn raw_helper(
    pair: &Pair,
    helper: &DeviceIdentity,
    session_id: &[u8],
) -> (quinn::Endpoint, quinn::Connection, quinn::SendStream) {
    let tls = tls::helper_client_config(helper, pair.desktop_id).unwrap();
    let quic = quinn::crypto::rustls::QuicClientConfig::try_from(tls).unwrap();
    let mut endpoint = quinn::Endpoint::client(SocketAddr::new(LOCALHOST, 0)).unwrap();
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(quic)));
    let connection = endpoint.connect(pair.addr, "tawam").unwrap().await.unwrap();
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    let info = v1::MediaInfo {
        session_id: session_id.to_vec(),
        ..Default::default()
    };
    write(&mut send, Body::MediaInfo(info)).await;
    let first: Option<Envelope> = framing::read_frame(&mut recv).await.unwrap();
    assert!(matches!(
        first.and_then(|e| e.body),
        Some(Body::MediaControl(_))
    ));
    // Keep reading, so the desktop's writes never block.
    tokio::spawn(async move {
        while let Ok(Some(_)) = framing::read_frame::<_, Envelope>(&mut recv).await {}
    });
    (endpoint, connection, send)
}

async fn write(send: &mut quinn::SendStream, body: Body) {
    let envelope = Envelope {
        body: Some(body),
        ..Default::default()
    };
    framing::write_frame(send, &envelope).await.unwrap();
}

async fn open_media(connection: &quinn::Connection, header: v1::BulkHeader) {
    let mut stream = connection.open_uni().await.unwrap();
    files::write_header(&mut stream, &header).await.unwrap();
}

fn media_header(session_id: &[u8], kind: v1::MediaKind, codec: v1::MediaCodec) -> v1::BulkHeader {
    let mut media = v1::MediaHeader {
        session_id: session_id.to_vec(),
        width: 10,
        height: 10,
        ..Default::default()
    };
    media.set_kind(kind);
    media.set_codec(codec);
    v1::BulkHeader {
        media: Some(media),
        ..Default::default()
    }
}

#[derive(Debug, Clone, Copy)]
enum Misdeed {
    Ping,
    Control,
    OtherInfo,
    OtherStop,
    SecondControlStream,
    CameraStream,
    WrongCodec,
    SoundAsH264,
    OtherSessionStream,
    FileStream,
    SecondVideo,
    ThirdStream,
}

#[tokio::test]
async fn a_helper_doing_what_it_may_not_is_cut_off() {
    use v1::MediaCodec::{Aac, H264};
    use v1::MediaKind::{Camera, Screen, ScreenSound};

    let mut pair = Pair::new().await;
    for misdeed in [
        Misdeed::Ping,
        Misdeed::Control,
        Misdeed::OtherInfo,
        Misdeed::OtherStop,
        Misdeed::SecondControlStream,
        Misdeed::CameraStream,
        Misdeed::WrongCodec,
        Misdeed::SoundAsH264,
        Misdeed::OtherSessionStream,
        Misdeed::FileStream,
        Misdeed::SecondVideo,
        Misdeed::ThirdStream,
    ] {
        let (session_id, helper) = pair.granted().await;
        let other = media::new_session_id();
        let (_endpoint, connection, mut send) = raw_helper(&pair, &helper, &session_id).await;
        let (_controls, mut events) = pair.admitted().await.start();
        let video = media_header(&session_id, Screen, H264);
        match misdeed {
            Misdeed::Ping => write(&mut send, Body::Ping(v1::Ping { nonce: 1 })).await,
            Misdeed::Control => {
                let control = v1::MediaControl {
                    session_id: session_id.clone(),
                    ..Default::default()
                };
                write(&mut send, Body::MediaControl(control)).await;
            }
            Misdeed::OtherInfo => {
                let info = v1::MediaInfo {
                    session_id: other,
                    ..Default::default()
                };
                write(&mut send, Body::MediaInfo(info)).await;
            }
            Misdeed::OtherStop => {
                let stop = v1::MediaStop {
                    session_id: other,
                    ..Default::default()
                };
                write(&mut send, Body::MediaStop(stop)).await;
            }
            Misdeed::SecondControlStream => {
                let (mut send, _recv) = connection.open_bi().await.unwrap();
                write(&mut send, Body::Ping(v1::Ping { nonce: 1 })).await;
            }
            Misdeed::CameraStream => {
                open_media(&connection, media_header(&session_id, Camera, H264)).await;
            }
            Misdeed::WrongCodec => {
                open_media(&connection, media_header(&session_id, Screen, Aac)).await;
            }
            Misdeed::SoundAsH264 => {
                open_media(&connection, media_header(&session_id, ScreenSound, H264)).await;
            }
            Misdeed::OtherSessionStream => {
                open_media(&connection, media_header(&other, Screen, H264)).await;
            }
            Misdeed::FileStream => {
                let header = v1::BulkHeader {
                    transfer_id: vec![1; 16],
                    ..video
                };
                open_media(&connection, header).await;
            }
            Misdeed::SecondVideo => {
                open_media(&connection, video.clone()).await;
                open_media(&connection, video).await;
            }
            Misdeed::ThirdStream => {
                open_media(&connection, video.clone()).await;
                open_media(&connection, media_header(&session_id, ScreenSound, Aac)).await;
                open_media(&connection, video).await;
            }
        }
        let end = ended(&mut events).await;
        assert!(matches!(end, HelperEnd::Broken(_)), "{misdeed:?}: {end:?}");
        let closed = tokio::time::timeout(Duration::from_secs(3), connection.closed())
            .await
            .unwrap_or_else(|_| panic!("{misdeed:?}: still open"));
        match closed {
            quinn::ConnectionError::ApplicationClosed(close) => assert_eq!(
                close.error_code,
                quinn::VarInt::from_u32(ErrorCode::Malformed as u32),
                "{misdeed:?}"
            ),
            other => panic!("{misdeed:?}: {other}"),
        }
    }
}

#[tokio::test]
async fn a_helper_that_starts_with_anything_but_its_info_is_cut_off() {
    let mut pair = Pair::new().await;
    let (session_id, helper) = pair.granted().await;
    let tls = tls::helper_client_config(&helper, pair.desktop_id).unwrap();
    let quic = quinn::crypto::rustls::QuicClientConfig::try_from(tls).unwrap();
    let mut endpoint = quinn::Endpoint::client(SocketAddr::new(LOCALHOST, 0)).unwrap();
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(quic)));
    let connection = endpoint.connect(pair.addr, "tawam").unwrap().await.unwrap();
    let (mut send, _recv) = connection.open_bi().await.unwrap();
    write(&mut send, Body::Ping(v1::Ping { nonce: 1 })).await;
    let closed = tokio::time::timeout(Duration::from_secs(3), connection.closed())
        .await
        .unwrap();
    assert!(
        matches!(closed, quinn::ConnectionError::ApplicationClosed(_)),
        "{closed}"
    );
    pair.none_admitted().await;
    // The grant went with it.
    refused(pair.connect(&helper, &session_id).await);
}

#[tokio::test]
async fn a_silent_helper_is_dropped() {
    let mut pair = Pair::new().await;
    let (session_id, helper) = pair.granted().await;
    let proxy = Proxy::start(pair.addr).await;
    let link = connect_to(&helper, pair.desktop_id, proxy.addr, &session_id)
        .await
        .unwrap();
    let (_controls, mut events) = pair.admitted().await.start();
    proxy.set_black_hole(true);
    let end = tokio::time::timeout(Duration::from_secs(20), ended(&mut events))
        .await
        .expect("dropped in time");
    assert_eq!(end, HelperEnd::Lost);
    drop(link);
}

#[derive(Debug)]
struct Anyone;

impl PeerPolicy for Anyone {
    fn allow(&self, _: &DeviceId) -> bool {
        true
    }
}

#[tokio::test]
async fn an_old_desktop_never_grants_and_never_speaks_the_helpers_protocol() {
    // Before helpers: it lists no `mirror.helper/1`.
    let old = LocalInfo {
        capabilities: capabilities::legacy(Platform::Linux),
        ..LocalInfo::new("Old desktop", Platform::Linux)
    };
    assert!(!old.capabilities.iter().any(|c| c == MIRROR_HELPER));
    let mut pair = Pair::with(old).await;
    assert!(pair.link.refuses(MIRROR_HELPER));
    assert!(pair.hub.refuses(&pair.phone_id, MIRROR_HELPER));
    let session_id = pair.ask().await;
    let helper = DeviceIdentity::generate().unwrap();
    // The phone doesn't send its offer, and a grant can't be told.
    pair.link.send(Body::MediaHelper(v1::MediaHelper {
        session_id: session_id.clone(),
        helper_id: helper.id().as_bytes().to_vec(),
    }));
    let offer = v1::MediaHelper {
        session_id: session_id.clone(),
        helper_id: helper.id().as_bytes().to_vec(),
    };
    assert_eq!(
        pair.hub.grant_helper(&pair.phone_id, &offer),
        Err(GrantRefused::Unreachable)
    );
    refused(pair.connect(&helper, &session_id).await);
    let heard = tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            if let DesktopEvent::Message { envelope, .. } = next(&mut pair.events).await
                && matches!(envelope.body, Some(Body::MediaHelper(_)))
            {
                return;
            }
        }
    })
    .await;
    assert!(heard.is_err(), "the offer went out");

    // A desktop that only speaks `tawam/1`: the helper can't connect.
    let identity = DeviceIdentity::generate().unwrap();
    let mut server = tls::server_config(&identity, Arc::new(Anyone)).unwrap();
    server.alpn_protocols = vec![ALPN.to_vec()];
    let quic = quinn::crypto::rustls::QuicServerConfig::try_from(server).unwrap();
    let endpoint = quinn::Endpoint::server(
        quinn::ServerConfig::with_crypto(Arc::new(quic)),
        SocketAddr::new(LOCALHOST, 0),
    )
    .unwrap();
    let addr = endpoint.local_addr().unwrap();
    tokio::spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            let _ = incoming.await;
        }
    });
    assert!(
        connect_to(&helper, identity.id(), addr, &session_id)
            .await
            .is_err()
    );
}

/// Every connection is checked against who may connect now: TLS has no saved
/// session to go on, which would skip that check.
#[tokio::test]
async fn a_saved_tls_session_lets_nobody_in() {
    let pair = Pair::new().await;
    let stranger = DeviceIdentity::generate().unwrap();
    let tls = tls::client_config(&stranger, ServerPin::Device(pair.desktop_id)).unwrap();
    let quic = quinn::crypto::rustls::QuicClientConfig::try_from(tls).unwrap();
    let mut endpoint = quinn::Endpoint::client(SocketAddr::new(LOCALHOST, 0)).unwrap();
    // One config, so its session cache is shared by both connections.
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(quic)));
    let _code = pair.desktop.open_code_pairing();
    let first = endpoint.connect(pair.addr, "tawam").unwrap().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(first.close_reason().is_none(), "heard out while pairing");
    first.close(0u32.into(), b"");
    pair.desktop.close_pairing();
    if let Ok(second) = endpoint.connect(pair.addr, "tawam").unwrap().await {
        let closed = tokio::time::timeout(Duration::from_secs(2), second.closed()).await;
        assert!(
            matches!(closed, Ok(quinn::ConnectionError::ConnectionClosed(_))),
            "TLS didn't refuse it: {closed:?}"
        );
    }
}

/// A helper that takes nothing in can't hold off the end.
#[tokio::test]
async fn a_helper_that_reads_nothing_is_dropped() {
    let mut pair = Pair::new().await;
    let (session_id, helper) = pair.granted().await;
    let tls = tls::helper_client_config(&helper, pair.desktop_id).unwrap();
    let quic = quinn::crypto::rustls::QuicClientConfig::try_from(tls).unwrap();
    let mut client = quinn::ClientConfig::new(Arc::new(quic));
    let mut transport = quinn::TransportConfig::default();
    transport.stream_receive_window(256u32.into());
    client.transport_config(Arc::new(transport));
    let mut endpoint = quinn::Endpoint::client(SocketAddr::new(LOCALHOST, 0)).unwrap();
    endpoint.set_default_client_config(client);
    let connection = endpoint.connect(pair.addr, "tawam").unwrap().await.unwrap();
    let (mut send, _recv) = connection.open_bi().await.unwrap();
    let info = v1::MediaInfo {
        session_id,
        ..Default::default()
    };
    write(&mut send, Body::MediaInfo(info)).await;
    let (controls, mut events) = pair.admitted().await.start();
    for _ in 0..100 {
        controls.control(v1::MediaControl {
            request_keyframe: true,
            ..Default::default()
        });
    }
    controls.stop(v1::MediaStopReason::User);
    let end = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(HelperEvent::Ended(end)) = events.recv().await {
                return end;
            }
        }
    });
    assert_eq!(end.await.expect("let go of"), HelperEnd::Lost);
}

/// Whatever comes first, a helper never outlives its session.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_while_a_helper_connects_always_ends_it() {
    let mut pair = Pair::new().await;
    for i in 0..60 {
        let (session_id, helper) = pair.granted().await;
        let (desktop, addr, id) = (pair.desktop_id, pair.addr, session_id.clone());
        let connecting = tokio::spawn(async move { connect_to(&helper, desktop, addr, &id).await });
        tokio::time::sleep(Duration::from_micros(i * 100)).await;
        pair.stop(&session_id);
        if let Ok(link) = connecting.await.unwrap() {
            let closed = tokio::time::timeout(Duration::from_secs(2), async {
                while !link.is_closed() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            });
            closed.await.expect("closed with its session");
        }
    }
}
