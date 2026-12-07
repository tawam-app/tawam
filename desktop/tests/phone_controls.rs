//! The phone's battery and controls, the desktop's power and recording the
//! screen, through `tawamd`, end to end on a private bus.
//! Linux only: these run a private dbus-daemon.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::io::Read;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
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
use zbus::interface;
use zbus::zvariant::OwnedValue;

mod common;
use common::PrivateBus;

struct FakeNotifications {
    summaries: Arc<Mutex<Vec<String>>>,
}

#[interface(name = "org.freedesktop.Notifications")]
impl FakeNotifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        _app_name: String,
        _replaces_id: u32,
        _app_icon: String,
        summary: String,
        _body: String,
        _actions: Vec<String>,
        _hints: HashMap<String, OwnedValue>,
        _expire_timeout: i32,
    ) -> u32 {
        let mut summaries = self.summaries.lock().unwrap();
        summaries.push(summary);
        summaries.len() as u32
    }

    fn close_notification(&self, _id: u32) {}

    fn get_capabilities(&self) -> Vec<String> {
        vec!["actions".into(), "body".into()]
    }
}

async fn eventually<T>(what: &str, check: impl AsyncFn() -> Option<T>) -> T {
    for _ in 0..400 {
        if let Some(v) = check().await {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never happened: {what}");
}

/// The next message from the desktop that `pick` wants.
async fn next<T>(link: &mut PhoneLink, pick: impl Fn(Body) -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let envelope = link.recv().await.expect("link open");
            if let Some(found) = envelope.body.and_then(&pick) {
                return found;
            }
        }
    })
    .await
    .expect("a message from the desktop")
}

struct Setup {
    _bus: PrivateBus,
    dir: tempfile::TempDir,
    client: TawamProxy<'static>,
    link: PhoneLink,
    phone_id: String,
    summaries: Arc<Mutex<Vec<String>>>,
}

async fn setup() -> Setup {
    setup_with(true).await
}

