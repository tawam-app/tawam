//! Screen mirroring through `tawamd`, end to end on a private bus: a D-Bus
//! client asks, the phone gets `MediaStart` and sends frames on a media
//! stream, and they come out of the pipe `StartMirror` returned. The phone
//! saying no, the client stopping and the window closing its pipe each end
//! the session. The camera works the same way, alongside the screen.
//! Linux only: Windows has no mirroring yet.
#![cfg(target_os = "linux")]

use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tawam_core::Platform;
use tawam_core::identity::DeviceIdentity;
use tawam_core::link::LinkConfig;
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::media::{self, FrameQueue};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::{Body, LocalInfo, v1};
use tawam_core::transfer::Wire;
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::phone::Phone;
use tawam_core::trust::TrustStore;
use tawam_desktop::daemon::Daemon;
use tawam_desktop::dbus::{self, BUS_NAME, TawamProxy};

mod common;
use common::PrivateBus;

async fn eventually<T>(what: &str, check: impl AsyncFn() -> Option<T>) -> T {
    for _ in 0..400 {
        if let Some(v) = check().await {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never happened: {what}");
}

/// The next media message from the desktop.
async fn next_media(link: &mut PhoneLink) -> Body {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let envelope = link.recv().await.expect("link open");
            if let Some(
                body @ (Body::MediaStart(_)
                | Body::MediaStop(_)
                | Body::MediaControl(_)
                | Body::MediaInput(_)),
            ) = envelope.body
            {
                return body;
            }
        }
    })
    .await
    .expect("a media message")
}

fn packet(data: &[u8], keyframe: bool, config: bool) -> v1::MediaPacket {
    v1::MediaPacket {
        keyframe,
        config,
        data: data.to_vec(),
        ..Default::default()
    }
}

/// Starts sending a screen for session `id`; frames go in the queue.
fn send_screen(link: &PhoneLink, id: Vec<u8>) -> Arc<FrameQueue> {
    send_media(link, id, v1::MediaKind::Screen)
}

fn send_media(link: &PhoneLink, id: Vec<u8>, kind: v1::MediaKind) -> Arc<FrameQueue> {
    let queue = Arc::new(FrameQueue::new(media::QUEUE_LIMIT));
    let wire = link.wire();
    let sending = queue.clone();
    tokio::spawn(async move {
        let stream = wire.open_bulk().await.unwrap();
        let mut header = v1::MediaHeader {
            session_id: id,
            width: 864,
            height: 1920,
            ..Default::default()
        };
        header.set_kind(kind);
        header.set_codec(v1::MediaCodec::H264);
        let _ = media::send(stream, header, &sending).await;
    });
    queue
}

