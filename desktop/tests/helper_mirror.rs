//! A screen over a helper connection, through `tawamd` (no D-Bus): the phone
//! names a key, the key connects and its frames come out of the same pipe as
//! an Android's. The session outlives the phone's own link; stops from
//! either side, the helper hanging up, the grant running out and unpairing
//! end it with words for the window. An Android's screen works as before.
#![cfg(unix)]

use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tawam_core::Platform;
use tawam_core::capabilities::MIRROR_HELPER;
use tawam_core::identity::{DeviceId, DeviceIdentity};
use tawam_core::link::LinkConfig;
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::media::{self, FrameQueue};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::{Body, LocalInfo, v1};
use tawam_core::transfer::Wire;
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::grants::HelperLimits;
use tawam_core::transport::media_helper::{HelperControl, HelperLink};
use tawam_core::transport::phone::Phone;
use tawam_core::trust::TrustStore;
use tawam_desktop::daemon::{Daemon, PipeEnd};
use tawam_desktop::dbus::Mirror;
use tempfile::TempDir;

struct Setup {
    _dir: TempDir,
    desktop: Arc<Desktop>,
    desktop_id: DeviceId,
    addr: SocketAddr,
    daemon: Arc<Daemon>,
    link: Option<PhoneLink>,
    phone_id: String,
}

impl Setup {
    async fn new(helper: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let desktop = Arc::new(
            Desktop::bind(
                DeviceIdentity::generate().unwrap(),
                TrustStore::open(dir.path().join("peers.json")).unwrap(),
                LocalInfo::new("Test desktop", Platform::Linux),
                SocketAddr::from(([127, 0, 0, 1], 0)),
            )
            .unwrap(),
        );
        let desktop_id = desktop.id();
        let addr = desktop.local_addr().unwrap();
        let code = desktop.open_code_pairing();
        let daemon = Daemon::start(
            desktop.clone(),
            "Test desktop".into(),
            LinkConfig::default(),
            Outbox::in_memory(),
        );
        let mut info = LocalInfo::new("Test phone", Platform::Android);
        if helper {
            info.capabilities.push(MIRROR_HELPER.into());
        }
        let phone = Arc::new(
            Phone::new(
                DeviceIdentity::generate().unwrap(),
                TrustStore::open(dir.path().join("phone-peers.json")).unwrap(),
                info,
            )
            .unwrap(),
        );
        let phone_id = phone.id().to_hex();
        let (peer, session) = phone.pair_with_code(addr, &code).await.unwrap();
        session.close().await;
        daemon.confirm(&phone_id).unwrap();
        let link = PhoneLink::spawn(
            phone,
            peer.id,
            LinkConfig::default(),
            false,
            Outbox::in_memory(),
        );
        link.set_manual_addresses(vec![addr]);
        let mut status = link.watch_status();
        tokio::time::timeout(
            Duration::from_secs(10),
            status.wait_for(|s| matches!(s, LinkStatus::Connected { .. })),
        )
        .await
        .unwrap()
        .unwrap();
        let setup = Self {
            _dir: dir,
            desktop,
            desktop_id,
            addr,
            daemon,
            link: Some(link),
            phone_id,
        };
        eventually("the phone connected", || {
            setup
                .daemon
                .state()
                .devices
                .iter()
                .any(|d| d.connected)
                .then_some(())
        })
        .await;
        setup
    }

    fn link(&self) -> &PhoneLink {
        self.link.as_ref().expect("the phone's link")
    }

    fn mirror(&self) -> Mirror {
        self.daemon.state().mirror
    }

    async fn until(&self, what: &str, check: impl Fn(&Mirror) -> bool) -> Mirror {
        eventually(what, || Some(self.mirror()).filter(&check)).await
    }

    /// Asks for the screen; the pipe and the session's ID.
    async fn start(&mut self) -> (PipeEnd, Vec<u8>) {
        let pipe = self.daemon.start_mirror(&self.phone_id).unwrap();
        loop {
            if let Body::MediaStart(start) = self.next_media().await {
                assert_eq!(start.kind(), v1::MediaKind::Screen);
                return (pipe, start.session_id);
            }
        }
    }

