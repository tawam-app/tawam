//! The C functions the broadcast extension calls, against a real desktop in
//! this process: a granted session sends its screen and sound and hears the
//! desktop's controls; bad arguments, spent grants and stops end it cleanly.

use std::ffi::{CString, c_void};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use tawam_broadcast::*;
use tawam_core::Platform;
use tawam_core::capabilities::MIRROR_HELPER;
use tawam_core::identity::{DeviceId, DeviceIdentity};
use tawam_core::link::desktop::{DesktopEvent, DesktopHub};
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::link::{Heartbeat, LinkConfig};
use tawam_core::media::{self, FrameQueue};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::{Body, Envelope, LocalInfo, v1};
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::media_helper::{
    HelperConnection, HelperControls, HelperEnd, HelperEvent,
};
use tawam_core::transport::phone::Phone;
use tawam_core::trust::TrustStore;
use tempfile::TempDir;
use tokio::sync::mpsc::{Receiver, UnboundedReceiver};

const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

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

/// A desktop with an iPhone paired and connected.
struct Pair {
    _dir: TempDir,
    desktop_id: DeviceId,
    addr: SocketAddr,
    hub: Arc<DesktopHub>,
    events: UnboundedReceiver<DesktopEvent>,
    link: PhoneLink,
    phone_id: DeviceId,
}

impl Pair {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let desktop = Arc::new(
            Desktop::bind(
                DeviceIdentity::generate().unwrap(),
                TrustStore::open(dir.path().join("desktop.json")).unwrap(),
                LocalInfo::new("Test desktop", Platform::Linux),
                SocketAddr::new(LOCALHOST, 0),
            )
            .unwrap(),
        );
        let desktop_id = desktop.id();
        let addr = desktop.local_addr().unwrap();
        let mut info = LocalInfo::new("Test iPhone", Platform::Ios);
        if !info.capabilities.iter().any(|c| c == MIRROR_HELPER) {
            info.capabilities.push(MIRROR_HELPER.into());
        }
        let phone = Arc::new(
            Phone::new(
                DeviceIdentity::generate().unwrap(),
                TrustStore::open(dir.path().join("phone.json")).unwrap(),
                info,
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
        let mut watch = link.watch_status();
        tokio::time::timeout(
            Duration::from_secs(5),
            watch.wait_for(|s| matches!(s, LinkStatus::Connected { .. })),
        )
        .await
        .unwrap()
        .unwrap();
        while !matches!(next(&mut events).await, DesktopEvent::Connected { .. }) {}
        Self {
            _dir: dir,
            desktop_id,
            addr,
            hub,
            events,
            link,
            phone_id,
        }
    }

    /// A screen session the desktop asked for, with a fresh key granted.
    async fn granted(&mut self) -> (Vec<u8>, DeviceIdentity) {
        let session_id = media::new_session_id();
        let mut start = v1::MediaStart {
            session_id: session_id.clone(),
            ..Default::default()
        };
        start.set_kind(v1::MediaKind::Screen);
        assert!(self.hub.send(&self.phone_id, Body::MediaStart(start)));
        self.phone_waits_for(|b| matches!(b, Body::MediaStart(_)))
            .await;
        let helper = DeviceIdentity::generate().unwrap();
        let offer = v1::MediaHelper {
            session_id: session_id.clone(),
            helper_id: helper.id().as_bytes().to_vec(),
        };
        self.link.send(Body::MediaHelper(offer));
        let offer = loop {
            if let DesktopEvent::Message {
                envelope:
                    Envelope {
                        body: Some(Body::MediaHelper(offer)),
                        ..
                    },
                ..
            } = next(&mut self.events).await
            {
                break offer;
            }
        };
        self.hub.grant_helper(&self.phone_id, &offer).unwrap();
        self.phone_waits_for(|b| matches!(b, Body::MediaHelperReady(_)))
            .await;
        (session_id, helper)
    }

    async fn phone_waits_for(&mut self, wanted: impl Fn(&Body) -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let envelope = self.link.recv().await.expect("link open");
                if envelope.body.as_ref().is_some_and(&wanted) {
                    return;
                }
            }
        })
        .await
        .expect("the message");
    }

    async fn admitted(&mut self) -> HelperConnection {
        loop {
            if let DesktopEvent::MediaHelper(helper) = next(&mut self.events).await {
                return helper;
            }
        }
    }
}