/// `confirm`: whether the desktop's user allows the phone before it connects.
async fn setup_with(confirm: bool) -> Setup {
    let bus = PrivateBus::start();
    let summaries = Arc::new(Mutex::new(Vec::new()));
    let services = bus.connect().await;
    services
        .object_server()
        .at(
            "/org/freedesktop/Notifications",
            FakeNotifications {
                summaries: summaries.clone(),
            },
        )
        .await
        .unwrap();
    services
        .request_name("org.freedesktop.Notifications")
        .await
        .unwrap();
    // Kept open as long as the bus: it serves the notifications.
    std::mem::forget(services);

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
    daemon
        .show_notifications(&daemon_bus, dir.path().join("icons"))
        .await
        .unwrap();
    daemon.serve_files(
        dir.path().join("transfers"),
        dir.path().join("Downloads/Tawam"),
        Some(daemon_bus.clone()),
    );
    dbus::serve(daemon.clone(), &daemon_bus).await.unwrap();
    daemon_bus.request_name(BUS_NAME).await.unwrap();
    std::mem::forget(daemon_bus);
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
    if confirm {
        daemon.confirm(&phone_id).unwrap();
    }
    let link = PhoneLink::spawn(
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
    Setup {
        _bus: bus,
        dir,
        client,
        link,
        phone_id,
        summaries,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn battery_shows_and_alerts_once() {
    let s = setup().await;
    let battery = async || s.client.get_state().await.unwrap().devices[0].battery;
    assert_eq!(battery().await, -1);

    s.link.send(Body::BatteryStatus(v1::BatteryStatus {
        percent: 50,
        charging: true,
    }));
    eventually("the battery shows", async || {
        (battery().await == 50).then_some(())
    })
    .await;
    assert!(s.client.get_state().await.unwrap().devices[0].charging);
    assert!(s.summaries.lock().unwrap().is_empty());

    for percent in [20, 19] {
        s.link.send(Body::BatteryStatus(v1::BatteryStatus {
            percent,
            charging: false,
        }));
    }
    eventually("the second reading", async || {
        (battery().await == 19).then_some(())
    })
    .await;
    eventually("the alert", || async {
        (!s.summaries.lock().unwrap().is_empty()).then_some(())
    })
    .await;
    let lows = s
        .summaries
        .lock()
        .unwrap()
        .iter()
        .filter(|m| m.contains("battery is low"))
        .count();
    assert_eq!(lows, 1);

    // Nonsense changes nothing.
    s.link.send(Body::BatteryStatus(v1::BatteryStatus {
        percent: 4000,
        charging: false,
    }));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(battery().await, 19);
}

#[tokio::test(flavor = "multi_thread")]
async fn allowing_a_connected_phone_tells_it() {
    let mut s = setup_with(false).await;
    // Dropped: the phone isn't allowed yet. It sends the battery only on a
    // change, so it has to hear when it is.
    s.link.send(Body::BatteryStatus(v1::BatteryStatus {
        percent: 15,
        charging: false,
    }));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let device = s.client.get_state().await.unwrap().devices.remove(0);
    assert!(!device.confirmed);
    assert_eq!(device.battery, -1);

    s.client.confirm(&s.phone_id).await.unwrap();
    next(&mut s.link, |body| match body {
        Body::Allowed(_) => Some(()),
        _ => None,
    })
    .await;
    s.link.send(Body::BatteryStatus(v1::BatteryStatus {
        percent: 15,
        charging: false,
    }));
    eventually("the battery shows", async || {
        let device = s.client.get_state().await.unwrap().devices.remove(0);
        (device.battery == 15).then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn controls_go_both_ways() {
    let mut s = setup().await;
    assert!(
        !s.client.get_state().await.unwrap().devices[0]
            .controls
            .available
    );
    s.link.send(Body::PhoneControls(v1::PhoneControls {
        allowed: true,
        ringer: v1::RingerMode::Vibrate as i32,
        media_volume: 4000,
        torch_available: true,
        brightness: Some(70),
        ..Default::default()
    }));
    let controls = eventually("the controls show", async || {
        let device = s.client.get_state().await.unwrap().devices.remove(0);
        device.controls.available.then_some(device.controls)
    })
    .await;
    assert_eq!(controls.ringer, "vibrate");
    assert_eq!(controls.media_volume, 100);
    assert_eq!(controls.brightness, 70);

    s.client
        .set_phone_control(&s.phone_id, "ring", 1)
        .await
        .unwrap();
    let control = next(&mut s.link, |body| match body {
        Body::SetPhoneControl(msg) => msg.control,
        _ => None,
    })
    .await;
    assert_eq!(control, v1::set_phone_control::Control::Ring(true));

    assert!(
        s.client
            .set_phone_control(&s.phone_id, "media-volume", 101)
            .await
            .is_err()
    );
    assert!(
        s.client
            .set_phone_control(&s.phone_id, "airplane", 1)
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn power_is_off_until_allowed() {
    let mut s = setup().await;
    let allowed = |body| match body {
        Body::DesktopPowerInfo(info) => Some(info.allowed),
        _ => None,
    };
    assert!(!next(&mut s.link, allowed).await);
    assert!(!s.client.get_settings().await.unwrap().power_control);

    // Off, so a phone's request does nothing here: nothing locks this machine.
    let mut lock = v1::DesktopPower::default();
    lock.set_action(v1::DesktopPowerAction::Lock);
    s.link.send(Body::DesktopPower(lock));

    let mut settings = s.client.get_settings().await.unwrap();
    settings.power_control = true;
    s.client.set_settings(&settings).await.unwrap();
    assert!(next(&mut s.link, allowed).await);
    let log = s.client.get_log().await.unwrap();
    assert!(!log.contains("lock asked"), "{log}");
}

fn config_packet(width: u32, height: u32) -> v1::MediaPacket {
    v1::MediaPacket {
        config: true,
        width,
        height,
        data: vec![
            0, 0, 0, 1, 0x67, 0x42, 0, 0x1f, 0xaa, 0, 0, 0, 1, 0x68, 0xce,
        ],
        ..Default::default()
    }
}

fn frame(keyframe: bool, pts_us: i64) -> v1::MediaPacket {
    v1::MediaPacket {
        keyframe,
        pts_us,
        data: vec![0, 0, 1, if keyframe { 0x65 } else { 0x41 }, 1, 2, 3],
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn recording_saves_the_screen() {
    let mut s = setup().await;
    let _pipe = s.client.start_mirror(&s.phone_id).await.unwrap();
    let id = next(&mut s.link, |body| match body {
        Body::MediaStart(start) => Some(start.session_id),
        _ => None,
    })
    .await;
    let queue = Arc::new(FrameQueue::new(media::QUEUE_LIMIT));
    let wire = s.link.wire();
    let sending = queue.clone();
    let session_id = id.clone();
    tokio::spawn(async move {
        let stream = wire.open_bulk().await.unwrap();
        let mut header = v1::MediaHeader {
            session_id,
            width: 320,
            height: 640,
            ..Default::default()
        };
        header.set_kind(v1::MediaKind::Screen);
        header.set_codec(v1::MediaCodec::H264);
        let _ = media::send(stream, header, &sending).await;
    });
    queue.push(config_packet(320, 640));
    queue.push(frame(true, 0));
    eventually("the screen runs", async || {
        (s.client.get_state().await.unwrap().mirror.state == "running").then_some(())
    })
    .await;

    // Not a date: can't climb out of the folder.
    assert!(s.client.start_mirror_recording("../../x").await.is_err());
    s.client
        .start_mirror_recording("2026-11-02 05.35.12")
        .await
        .unwrap();
    assert!(s.client.get_state().await.unwrap().mirror.recording);
    // It asks for something to start the file from.
    let wanted = next(&mut s.link, |body| match body {
        Body::MediaControl(control) => Some(control.request_keyframe),
        _ => None,
    })
    .await;
    assert!(wanted);

    let path = s
        .dir
        .path()
        .join("Downloads/Tawam/Tawam recording 2026-11-02 05.35.12.mp4");
    queue.push(frame(true, 1_000_000));
    queue.push(frame(false, 1_033_000));
    eventually("the file starts", async || path.exists().then_some(())).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let saved = s.client.stop_mirror_recording().await.unwrap();
    assert_eq!(saved, path.display().to_string());
    assert!(!s.client.get_state().await.unwrap().mirror.recording);
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.windows(4).any(|w| w == b"moov"));
    assert!(bytes.windows(4).any(|w| w == b"avcC"));
    s.client.stop_mirror().await.unwrap();
}

/// Opens a media stream of `kind` for the session; packets go in the queue.
fn send_stream(
    link: &PhoneLink,
    session_id: Vec<u8>,
    kind: v1::MediaKind,
    codec: v1::MediaCodec,
    limit: usize,
) -> Arc<FrameQueue> {
    let queue = Arc::new(FrameQueue::new(limit));
    let wire = link.wire();
    let sending = queue.clone();
    tokio::spawn(async move {
        let stream = wire.open_bulk().await.unwrap();
        let mut header = v1::MediaHeader {
            session_id,
            width: 320,
            height: 640,
            ..Default::default()
        };
        header.set_kind(kind);
        header.set_codec(codec);
        let _ = media::send(stream, header, &sending).await;
    });
    queue
}

fn sound_packet(pts_us: i64, data: &[u8]) -> v1::MediaPacket {
    v1::MediaPacket {
        keyframe: true,
        pts_us,
        data: data.to_vec(),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_phones_sound_reaches_the_window_and_the_recording() {
    let mut s = setup().await;
    // Nothing to give sound of yet.
    assert!(s.client.mirror_sound_pipe().await.is_err());
    let _pipe = s.client.start_mirror(&s.phone_id).await.unwrap();
    let id = next(&mut s.link, |body| match body {
        Body::MediaStart(start) => Some(start.session_id),
        _ => None,
    })
    .await;
    let fd = s.client.mirror_sound_pipe().await.unwrap();
    let mut pipe = std::fs::File::from(std::os::fd::OwnedFd::from(fd));
    let video = send_stream(
        &s.link,
        id.clone(),
        v1::MediaKind::Screen,
        v1::MediaCodec::H264,
        media::QUEUE_LIMIT,
    );
    video.push(config_packet(320, 640));
    video.push(frame(true, 0));
    eventually("the screen runs", async || {
        (s.client.get_state().await.unwrap().mirror.state == "running").then_some(())
    })
    .await;

    // The phone says what it's doing about sound.
    assert_eq!(s.client.get_state().await.unwrap().mirror.sound, "");
    let mut info = v1::MediaInfo {
        session_id: id.clone(),
        ..Default::default()
    };
    info.set_sound(v1::MediaSound::On);
    s.link.send(Body::MediaInfo(info));
    eventually("sound said to be on", async || {
        (s.client.get_state().await.unwrap().mirror.sound == "on").then_some(())
    })
    .await;

    // Refused: another session's sound, or the wrong codec. Neither gets in
    // the way of the real one.
    let stray = send_stream(
        &s.link,
        media::new_session_id(),
        v1::MediaKind::ScreenSound,
        v1::MediaCodec::Aac,
        media::SOUND_QUEUE_LIMIT,
    );
    stray.push(sound_packet(0, b"stray"));
    let wrong = send_stream(
        &s.link,
        id.clone(),
        v1::MediaKind::ScreenSound,
        v1::MediaCodec::H264,
        media::SOUND_QUEUE_LIMIT,
    );
    wrong.push(sound_packet(0, b"wrong"));
    tokio::time::sleep(Duration::from_millis(100)).await;

    let sound = send_stream(
        &s.link,
        id.clone(),
        v1::MediaKind::ScreenSound,
        v1::MediaCodec::Aac,
        media::SOUND_QUEUE_LIMIT,
    );
    // Before its config there's nothing to say how to play it: left out.
    sound.push(sound_packet(0, b"early"));
    sound.push(v1::MediaPacket {
        config: true,
        data: vec![0x11, 0x90],
        ..Default::default()
    });
    sound.push(sound_packet(21_000, b"aac!"));
    let (got, mut pipe) = tokio::task::spawn_blocking(move || {
        let mut got = vec![0u8; 11];
        pipe.read_exact(&mut got).unwrap();
        (got, pipe)
    })
    .await
    .unwrap();
    assert_eq!(
        got,
        [
            0xff, 0xf1, 0x4c, 0x80, 0x01, 0x7f, 0xfc, b'a', b'a', b'c', b'!'
        ]
    );

    // A recording has the picture and the sound.
    s.client
        .start_mirror_recording("2026-11-03 01.02.03")
        .await
        .unwrap();
    let path = s
        .dir
        .path()
        .join("Downloads/Tawam/Tawam recording 2026-11-03 01.02.03.mp4");
    video.push(frame(true, 1_000_000));
    eventually("the file starts", async || path.exists().then_some(())).await;
    sound.push(sound_packet(1_021_000, b"more"));
    sound.push(sound_packet(1_042_000, b"more"));
    // Its pipe goes on while it records.
    let (got, mut pipe) = tokio::task::spawn_blocking(move || {
        let mut got = vec![0u8; 22];
        pipe.read_exact(&mut got).unwrap();
        (got, pipe)
    })
    .await
    .unwrap();
    assert_eq!(&got[7..11], b"more");
    s.client.stop_mirror_recording().await.unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.windows(4).any(|w| w == b"mp4a"));
    assert!(bytes.windows(4).any(|w| w == b"avcC"));

    // Sound ending leaves the picture going.
    sound.close();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(s.client.get_state().await.unwrap().mirror.state, "running");

    // The session ending ends the window's pipe.
    s.client.stop_mirror().await.unwrap();
    let rest = tokio::task::spawn_blocking(move || {
        let mut rest = Vec::new();
        pipe.read_to_end(&mut rest).unwrap();
        rest
    })
    .await
    .unwrap();
    assert!(rest.is_empty());
}