    /// Names a new key for `session_id`; the key once the desktop granted it.
    async fn offer(&mut self, session_id: &[u8]) -> DeviceIdentity {
        let helper = DeviceIdentity::generate().unwrap();
        self.offer_key(session_id, helper.id());
        match self.next_media().await {
            Body::MediaHelperReady(ready) => assert_eq!(ready.session_id, session_id),
            other => panic!("not granted: {other:?}"),
        }
        helper
    }

    fn offer_key(&self, session_id: &[u8], helper: DeviceId) {
        self.link().send(Body::MediaHelper(v1::MediaHelper {
            session_id: session_id.to_vec(),
            helper_id: helper.as_bytes().to_vec(),
        }));
    }

    async fn connect(
        &self,
        helper: &DeviceIdentity,
        session_id: &[u8],
    ) -> Result<HelperLink, tawam_core::transport::TransportError> {
        let mut info = v1::MediaInfo {
            session_id: session_id.to_vec(),
            ..Default::default()
        };
        // It says it takes input; the window must not offer it anyway.
        info.set_control(v1::InputControl::Ready);
        HelperLink::connect(helper, self.desktop_id, self.addr, info).await
    }

    /// The next media message the phone's app gets.
    async fn next_media(&mut self) -> Body {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let envelope = self.link.as_mut().unwrap().recv().await.expect("link open");
                if let Some(
                    body @ (Body::MediaStart(_)
                    | Body::MediaStop(_)
                    | Body::MediaControl(_)
                    | Body::MediaHelperReady(_)),
                ) = envelope.body
                {
                    return body;
                }
            }
        })
        .await
        .expect("a media message")
    }

    async fn next_stop(&mut self) -> v1::MediaStop {
        loop {
            if let Body::MediaStop(stop) = self.next_media().await {
                return stop;
            }
        }
    }
}

async fn eventually<T>(what: &str, check: impl Fn() -> Option<T>) -> T {
    for _ in 0..400 {
        if let Some(v) = check() {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never happened: {what}");
}

fn packet(data: &[u8], keyframe: bool, config: bool, pts_us: i64) -> v1::MediaPacket {
    v1::MediaPacket {
        keyframe,
        config,
        data: data.to_vec(),
        pts_us,
        ..Default::default()
    }
}

/// Reads `len` bytes from the pipe.
async fn read(pipe: PipeEnd, len: usize) -> (Vec<u8>, PipeEnd) {
    let reading = tokio::task::spawn_blocking(move || {
        let mut pipe = pipe;
        let mut got = vec![0u8; len];
        pipe.read_exact(&mut got).unwrap();
        (got, pipe)
    });
    tokio::time::timeout(Duration::from_secs(10), reading)
        .await
        .expect("the frames in time")
        .unwrap()
}

/// What's left in the pipe, once it ends.
async fn rest(pipe: PipeEnd) -> Vec<u8> {
    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || {
            let mut pipe = pipe;
            let mut rest = Vec::new();
            let _ = pipe.read_to_end(&mut rest);
            rest
        }),
    )
    .await
    .expect("the pipe ended")
    .unwrap()
}

/// The next control the helper gets, skipping how late frames were.
async fn helper_control(link: &HelperLink) -> Option<HelperControl> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match link.recv().await {
                Ok(HelperControl::Control(c)) if c.late_ms.is_some() => continue,
                other => return other.ok(),
            }
        }
    })
    .await
    .expect("a control in time")
}