async fn next(events: &mut UnboundedReceiver<DesktopEvent>) -> DesktopEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("desktop event within 5 s")
        .expect("hub running")
}

async fn helper_event(events: &mut Receiver<HelperEvent>) -> HelperEvent {
    tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("helper event in time")
        .expect("an event before the end")
}

/// The events the C callback hands over, in a channel.
struct Heard {
    rx: std_mpsc::Receiver<(i32, i32)>,
    context: *mut c_void,
}

impl Heard {
    fn new() -> Self {
        let (tx, rx) = std_mpsc::channel::<(i32, i32)>();
        let context = Box::into_raw(Box::new(tx)) as *mut c_void;
        Self { rx, context }
    }

    /// The next event, waiting off the runtime's threads.
    async fn next(&self) -> (i32, i32) {
        let rx = &self.rx;
        tokio::task::block_in_place(|| rx.recv_timeout(Duration::from_secs(15)))
            .expect("an event in time")
    }

    async fn until(&self, event: i32) -> i32 {
        loop {
            let (e, value) = self.next().await;
            if e == event {
                return value;
            }
        }
    }
}

impl Drop for Heard {
    fn drop(&mut self) {
        // SAFETY: from Box::into_raw in new; the broadcast is freed by now.
        drop(unsafe { Box::from_raw(self.context as *mut std_mpsc::Sender<(i32, i32)>) });
    }
}

extern "C" fn heard(context: *mut c_void, event: i32, value: i32) {
    // SAFETY: the Sender boxed in Heard::new, alive until it's dropped.
    let tx = unsafe { &*(context as *const std_mpsc::Sender<(i32, i32)>) };
    let _ = tx.send((event, value));
}

struct Started(*mut TawamBroadcast);

type TawamBroadcast = Broadcast;

impl Started {
    fn video(&self, data: &[u8], keyframe: bool, config: bool) -> i32 {
        // SAFETY: a live broadcast and a slice.
        unsafe {
            tawam_bc_video(
                self.0,
                data.as_ptr(),
                data.len(),
                1_000,
                keyframe,
                config,
                720,
                1560,
            )
        }
    }

    fn sound(&self, data: &[u8], config: bool) -> i32 {
        // SAFETY: as above.
        unsafe { tawam_bc_sound(self.0, data.as_ptr(), data.len(), 1_000, config) }
    }

    fn stop(&self, reason: i32) {
        // SAFETY: as above.
        unsafe { tawam_bc_stop(self.0, reason) }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        let broadcast = self.0;
        // Joins the link's thread, which may need the test's runtime a moment.
        // SAFETY: from tawam_bc_start, freed once.
        tokio::task::block_in_place(|| unsafe { tawam_bc_free(broadcast) });
    }
}

fn start(
    helper: &DeviceIdentity,
    desktop: DeviceId,
    addr: SocketAddr,
    session_id: &[u8],
    sound: bool,
    heard: &Heard,
) -> Started {
    let address = CString::new(addr.to_string()).unwrap();
    let (cert, key, id) = (helper.cert_der(), helper.key_der(), desktop.as_bytes());
    // SAFETY: slices and a C string that outlive the call; the context
    // outlives the broadcast.
    let broadcast = unsafe {
        tawam_bc_start(
            cert.as_ptr(),
            cert.len(),
            key.as_ptr(),
            key.len(),
            id.as_ptr(),
            id.len(),
            address.as_ptr(),
            session_id.as_ptr(),
            session_id.len(),
            720,
            1560,
            sound,
            heard.context,
            Some(self::heard),
        )
    };
    assert!(!broadcast.is_null());
    Started(broadcast)
}

async fn read_packets(stream: media::RecvStream) -> Arc<FrameQueue> {
    let frames = Arc::new(FrameQueue::new(media::QUEUE_LIMIT));
    let receiving = frames.clone();
    tokio::spawn(async move { media::receive(stream, &receiving, || {}, |_| {}).await });
    frames
}

async fn pop(frames: &FrameQueue) -> v1::MediaPacket {
    tokio::time::timeout(Duration::from_secs(5), frames.pop())
        .await
        .expect("a packet in time")
        .expect("open")
}

async fn ended(events: &mut Receiver<HelperEvent>) -> HelperEnd {
    loop {
        if let HelperEvent::Ended(end) = helper_event(events).await {
            return end;
        }
    }
}