#[tokio::test(flavor = "multi_thread")]
async fn the_phone_screen_comes_out_of_the_pipe() {
    let bus = PrivateBus::start();
    let dir = tempfile::tempdir().unwrap();
    let desktop = Desktop::bind(
        DeviceIdentity::generate().unwrap(),
        TrustStore::open(dir.path().join("peers.json")).unwrap(),
        LocalInfo::new("Test desktop", Platform::Linux),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .unwrap();
    let addr = desktop.local_addr().unwrap();
    let code = desktop.open_code_pairing();
    let daemon = Daemon::start(
        Arc::new(desktop),
        "Test desktop".into(),
        LinkConfig::default(),
        Outbox::in_memory(),
    );
    let daemon_bus = bus.connect().await;
    dbus::serve(daemon.clone(), &daemon_bus).await.unwrap();
    daemon_bus.request_name(BUS_NAME).await.unwrap();
    let client_bus = bus.connect().await;
    let client = TawamProxy::new(&client_bus).await.unwrap();

    let phone = Arc::new(
        Phone::new(
            DeviceIdentity::generate().unwrap(),
            TrustStore::open(dir.path().join("phone-peers.json")).unwrap(),
            LocalInfo::new("Test phone", Platform::Android),
        )
        .unwrap(),
    );
    let phone_id = phone.id().to_hex();
    let (peer, session) = phone.pair_with_code(addr, &code).await.unwrap();
    session.close().await;
    daemon.confirm(&phone_id).unwrap();
    let mut link = PhoneLink::spawn(
        phone.clone(),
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
    let state = async || client.get_state().await.unwrap().mirror;
    eventually("the phone connected", async || {
        let state = client.get_state().await.unwrap();
        state.devices.iter().any(|d| d.connected).then_some(())
    })
    .await;

    // The phone says no.
    let _fd = client.start_mirror(&phone_id).await.unwrap();
    assert_eq!(state().await.state, "asking");
    let Body::MediaStart(start) = next_media(&mut link).await else {
        panic!("not a start");
    };
    assert_eq!(start.kind(), v1::MediaKind::Screen);
    let mut no = v1::MediaStop {
        session_id: start.session_id.clone(),
        ..Default::default()
    };
    no.set_reason(v1::MediaStopReason::Denied);
    link.send(Body::MediaStop(no));
    let stopped = eventually("stopped", async || {
        Some(state().await).filter(|m| m.state == "stopped")
    })
    .await;
    assert_eq!(stopped.detail, "The phone said no");

    // It says yes: the frames come out of the pipe, in order.
    let fd = client.start_mirror(&phone_id).await.unwrap();
    let mut pipe = std::fs::File::from(std::os::fd::OwnedFd::from(fd));
    let Body::MediaStart(start) = next_media(&mut link).await else {
        panic!("not a start");
    };
    let queue = send_screen(&link, start.session_id.clone());
    let running = eventually("running", async || {
        Some(state().await).filter(|m| m.state == "running")
    })
    .await;
    assert_eq!((running.width, running.height), (864, 1920));
    assert_eq!(running.device, phone_id);
    queue.push(packet(b"\0\0\0\x01\x67sps\0\0\0\x01\x68pps", false, true));
    queue.push(packet(b"\0\0\0\x01\x65idr", true, false));
    queue.push(packet(b"\0\0\0\x01\x41p", false, false));
    // Each frame's end is marked, so the window needn't wait for the next.
    let want = b"\0\0\0\x01\x67sps\0\0\0\x01\x68pps\
        \0\0\0\x01\x65idr\0\0\0\x01\x09\xf0\0\0\0\x01\x09\xf0\
        \0\0\0\x01\x41p\0\0\0\x01\x09\xf0\0\0\0\x01\x09\xf0";
    let got = tokio::task::spawn_blocking(move || {
        let mut got = vec![0u8; want.len()];
        pipe.read_exact(&mut got).unwrap();
        (got, pipe)
    })
    .await
    .unwrap();
    assert_eq!(got.0, want);
    let mut pipe = got.1;

    // Input waits for the phone to say it takes it.
    assert_eq!(state().await.control, "");
    client.mirror_button("back").await.unwrap();
    let mut info = v1::MediaInfo {
        session_id: start.session_id.clone(),
        ..Default::default()
    };
    info.set_control(v1::InputControl::Ready);
    link.send(Body::MediaInfo(info));
    eventually("control ready", async || {
        (state().await.control == "ready").then_some(())
    })
    .await;
    client.mirror_pointer("down", 0.25, 0.5).await.unwrap();
    client.mirror_text("hi").await.unwrap();
    let Body::MediaInput(input) = next_media(&mut link).await else {
        panic!("not input");
    };
    assert_eq!(input.session_id, start.session_id);
    let Some(v1::media_input::Event::Pointer(pointer)) = input.event else {
        panic!("not the pointer (the early Back went through?): {input:?}");
    };
    assert_eq!(pointer.action(), v1::PointerAction::Down);
    assert_eq!((pointer.x, pointer.y), (0.25, 0.5));
    let Body::MediaInput(input) = next_media(&mut link).await else {
        panic!("not input");
    };
    assert_eq!(input.event, Some(v1::media_input::Event::Text("hi".into())));
    assert!(client.mirror_key("tab").await.is_err());

    // Dimming: asked for, and the phone says it's done.
    client.mirror_dim(true).await.unwrap();
    let Body::MediaInput(input) = next_media(&mut link).await else {
        panic!("not input");
    };
    assert_eq!(input.event, Some(v1::media_input::Event::Dim(true)));
    let mut info = v1::MediaInfo {
        session_id: start.session_id.clone(),
        dimmed: true,
        ..Default::default()
    };
    info.set_control(v1::InputControl::Ready);
    link.send(Body::MediaInfo(info));
    eventually("dimmed", async || state().await.dimmed.then_some(())).await;

    // The window's Stop: the phone is told, the pipe ends.
    client.stop_mirror().await.unwrap();
    let Body::MediaStop(stop) = next_media(&mut link).await else {
        panic!("not a stop");
    };
    assert_eq!(stop.session_id, start.session_id);
    assert_eq!(stop.reason(), v1::MediaStopReason::User);
    assert_eq!(state().await.state, "stopped");
    let rest = tokio::task::spawn_blocking(move || {
        let mut rest = Vec::new();
        pipe.read_to_end(&mut rest).unwrap();
        rest
    })
    .await
    .unwrap();
    assert!(rest.is_empty());

    // The window closes its end: the next frame finds out, and the phone is told.
    let fd = client.start_mirror(&phone_id).await.unwrap();
    let Body::MediaStart(start) = next_media(&mut link).await else {
        panic!("not a start");
    };
    let queue = send_screen(&link, start.session_id.clone());
    eventually("running", async || {
        Some(state().await).filter(|m| m.state == "running")
    })
    .await;
    drop(fd);
    queue.push(packet(b"\0\0\0\x01\x65idr", true, false));
    let Body::MediaStop(stop) = next_media(&mut link).await else {
        panic!("not a stop");
    };
    assert_eq!(stop.session_id, start.session_id);
    assert_eq!(state().await.state, "stopped");

    // The camera, while the screen is shown too.
    let screen_fd = client.start_mirror(&phone_id).await.unwrap();
    let Body::MediaStart(screen) = next_media(&mut link).await else {
        panic!("not a start");
    };
    let _screen_queue = send_screen(&link, screen.session_id.clone());
    eventually("screen running", async || {
        Some(state().await).filter(|m| m.state == "running")
    })
    .await;
    assert!(client.start_camera(&phone_id, "sideways").await.is_err());
    let fd = client.start_camera(&phone_id, "front").await.unwrap();
    let mut pipe = std::fs::File::from(std::os::fd::OwnedFd::from(fd));
    let camera = async || client.get_state().await.unwrap().camera;
    let Body::MediaStart(start) = next_media(&mut link).await else {
        panic!("not a start");
    };
    assert_eq!(start.kind(), v1::MediaKind::Camera);
    assert_eq!(start.facing(), v1::CameraFacing::Front);
    assert_eq!(start.max_size, media::CAMERA_MAX_SIZE);
    assert_eq!(camera().await.state, "asking");
    let queue = send_media(&link, start.session_id.clone(), v1::MediaKind::Camera);
    eventually("camera running", async || {
        Some(camera().await).filter(|m| m.state == "running")
    })
    .await;
    queue.push(packet(b"\0\0\0\x01\x65cam", true, false));
    let got = tokio::task::spawn_blocking(move || {
        let mut got = vec![0u8; 20];
        pipe.read_exact(&mut got).unwrap();
        (got, pipe)
    })
    .await
    .unwrap();
    assert_eq!(
        got.0,
        b"\0\0\0\x01\x65cam\0\0\0\x01\x09\xf0\0\0\0\x01\x09\xf0"
    );
    let mut pipe = got.1;
    // Which camera, and how to turn it.
    let mut info = v1::MediaInfo {
        session_id: start.session_id.clone(),
        can_switch: true,
        rotation: 270,
        ..Default::default()
    };
    info.set_facing(v1::CameraFacing::Front);
    link.send(Body::MediaInfo(info));
    let shown = eventually("camera info", async || {
        Some(camera().await).filter(|m| m.facing == "front")
    })
    .await;
    assert!(shown.can_switch);
    assert_eq!(shown.rotation, 270);
    client.camera_facing("back").await.unwrap();
    let Body::MediaControl(control) = next_media(&mut link).await else {
        panic!("not a control");
    };
    assert_eq!(control.session_id, start.session_id);
    assert_eq!(control.facing(), v1::CameraFacing::Back);
    // Stopping the camera leaves the screen running.
    client.stop_camera().await.unwrap();
    let Body::MediaStop(stop) = next_media(&mut link).await else {
        panic!("not a stop");
    };
    assert_eq!(stop.session_id, start.session_id);
    assert_eq!(camera().await.state, "stopped");
    assert_eq!(state().await.state, "running");
    let rest = tokio::task::spawn_blocking(move || {
        let mut rest = Vec::new();
        pipe.read_to_end(&mut rest).unwrap();
        rest
    })
    .await
    .unwrap();
    assert!(rest.is_empty());
    // The phone says no to the next one.
    let _fd = client.start_camera(&phone_id, "").await.unwrap();
    let Body::MediaStart(start) = next_media(&mut link).await else {
        panic!("not a start");
    };
    assert_eq!(start.facing(), v1::CameraFacing::Unspecified);
    let mut no = v1::MediaStop {
        session_id: start.session_id.clone(),
        ..Default::default()
    };
    no.set_reason(v1::MediaStopReason::Off);
    link.send(Body::MediaStop(no));
    let stopped = eventually("camera refused", async || {
        Some(camera().await).filter(|m| m.state == "stopped")
    })
    .await;
    assert_eq!(stopped.detail, "The camera is off in the phone’s settings");
    assert_eq!(state().await.state, "running");
    drop(screen_fd);
}