const END: &[u8] = b"\0\0\0\x01\x09\xf0\0\0\0\x01\x09\xf0";

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_shows_the_screen_and_goes_on_without_the_phone() {
    let mut setup = Setup::new(true).await;
    let (pipe, session_id) = setup.start().await;
    let helper = setup.offer(&session_id).await;
    let link = setup.connect(&helper, &session_id).await.unwrap();
    assert!(matches!(
        helper_control(&link).await,
        Some(HelperControl::Control(c)) if c.request_keyframe
    ));
    let queue = link.open_video(864, 1920).await.unwrap();
    queue.push(packet(
        b"\0\0\0\x01\x67sps\0\0\0\x01\x68pps",
        false,
        true,
        0,
    ));
    queue.push(packet(b"\0\0\0\x01\x65idr", true, false, 0));
    let running = setup.until("running", |m| m.state == "running").await;
    assert_eq!((running.width, running.height), (864, 1920));
    assert_eq!(running.device, setup.phone_id);
    // No input over a helper, whatever it says.
    assert_eq!(running.control, "");
    let (got, pipe) = read(pipe, 16 + 8 + END.len()).await;
    assert_eq!(
        got,
        [
            &b"\0\0\0\x01\x67sps\0\0\0\x01\x68pps\0\0\0\x01\x65idr"[..],
            END
        ]
        .concat()
    );

    // The phone's link drops (iOS suspended the app): the screen goes on.
    setup.link.take().unwrap().shutdown().await;
    eventually("the phone gone", || {
        (!setup.daemon.state().devices.iter().any(|d| d.connected)).then_some(())
    })
    .await;
    assert_eq!(setup.mirror().state, "running");
    // Frames keep coming, and how late they are goes to the helper.
    for i in 1..=40 {
        queue.push(packet(b"\0\0\0\x01\x41p", false, false, i * 10_000));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (got, pipe) = read(pipe, 6 + END.len()).await;
    assert_eq!(got, [&b"\0\0\0\x01\x41p"[..], END].concat());
    let late = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(HelperControl::Control(c)) = link.recv().await
                && c.late_ms.is_some()
            {
                return c;
            }
        }
    })
    .await
    .expect("how late, to the helper");
    assert_eq!(late.session_id, session_id);

    // The window's Stop: the helper is cut off, the pipe ends.
    setup.daemon.stop_mirror();
    let stopped = setup.mirror();
    assert_eq!(
        (stopped.state.as_str(), stopped.detail.as_str()),
        ("stopped", "Stopped")
    );
    let _ = rest(pipe).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !link.is_closed() {
            if link.recv().await.is_err() {
                break;
            }
        }
    })
    .await
    .expect("the helper cut off");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_helper_ending_ends_the_session() {
    let mut setup = Setup::new(true).await;
    // It stops: the window says why, the phone's app is told.
    let (pipe, session_id) = setup.start().await;
    let helper = setup.offer(&session_id).await;
    let link = setup.connect(&helper, &session_id).await.unwrap();
    let queue = link.open_video(864, 1920).await.unwrap();
    queue.push(packet(b"\0\0\0\x01\x65idr", true, false, 0));
    setup.until("running", |m| m.state == "running").await;
    link.stop(v1::MediaStopReason::Background).await;
    let stopped = setup.until("stopped", |m| m.state == "stopped").await;
    assert_eq!(
        stopped.detail,
        "Tawam isn’t open on the phone. Open it there, then try again"
    );
    assert_eq!(setup.next_stop().await.session_id, session_id);
    let _ = rest(pipe).await;

    // It just hangs up.
    let (_pipe, session_id) = setup.start().await;
    let helper = setup.offer(&session_id).await;
    let link = setup.connect(&helper, &session_id).await.unwrap();
    setup.until("granted", |m| m.state == "asking").await;
    drop(link);
    let stopped = setup.until("stopped", |m| m.state == "stopped").await;
    assert_eq!(stopped.detail, "Stopped on the phone");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_before_the_helper_connects_ends_it_as_before() {
    let mut setup = Setup::new(true).await;
    let (_pipe, session_id) = setup.start().await;
    let helper = setup.offer(&session_id).await;
    let mut no = v1::MediaStop {
        session_id: session_id.clone(),
        ..Default::default()
    };
    no.set_reason(v1::MediaStopReason::Denied);
    setup.link().send(Body::MediaStop(no));
    let stopped = setup.until("stopped", |m| m.state == "stopped").await;
    assert_eq!(stopped.detail, "The phone said no");
    assert!(setup.connect(&helper, &session_id).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_that_never_comes_or_is_refused_ends_it() {
    let mut setup = Setup::new(true).await;
    setup.desktop.set_helper_limits(HelperLimits {
        connect: Duration::from_millis(300),
        ..HelperLimits::default()
    });
    let (_pipe, session_id) = setup.start().await;
    setup.offer(&session_id).await;
    let stopped = setup.until("stopped", |m| m.state == "stopped").await;
    assert_eq!(stopped.detail, "The phone’s screen didn’t connect in time");
    let stop = setup.next_stop().await;
    assert_eq!(stop.reason(), v1::MediaStopReason::Failed);

    // A key that is the phone's own.
    let (_pipe, session_id) = setup.start().await;
    let own = DeviceId::from_hex(&setup.phone_id).unwrap();
    setup.offer_key(&session_id, own);
    let stop = setup.next_stop().await;
    assert_eq!(stop.reason(), v1::MediaStopReason::Failed);
    assert_eq!(setup.mirror().detail, "The phone’s screen couldn’t connect");
}

#[tokio::test(flavor = "multi_thread")]
async fn unpairing_ends_a_helpers_session() {
    let mut setup = Setup::new(true).await;
    let (_pipe, session_id) = setup.start().await;
    let helper = setup.offer(&session_id).await;
    let link = setup.connect(&helper, &session_id).await.unwrap();
    let queue = link.open_video(864, 1920).await.unwrap();
    queue.push(packet(b"\0\0\0\x01\x65idr", true, false, 0));
    setup.until("running", |m| m.state == "running").await;
    setup.daemon.unpair(&setup.phone_id).unwrap();
    let stopped = setup.until("stopped", |m| m.state == "stopped").await;
    assert_eq!(stopped.detail, "Unpaired");
    tokio::time::timeout(Duration::from_secs(5), async {
        while link.recv().await.is_ok() {}
    })
    .await
    .expect("the helper cut off");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_android_screen_is_as_before() {
    let mut setup = Setup::new(false).await;
    let (pipe, session_id) = setup.start().await;
    let queue = Arc::new(FrameQueue::new(media::QUEUE_LIMIT));
    let wire = setup.link().wire();
    let sending = queue.clone();
    let id = session_id.clone();
    tokio::spawn(async move {
        let stream = wire.open_bulk().await.unwrap();
        let mut header = v1::MediaHeader {
            session_id: id,
            width: 864,
            height: 1920,
            ..Default::default()
        };
        header.set_kind(v1::MediaKind::Screen);
        header.set_codec(v1::MediaCodec::H264);
        let _ = media::send(stream, header, &sending).await;
    });
    queue.push(packet(b"\0\0\0\x01\x65idr", true, false, 0));
    setup.until("running", |m| m.state == "running").await;
    let (got, pipe) = read(pipe, 8 + END.len()).await;
    assert_eq!(got, [&b"\0\0\0\x01\x65idr"[..], END].concat());
    // Input when the phone says it takes it.
    let mut info = v1::MediaInfo {
        session_id: session_id.clone(),
        ..Default::default()
    };
    info.set_control(v1::InputControl::Ready);
    setup.link().send(Body::MediaInfo(info));
    setup.until("control", |m| m.control == "ready").await;
    // Its own link dropping ends it.
    setup.link.take().unwrap().shutdown().await;
    let stopped = setup.until("stopped", |m| m.state == "stopped").await;
    // Whichever notices first: the link, or the stream ending with it.
    assert!(
        [
            "The phone disconnected",
            "The connection to the phone was lost"
        ]
        .contains(&stopped.detail.as_str()),
        "{}",
        stopped.detail
    );
    let _ = rest(pipe).await;
}