async fn running(pair: &mut Pair) -> (HelperControls, Receiver<HelperEvent>) {
    pair.admitted().await.start()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_granted_broadcast_sends_screen_and_sound_and_obeys_the_desktop() {
    let mut pair = Pair::new().await;
    let (session_id, helper) = pair.granted().await;
    let heard = Heard::new();
    let broadcast = start(
        &helper,
        pair.desktop_id,
        pair.addr,
        &session_id,
        true,
        &heard,
    );
    let (controls, mut events) = running(&mut pair).await;
    match helper_event(&mut events).await {
        HelperEvent::Info(info) => {
            assert_eq!(info.session_id, session_id);
            assert_eq!(info.sound(), v1::MediaSound::On);
        }
        other => panic!("not the info: {other:?}"),
    }
    assert_eq!(heard.next().await, (TAWAM_BC_CONNECTED, 0));
    // Admitted: the desktop's first word asks for a keyframe.
    assert_eq!(heard.next().await, (TAWAM_BC_KEYFRAME, 0));

    assert_eq!(
        broadcast.video(b"\0\0\0\x01\x67sps\0\0\0\x01\x68pps", false, true),
        0
    );
    assert_eq!(broadcast.video(b"\0\0\0\x01\x65idr", true, false), 0);
    let mut video = None;
    let mut sound = None;
    assert_eq!(broadcast.sound(&[0x11, 0x90], true), 0);
    while video.is_none() || sound.is_none() {
        match helper_event(&mut events).await {
            HelperEvent::Video(header, stream) => {
                assert_eq!(header.kind(), v1::MediaKind::Screen);
                assert_eq!((header.width, header.height), (720, 1560));
                video = Some(read_packets(stream).await);
            }
            HelperEvent::Sound(header, stream) => {
                assert_eq!(header.kind(), v1::MediaKind::ScreenSound);
                sound = Some(read_packets(stream).await);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    let (video, sound) = (video.unwrap(), sound.unwrap());
    let config = pop(&video).await;
    assert!(config.config);
    assert_eq!((config.width, config.height), (720, 1560));
    let key = pop(&video).await;
    assert!(key.keyframe);
    assert_eq!(key.data, b"\0\0\0\x01\x65idr");
    let sound_config = pop(&sound).await;
    assert!(sound_config.config);
    assert_eq!(sound_config.data, [0x11, 0x90]);

    // The phone's own link going away changes nothing here.
    pair.link.shutdown().await;
    assert_eq!(broadcast.video(b"\0\0\0\x01\x41p", false, false), 0);
    assert_eq!(pop(&video).await.data, b"\0\0\0\x01\x41p");

    // The desktop's controls come through as events.
    assert!(controls.control(v1::MediaControl {
        max_fps: 24,
        ..Default::default()
    }));
    assert_eq!(heard.until(TAWAM_BC_MAX_FPS).await, 24);
    assert!(controls.control(v1::MediaControl {
        late_ms: Some(500),
        ..Default::default()
    }));
    assert_eq!(heard.until(TAWAM_BC_BITRATE).await, 50);
    assert!(controls.control(v1::MediaControl {
        request_keyframe: true,
        ..Default::default()
    }));
    assert_eq!(heard.until(TAWAM_BC_KEYFRAME).await, 0);

    // The desktop stops it: the end says so, and nothing more goes.
    controls.stop(v1::MediaStopReason::User);
    assert_eq!(heard.until(TAWAM_BC_ENDED).await, 1);
    assert_eq!(broadcast.video(b"\0\0\0\x01\x41p", false, false), 2);
    assert_eq!(ended(&mut events).await, HelperEnd::Ended);
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_here_tells_the_desktop_and_a_spent_grant_is_refused() {
    let mut pair = Pair::new().await;
    let (session_id, helper) = pair.granted().await;
    let heard = Heard::new();
    let broadcast = start(
        &helper,
        pair.desktop_id,
        pair.addr,
        &session_id,
        false,
        &heard,
    );
    let (_controls, mut events) = running(&mut pair).await;
    match helper_event(&mut events).await {
        HelperEvent::Info(info) => assert_eq!(info.sound(), v1::MediaSound::Off),
        other => panic!("not the info: {other:?}"),
    }
    heard.until(TAWAM_BC_CONNECTED).await;
    // No sound stream without sound.
    assert_eq!(broadcast.sound(&[0x11, 0x90], true), 3);
    broadcast.stop(1);
    assert_eq!(heard.until(TAWAM_BC_ENDED).await, 0);
    assert_eq!(
        ended(&mut events).await,
        HelperEnd::Stopped(v1::MediaStopReason::User)
    );
    drop(broadcast);

    // The same key again: the grant was used.
    let again = Heard::new();
    let _second = start(
        &helper,
        pair.desktop_id,
        pair.addr,
        &session_id,
        false,
        &again,
    );
    assert_eq!(again.until(TAWAM_BC_ENDED).await, 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_never_granted_connects_to_nothing() {
    let mut pair = Pair::new().await;
    let (session_id, _helper) = pair.granted().await;
    let stranger = DeviceIdentity::generate().unwrap();
    let heard = Heard::new();
    let _broadcast = start(
        &stranger,
        pair.desktop_id,
        pair.addr,
        &session_id,
        false,
        &heard,
    );
    assert_eq!(heard.until(TAWAM_BC_ENDED).await, 3);
    // The wrong desktop, pinned: refused by our side.
    let other = DeviceIdentity::generate().unwrap().id();
    let (session_id, helper) = pair.granted().await;
    let heard = Heard::new();
    let _broadcast = start(&helper, other, pair.addr, &session_id, false, &heard);
    let end = heard.until(TAWAM_BC_ENDED).await;
    assert!(end == 3 || end == 2, "ended with {end}");
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_there_ends_it_and_stop_while_connecting_is_quick() {
    let helper = DeviceIdentity::generate().unwrap();
    let desktop = DeviceIdentity::generate().unwrap().id();
    // A port nothing listens on.
    let socket = std::net::UdpSocket::bind((LOCALHOST, 0)).unwrap();
    let addr = socket.local_addr().unwrap();
    drop(socket);
    let session_id = media::new_session_id();
    let heard = Heard::new();
    let broadcast = start(&helper, desktop, addr, &session_id, false, &heard);
    assert_eq!(broadcast.video(b"\0\0\0\x01\x65idr", true, false), 3);
    let began = std::time::Instant::now();
    broadcast.stop(1);
    assert_eq!(heard.until(TAWAM_BC_ENDED).await, 0);
    assert!(began.elapsed() < Duration::from_secs(2));
}

#[test]
fn wrong_arguments_start_nothing_and_null_is_harmless() {
    let helper = DeviceIdentity::generate().unwrap();
    let (cert, key) = (helper.cert_der(), helper.key_der());
    let id = [7u8; 32];
    let session = [1u8; 16];
    let good = CString::new("127.0.0.1:47931").unwrap();
    let bad = CString::new("not an address").unwrap();
    let heard = Heard::new();
    let attempt = |session: &[u8], id: &[u8], address: &CString, width: u32| {
        // SAFETY: slices and strings that outlive the call.
        unsafe {
            tawam_bc_start(
                cert.as_ptr(),
                cert.len(),
                key.as_ptr(),
                key.len(),
                id.as_ptr(),
                id.len(),
                address.as_ptr(),
                session.as_ptr(),
                session.len(),
                width,
                1560,
                false,
                heard.context,
                Some(self::heard),
            )
        }
    };
    assert!(attempt(&session[..8], &id, &good, 720).is_null());
    assert!(attempt(&session, &id[..5], &good, 720).is_null());
    assert!(attempt(&session, &id, &bad, 720).is_null());
    assert!(attempt(&session, &id, &good, 0).is_null());
    // SAFETY: null everywhere is allowed.
    unsafe {
        assert!(
            tawam_bc_start(
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                std::ptr::null(),
                0,
                720,
                1560,
                false,
                std::ptr::null_mut(),
                None,
            )
            .is_null()
        );
        assert_eq!(
            tawam_bc_video(std::ptr::null(), std::ptr::null(), 0, 0, false, false, 0, 0),
            2
        );
        assert_eq!(
            tawam_bc_sound(std::ptr::null(), std::ptr::null(), 0, 0, false),
            2
        );
        tawam_bc_sound_failed(std::ptr::null());
        tawam_bc_stop(std::ptr::null(), 1);
        tawam_bc_free(std::ptr::null_mut());
    }
    assert!(heard.rx.try_recv().is_err());
}
