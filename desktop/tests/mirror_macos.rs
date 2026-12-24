//! Screen mirroring through `tawamd` on macOS: the window reaches `tawamd`
//! over peer-to-peer D-Bus on its private Unix socket (`ipc`), and the
//! pipes `StartMirror` and `MirrorSoundPipe` return must cross that socket
//! as file descriptors. The relay itself is covered on Linux
//! (`tests/mirror.rs`).
#![cfg(target_os = "macos")]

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
use tawam_desktop::dbus::TawamProxy;

async fn eventually<T>(what: &str, check: impl AsyncFn() -> Option<T>) -> T {
    for _ in 0..400 {
        if let Some(v) = check().await {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never happened: {what}");
}

async fn next_media(link: &mut PhoneLink) -> Body {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let envelope = link.recv().await.expect("link open");
            if let Some(body @ (Body::MediaStart(_) | Body::MediaStop(_) | Body::MediaInput(_))) =
                envelope.body
            {
                return body;
            }
        }
    })
    .await
    .expect("a media message")
}

fn send(
    link: &PhoneLink,
    id: Vec<u8>,
    kind: v1::MediaKind,
    codec: v1::MediaCodec,
) -> Arc<FrameQueue> {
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
        header.set_codec(codec);
        let _ = media::send(stream, header, &sending).await;
    });
    queue
}

fn packet(data: &[u8], keyframe: bool, config: bool) -> v1::MediaPacket {
    v1::MediaPacket {
        keyframe,
        config,
        data: data.to_vec(),
        ..Default::default()
    }
}

fn read_exact(mut pipe: std::fs::File, n: usize) -> (Vec<u8>, std::fs::File) {
    let mut got = vec![0u8; n];
    pipe.read_exact(&mut got).unwrap();
    (got, pipe)
}

/// The tests count open files: one at a time.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn open_files() -> usize {
    std::fs::read_dir("/dev/fd").unwrap().count()
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_that_go_leave_nothing_open() {
    let _one = ONE_AT_A_TIME.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let desktop = Desktop::bind(
        DeviceIdentity::generate().unwrap(),
        TrustStore::open(dir.path().join("peers.json")).unwrap(),
        LocalInfo::new("Test Mac", Platform::Macos),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .unwrap();
    let daemon = Daemon::start(
        Arc::new(desktop),
        "Test Mac".into(),
        LinkConfig::default(),
        Outbox::in_memory(),
    );
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    tawam_desktop::ipc::serve(daemon.clone(), &state)
        .await
        .unwrap();
    let before = open_files();
    for _ in 0..10 {
        let connection = tawam_desktop::ipc::connect(&state).await.unwrap();
        let client = TawamProxy::new(&connection).await.unwrap();
        client.get_state().await.unwrap();
    }
    eventually("the server let go of its clients", async || {
        (open_files() <= before).then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pipes_cross_the_private_socket() {
    let _one = ONE_AT_A_TIME.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let desktop = Desktop::bind(
        DeviceIdentity::generate().unwrap(),
        TrustStore::open(dir.path().join("peers.json")).unwrap(),
        LocalInfo::new("Test Mac", Platform::Macos),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .unwrap();
    let addr = desktop.local_addr().unwrap();
    let code = desktop.open_code_pairing();
    let daemon = Daemon::start(
        Arc::new(desktop),
        "Test Mac".into(),
        LinkConfig::default(),
        Outbox::in_memory(),
    );
    tawam_desktop::ipc::serve(daemon.clone(), &state)
        .await
        .unwrap();
    let connection = tawam_desktop::ipc::connect(&state).await.unwrap();
    let client = TawamProxy::builder(&connection)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .unwrap();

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
    eventually("the phone connected", async || {
        let state = client.get_state().await.unwrap();
        state.devices.iter().any(|d| d.connected).then_some(())
    })
    .await;

    let fd = client.start_mirror(&phone_id).await.unwrap();
    let pipe = std::fs::File::from(std::os::fd::OwnedFd::from(fd));
    let Body::MediaStart(start) = next_media(&mut link).await else {
        panic!("not a start");
    };
    let id = start.session_id.clone();
    let video = send(
        &link,
        id.clone(),
        v1::MediaKind::Screen,
        v1::MediaCodec::H264,
    );
    eventually("running", async || {
        (client.get_state().await.unwrap().mirror.state == "running").then_some(())
    })
    .await;
    video.push(packet(b"\0\0\0\x01\x65idr", true, false));
    let (got, pipe) = tokio::task::spawn_blocking(move || read_exact(pipe, 20))
        .await
        .unwrap();
    assert_eq!(
        got,
        b"\0\0\0\x01\x65idr\0\0\0\x01\x09\xf0\0\0\0\x01\x09\xf0"
    );

    // The sound's pipe crosses too.
    let fd = client.mirror_sound_pipe().await.unwrap();
    let sound_pipe = std::fs::File::from(std::os::fd::OwnedFd::from(fd));
    let sound = send(
        &link,
        id.clone(),
        v1::MediaKind::ScreenSound,
        v1::MediaCodec::Aac,
    );
    sound.push(v1::MediaPacket {
        config: true,
        data: vec![0x11, 0x90],
        ..Default::default()
    });
    sound.push(v1::MediaPacket {
        keyframe: true,
        pts_us: 21_000,
        data: b"aac!".to_vec(),
        ..Default::default()
    });
    let (got, _sound_pipe) = tokio::task::spawn_blocking(move || read_exact(sound_pipe, 11))
        .await
        .unwrap();
    assert_eq!(
        got,
        [
            0xff, 0xf1, 0x4c, 0x80, 0x01, 0x7f, 0xfc, b'a', b'a', b'c', b'!'
        ]
    );

    // Input reaches the phone once it says it takes it.
    let mut info = v1::MediaInfo {
        session_id: id.clone(),
        ..Default::default()
    };
    info.set_control(v1::InputControl::Ready);
    link.send(Body::MediaInfo(info));
    eventually("control ready", async || {
        (client.get_state().await.unwrap().mirror.control == "ready").then_some(())
    })
    .await;
    client.mirror_button("home").await.unwrap();
    let Body::MediaInput(input) = next_media(&mut link).await else {
        panic!("not input");
    };
    assert_eq!(input.session_id, id);

    // The window closing its end stops the session, as on Linux.
    drop(pipe);
    video.push(packet(b"\0\0\0\x01\x41p", false, false));
    let Body::MediaStop(stop) = next_media(&mut link).await else {
        panic!("not a stop");
    };
    assert_eq!(stop.session_id, id);
}
