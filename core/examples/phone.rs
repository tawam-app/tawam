//! Developer tool: a headless Tawam phone, for testing desktops (and running
//! inside the Android emulator). State persists in `--state DIR`.
//!
//! ```text
//! phone --state DIR browse [SECONDS]
//! phone --state DIR pair-code ADDRESS CODE
//! phone --state DIR pair-qr 'tawam://pair?...'
//! phone --state DIR ping [ADDRESS]        # reconnect to the paired desktop, ping it
//! phone --state DIR unpair [ADDRESS]
//! phone --state DIR watch [ADDRESS] [SECONDS]  # run the supervised link, print status changes
//! phone --state DIR script ADDRESS SECONDS STEP...  # run steps once connected, print what comes back
//! ```
//! Script steps: `notify:TITLE:TEXT` (a notification with a "Mark read"
//! button that takes a reply), `remove:STEP` (removes the notification step
//! number STEP posted, counting from 0), `dnd:on`, `dnd:off`, `copy:TEXT`,
//! `image:PNG_FILE`, `link:URL`, `file:PATH`, `sleep:SECONDS`,
//! `power:lock`, `power:sleep`, and
//! `sound:AAC_FILE` (ADTS), which goes along with `screen:`, and
//! `screen:H264_FILE`, which answers the desktop's screen mirroring requests
//! by sending the file (H.264, Annex B) at 30 frames a second, over and over;
//! `size:WIDTHxHEIGHT` says the picture's size, which recording needs;
//! `control:ready` says the screen takes taps and typing (printed as they
//! come), else it says control isn't turned on; `camera:H264_FILE` answers
//! camera requests the same way, held at `rotation:DEGREES` (clockwise);
//! `helper-screen:H264_FILE` does the same as an iPhone does: over a helper
//! connection with a key made for the session (docs/protocol.md, "Helper
//! connections"), which goes on if the phone's own link drops.
//! ADDRESS is `IP` or `IP:port`; without one, `ping` uses the last address that
//! worked and mDNS.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tawam_core::Platform;
use tawam_core::discovery::{Browser, parse_manual_address};
use tawam_core::identity::{DeviceId, DeviceIdentity, FileKeyStore, load_or_create};
use tawam_core::link::LinkConfig;
use tawam_core::link::phone::PhoneLink;
use tawam_core::outbox::Outbox;
use tawam_core::pairing::code::PairingCode;
use tawam_core::pairing::invite::PairingInvite;
use tawam_core::protocol::v1::Ping;
use tawam_core::protocol::{Body, LocalInfo};
use tawam_core::transport::phone::Phone;
use tawam_core::transport::session::Session;
use tawam_core::trust::TrustStore;

#[tokio::main]
async fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let state = if args.first().map(String::as_str) == Some("--state") {
        args.remove(0);
        PathBuf::from(args.remove(0))
    } else {
        PathBuf::from("tawam-phone-state")
    };
    let command = args.first().cloned().unwrap_or_default();

    if command == "browse" {
        let seconds = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(5);
        browse(seconds).await;
        return;
    }

    let identity =
        load_or_create(&FileKeyStore::new(state.join("identity.json"))).expect("identity");
    let trust = TrustStore::open(state.join("peers.json")).expect("trust store");
    let mut local = LocalInfo::new("Tawam dev phone", Platform::Android);
    if args.iter().any(|a| a.starts_with("helper-screen:")) {
        local
            .capabilities
            .push(tawam_core::capabilities::MIRROR_HELPER.into());
    }
    let phone = Phone::new(identity, trust, local).expect("endpoint");
    println!("phone {}", phone.id());

    let started = Instant::now();
    match command.as_str() {
        "pair-code" => {
            let addr = parse_manual_address(&args[1]).expect("address");
            let code = PairingCode::parse(&args[2]).expect("6-digit code");
            match phone.pair_with_code(addr, &code).await {
                Ok((peer, session)) => {
                    println!(
                        "paired with {} ({}) in {:?}",
                        peer.name,
                        peer.id,
                        started.elapsed()
                    );
                    session.close().await;
                }
                Err(e) => fail(&format!("pairing failed: {e}")),
            }
        }
        "pair-qr" => {
            let invite = PairingInvite::parse(&args[1]).expect("pairing link");
            match phone.pair_with_invite(&invite).await {
                Ok((peer, session)) => {
                    println!(
                        "paired with {} ({}) in {:?}",
                        peer.name,
                        peer.id,
                        started.elapsed()
                    );
                    session.close().await;
                }
                Err(e) => fail(&format!("pairing failed: {e}")),
            }
        }
        "watch" => {
            let manual = args.get(1).filter(|a| a.parse::<u64>().is_err());
            let seconds: u64 = args.last().and_then(|a| a.parse().ok()).unwrap_or(60);
            watch(phone, manual, seconds).await;
        }
        "script" => {
            let addr = args
                .get(1)
                .unwrap_or_else(|| fail("script needs an address"));
            let seconds: u64 = args
                .get(2)
                .and_then(|a| a.parse().ok())
                .unwrap_or_else(|| fail("script needs SECONDS"));
            script(phone, &state, addr, seconds, &args[3..]).await;
        }
        "ping" | "unpair" => {
            let session = reconnect(&phone, args.get(1)).await;
            println!(
                "connected to {} at {} in {:?}",
                session.peer(),
                session.connection().remote_address(),
                started.elapsed()
            );
            if command == "ping" {
                ping(session).await;
            } else {
                phone.unpair(session).await.expect("unpair");
                println!("unpaired");
            }
        }
        _ => fail("usage: phone [--state DIR] browse|pair-code|pair-qr|ping|unpair ..."),
    }
}

async fn watch(phone: Phone, manual: Option<&String>, seconds: u64) {
    let desktop = phone
        .trusted_peers()
        .first()
        .map(|p| p.id)
        .unwrap_or_else(|| fail("not paired yet"));
    let link = PhoneLink::spawn(
        Arc::new(phone),
        desktop,
        LinkConfig::default(),
        true,
        Outbox::in_memory(),
    );
    if let Some(addr) = manual {
        link.set_manual_addresses(vec![parse_manual_address(addr).expect("address")]);
    }
    let mut status = link.watch_status();
    let started = Instant::now();
    let _ = tokio::time::timeout(Duration::from_secs(seconds), async {
        loop {
            let now = status.borrow_and_update().clone();
            println!("[{:>6.2}s] {now:?}", started.elapsed().as_secs_f64());
            if status.changed().await.is_err() {
                return;
            }
        }
    })
    .await;
    link.shutdown().await;
}

async fn script(phone: Phone, state: &std::path::Path, addr: &str, seconds: u64, steps: &[String]) {
    use tawam_core::clipboard::{self, Image};
    use tawam_core::link::phone::LinkStatus;
    use tawam_core::protocol::v1;
    use tawam_core::transfer::{LocalFile, ReceiveConfig, Transfers, is_file_message};

    let desktop = phone
        .trusted_peers()
        .first()
        .map(|p| p.id)
        .unwrap_or_else(|| fail("not paired yet"));
    let mut link = PhoneLink::spawn(
        Arc::new(phone),
        desktop,
        LinkConfig::default(),
        true,
        Outbox::in_memory(),
    );
    link.set_manual_addresses(vec![parse_manual_address(addr).expect("address")]);
    let mut incoming = link.take_incoming().expect("incoming");
    let started = Instant::now();
    let stamp = move || format!("[{:>6.2}s]", started.elapsed().as_secs_f64());
    // Files go through the transfer engine, as on the phone.
    let (files, mut file_events) = Transfers::spawn(
        link.wire(),
        ReceiveConfig {
            dir: state.join("incoming"),
            state: state.join("transfers.json"),
            enabled: Arc::new(|| true),
            free_space: Arc::new(|_| None),
        },
    );
    tokio::spawn(async move {
        while let Some(event) = file_events.recv().await {
            if !matches!(event, tawam_core::transfer::TransferEvent::Progress { .. }) {
                println!("{} file {event:?}", stamp());
            }
        }
    });
    // Bulk streams: a copied image, or a file's data for the engine.
    let mut bulk = link.take_bulk().expect("bulk");
    let engine = files.clone();
    tokio::spawn(async move {
        while let Some(stream) = bulk.recv().await {
            match clipboard::read_bulk(stream).await {
                Some(clipboard::Bulk::Media(..)) => {}
                Some(clipboard::Bulk::Image(image, _)) => println!(
                    "{} desktop sent a {} image, {} bytes",
                    stamp(),
                    image.mime,
                    image.bytes.len()
                ),
                Some(clipboard::Bulk::File(header, stream)) => engine.header(header, stream),
                None => {}
            }
        }
    });
    let engine = files.clone();
    let screen = steps
        .iter()
        .find_map(|s| s.strip_prefix("screen:"))
        .map(PathBuf::from);
    let sound = steps
        .iter()
        .find_map(|s| s.strip_prefix("sound:"))
        .map(PathBuf::from);
    let size = steps
        .iter()
        .find_map(|s| s.strip_prefix("size:")?.split_once('x'))
        .map(|(w, h)| (w.parse().expect("width"), h.parse().expect("height")))
        .unwrap_or((0, 0));
    let helper_screen = steps
        .iter()
        .find_map(|s| s.strip_prefix("helper-screen:"))
        .map(PathBuf::from);
    // The helper's key, offered and not yet granted.
    let mut offered: Option<(Vec<u8>, DeviceIdentity)> = None;
    let link_status = link.watch_status();
    let camera = steps
        .iter()
        .find_map(|s| s.strip_prefix("camera:"))
        .map(PathBuf::from);
    let rotation: u32 = steps
        .iter()
        .find_map(|s| s.strip_prefix("rotation:"))
        .map_or(0, |r| r.parse().expect("degrees"));
    let control = if steps.iter().any(|s| s == "control:ready") {
        v1::InputControl::Ready
    } else {
        v1::InputControl::NotEnabled
    };
    let wire = link.wire();
    let mut sending: Option<tokio::task::JoinHandle<()>> = None;
    let mut sending_sound: Option<tokio::task::JoinHandle<()>> = None;
    tokio::spawn(async move {
        while let Some(envelope) = incoming.recv().await {
            match envelope.body {
                Some(Body::Pong(_)) | None => {}
                Some(Body::MediaStart(start)) => {
                    println!("{} desktop asks for the screen", stamp());
                    if let Some(old) = sending.take() {
                        old.abort();
                    }
                    if let Some(old) = sending_sound.take() {
                        old.abort();
                    }
                    let kind = start.kind();
                    if helper_screen.is_some() && kind == v1::MediaKind::Screen {
                        let identity = DeviceIdentity::generate().expect("helper key");
                        println!("{} offering helper {}", stamp(), identity.id().short());
                        tawam_core::transfer::Wire::send(
                            &wire,
                            Body::MediaHelper(v1::MediaHelper {
                                session_id: start.session_id.clone(),
                                helper_id: identity.id().as_bytes().to_vec(),
                            }),
                        );
                        offered = Some((start.session_id, identity));
                        continue;
                    }
                    let file = if kind == v1::MediaKind::Camera {
                        &camera
                    } else {
                        &screen
                    };
                    match file {
                        Some(path) if kind == v1::MediaKind::Camera => {
                            let mut info = v1::MediaInfo {
                                session_id: start.session_id.clone(),
                                can_switch: true,
                                rotation,
                                ..Default::default()
                            };
                            info.set_facing(v1::CameraFacing::Back);
                            tawam_core::transfer::Wire::send(&wire, Body::MediaInfo(info));
                            let video = std::fs::read(path).expect("H.264 file");
                            sending = Some(tokio::spawn(send_screen(
                                wire.clone(),
                                start.session_id,
                                video,
                                size,
                                kind,
                            )));
                        }
                        Some(path) => {
                            if let Some(path) = &sound {
                                let adts = std::fs::read(path).expect("AAC file");
                                sending_sound = Some(tokio::spawn(send_sound(
                                    wire.clone(),
                                    start.session_id.clone(),
                                    adts,
                                    control,
                                )));
                            }
                            let video = std::fs::read(path).expect("H.264 file");
                            sending = Some(tokio::spawn(send_screen(
                                wire.clone(),
                                start.session_id,
                                video,
                                size,
                                kind,
                            )));
                        }
                        None => {
                            let mut stop = v1::MediaStop {
                                session_id: start.session_id,
                                ..Default::default()
                            };
                            stop.set_reason(v1::MediaStopReason::Denied);
                            tawam_core::transfer::Wire::send(&wire, Body::MediaStop(stop));
                        }
                    }
                }
                Some(Body::MediaHelperReady(ready)) => {
                    let Some((session_id, identity)) =
                        offered.take().filter(|(id, _)| *id == ready.session_id)
                    else {
                        continue;
                    };
                    let LinkStatus::Connected { addr, .. } = *link_status.borrow() else {
                        continue;
                    };
                    println!(
                        "{} helper granted, {} ms to connect",
                        stamp(),
                        ready.connect_ttl_ms
                    );
                    let path = helper_screen.as_ref().expect("helper screen");
                    let video = std::fs::read(path).expect("H.264 file");
                    sending = Some(tokio::spawn(send_helper_screen(
                        identity, desktop, addr, session_id, video, size,
                    )));
                }
                Some(Body::MediaStop(_)) => {
                    println!("{} desktop stopped the screen", stamp());
                    offered = None;
                    if let Some(old) = sending.take() {
                        old.abort();
                    }
                    if let Some(old) = sending_sound.take() {
                        old.abort();
                    }
                }
                Some(Body::MediaControl(_)) => {}
                Some(body) if is_file_message(&body) => {
                    println!("{} desktop sent {body:?}", stamp());
                    engine.message(body);
                }
                Some(body) => println!("{} desktop sent {body:?}", stamp()),
            }
        }
    });
    let mut status = link.watch_status();
    let connected = tokio::time::timeout(Duration::from_secs(15), async {
        while !matches!(*status.borrow_and_update(), LinkStatus::Connected { .. }) {
            if status.changed().await.is_err() {
                return;
            }
        }
    })
    .await;
    if connected.is_err() {
        fail("couldn't connect");
    }
    println!("{} connected", stamp());
    files.connected();
    for (n, step) in steps.iter().enumerate() {
        let mut parts = step.splitn(3, ':');
        let body = match (parts.next(), parts.next(), parts.next()) {
            (Some("sleep"), Some(s), None) => {
                tokio::time::sleep(Duration::from_secs_f64(s.parse().expect("seconds"))).await;
                continue;
            }
            (Some("dnd"), Some(on), None) => Body::DoNotDisturb(v1::DoNotDisturb {
                on: on == "on",
                changed_at_ms: now_ms(),
                catch_up: false,
            }),
            (Some("notify"), Some(title), text) => {
                Body::NotificationPosted(Box::new(v1::NotificationPosted {
                    key: notification_key(n),
                    app_package: "com.example.chat".into(),
                    app_name: "Chat".into(),
                    title: title.into(),
                    text: text.unwrap_or_default().into(),
                    posted_at_ms: now_ms(),
                    actions: vec![v1::NotificationButton {
                        id: "1".into(),
                        title: "Mark read".into(),
                    }],
                    reply_action_id: "0".into(),
                    ..Default::default()
                }))
            }
            (Some("remove"), Some(posted), None) => {
                Body::NotificationRemoved(v1::NotificationRemoved {
                    key: notification_key(posted.parse().expect("step number")),
                })
            }
            (Some("copy"), Some(text), rest) => {
                let text = match rest {
                    Some(rest) => format!("{text}:{rest}"),
                    None => text.into(),
                };
                clipboard::text_body(text, true)
            }
            (Some("link"), Some(scheme), Some(rest)) => Body::OpenUrl(v1::OpenUrl {
                url: format!("{scheme}:{rest}"),
                sent_at_ms: now_ms(),
            }),
            (Some("image"), Some(path), None) => {
                let image = Image {
                    mime: "image/png".into(),
                    bytes: std::fs::read(path).expect("image file").into(),
                };
                println!("{} sending {step} ({} bytes)", stamp(), image.bytes.len());
                let stream = link.open_bulk().await.expect("bulk stream");
                clipboard::send_image(stream, &image, true)
                    .await
                    .expect("send image");
                println!("{} image sent", stamp());
                continue;
            }
            (Some("power"), Some(action), None) => {
                let mut power = v1::DesktopPower::default();
                power.set_action(match action {
                    "lock" => v1::DesktopPowerAction::Lock,
                    "sleep" => v1::DesktopPowerAction::Sleep,
                    _ => fail(&format!("unknown step {step:?}")),
                });
                Body::DesktopPower(power)
            }
            // Set up before the steps run.
            (
                Some(
                    "screen" | "sound" | "size" | "control" | "camera" | "rotation"
                    | "helper-screen",
                ),
                Some(_),
                None,
            ) => {
                continue;
            }
            (Some("file"), Some(path), None) => {
                let name = std::path::Path::new(path)
                    .file_name()
                    .expect("file name")
                    .to_string_lossy()
                    .into_owned();
                let file = LocalFile::from_path(path, name).expect("file");
                println!("{} sending {step}", stamp());
                files.send(vec![file]);
                continue;
            }
            _ => fail(&format!("unknown step {step:?}")),
        };
        println!("{} sending {step}", stamp());
        link.send(body);
    }
    let left = Duration::from_secs(seconds).saturating_sub(started.elapsed());
    tokio::time::sleep(left).await;
    link.shutdown().await;
}

/// Sends `video` (H.264, Annex B) as a screen or camera at 30 frames a
/// second, from the start again at its end, until aborted.
async fn send_screen(
    wire: tawam_core::link::phone::PhoneWire,
    session_id: Vec<u8>,
    video: Vec<u8>,
    (width, height): (u32, u32),
    kind: tawam_core::protocol::v1::MediaKind,
) {
    use tawam_core::media::{self, FrameQueue, QUEUE_LIMIT};
    use tawam_core::protocol::v1;
    use tawam_core::transfer::Wire;

    let Ok(stream) = wire.open_bulk().await else {
        return;
    };
    let mut header = v1::MediaHeader {
        session_id,
        ..Default::default()
    };
    header.set_kind(kind);
    header.set_codec(v1::MediaCodec::H264);
    let queue = Arc::new(FrameQueue::new(QUEUE_LIMIT));
    let sender = {
        let queue = queue.clone();
        tokio::spawn(async move { media::send(stream, header, &queue).await })
    };
    // Closes the queue when this task is aborted, which finishes the stream.
    struct CloseOnDrop(Arc<FrameQueue>);
    impl Drop for CloseOnDrop {
        fn drop(&mut self) {
            self.0.close();
        }
    }
    let _close = CloseOnDrop(queue.clone());
    play(&queue, &video, (width, height), || sender.is_finished()).await;
    println!("the desktop stopped reading the screen");
}

/// Sends `video` as a screen over a helper connection with `identity`, a key
/// made for session `session_id`, until the desktop stops it or it's aborted.
async fn send_helper_screen(
    identity: DeviceIdentity,
    desktop: DeviceId,
    addr: std::net::SocketAddr,
    session_id: Vec<u8>,
    video: Vec<u8>,
    size: (u32, u32),
) {
    use tawam_core::protocol::v1;
    use tawam_core::transport::media_helper::{HelperControl, HelperLink};

    let info = v1::MediaInfo {
        session_id,
        ..Default::default()
    };
    let link = match HelperLink::connect(&identity, desktop, addr, info).await {
        Ok(link) => link,
        Err(e) => return println!("the helper couldn't connect: {e}"),
    };
    println!("helper {} connected", identity.id().short());
    let queue = match link.open_video(size.0, size.1).await {
        Ok(queue) => queue,
        Err(e) => return println!("the helper couldn't open its stream: {e}"),
    };
    let playing = play(&queue, &video, size, || false);
    tokio::pin!(playing);
    loop {
        tokio::select! {
            () = &mut playing => return println!("the desktop stopped reading the helper"),
            control = link.recv() => match control {
                Ok(HelperControl::Control(control)) if control.late_ms.is_none() => {
                    println!("the desktop sent the helper {control:?}");
                }
                Ok(HelperControl::Control(_)) => {}
                Ok(HelperControl::Stop(reason)) => {
                    return println!("the desktop stopped the helper: {reason:?}");
                }
                Err(e) => return println!("the helper's connection ended: {e}"),
            },
        }
    }
}

/// Pushes `video` (H.264, Annex B) into `queue` at 30 frames a second, from
/// the start again at its end, until the queue closes or `done` says so.
async fn play(
    queue: &tawam_core::media::FrameQueue,
    video: &[u8],
    (width, height): (u32, u32),
    done: impl Fn() -> bool,
) {
    use tawam_core::media::Pushed;
    use tawam_core::protocol::v1;

    let units = nal_units(video);
    let mut pts = 0i64;
    let mut sps = Vec::new();
    loop {
        for unit in &units {
            // The NAL unit type, after the start code.
            let start = if unit.starts_with(&[0, 0, 0, 1]) {
                4
            } else {
                3
            };
            let kind = unit.get(start).map_or(0, |b| b & 0x1f);
            // SPS and PPS go as one config packet, as encoders give them.
            if kind == 7 {
                sps = unit.to_vec();
                continue;
            }
            let packet = v1::MediaPacket {
                pts_us: pts,
                keyframe: kind == 5,
                config: kind == 8,
                data: if kind == 8 {
                    [&sps[..], &unit[..]].concat()
                } else {
                    unit.to_vec()
                },
                width: if kind == 8 { width } else { 0 },
                height: if kind == 8 { height } else { 0 },
            };
            if queue.push(packet) == Pushed::Closed {
                return;
            }
            // A slice: one frame (one slice per frame, as encoders make by default).
            if kind == 1 || kind == 5 {
                pts += 33_333;
                tokio::time::sleep(Duration::from_micros(33_333)).await;
            }
            if done() {
                return;
            }
        }
    }
}

/// Sends `adts` (AAC-LC with ADTS headers, 48 kHz stereo) as a screen's sound in
/// real time, from the start again at its end, until aborted.
async fn send_sound(
    wire: tawam_core::link::phone::PhoneWire,
    session_id: Vec<u8>,
    adts: Vec<u8>,
    control: tawam_core::protocol::v1::InputControl,
) {
    use tawam_core::media::{self, FrameQueue, SOUND_QUEUE_LIMIT};
    use tawam_core::protocol::v1;
    use tawam_core::transfer::Wire;

    let mut info = v1::MediaInfo {
        session_id: session_id.clone(),
        ..Default::default()
    };
    // So the window has a bar, with the sound's button in it.
    info.set_control(control);
    info.set_sound(v1::MediaSound::On);
    Wire::send(&wire, Body::MediaInfo(info));
    let Ok(stream) = wire.open_bulk().await else {
        return;
    };
    let mut header = v1::MediaHeader {
        session_id,
        ..Default::default()
    };
    header.set_kind(v1::MediaKind::ScreenSound);
    header.set_codec(v1::MediaCodec::Aac);
    let queue = Arc::new(FrameQueue::new(SOUND_QUEUE_LIMIT));
    let sender = {
        let queue = queue.clone();
        tokio::spawn(async move { media::send(stream, header, &queue).await })
    };
    queue.push(v1::MediaPacket {
        config: true,
        data: vec![0x11, 0x90],
        ..Default::default()
    });
    // 1024 samples at 48 kHz.
    const FRAME_US: u64 = 21_333;
    let started = std::time::Instant::now();
    let mut frames = 0u64;
    loop {
        let mut at = 0;
        while at + 7 <= adts.len() {
            let header = &adts[at..at + 7];
            let len = ((header[3] & 3) as usize) << 11
                | (header[4] as usize) << 3
                | (header[5] as usize) >> 5;
            let packet = v1::MediaPacket {
                pts_us: (frames * FRAME_US) as i64,
                keyframe: true,
                data: adts[at + 7..at + len].to_vec(),
                ..Default::default()
            };
            if queue.push(packet) == media::Pushed::Closed || sender.is_finished() {
                return;
            }
            at += len;
            frames += 1;
            let due = started + Duration::from_micros(frames * FRAME_US);
            tokio::time::sleep_until(due.into()).await;
        }
    }
}

/// `video` split before each start code (00 00 01 or 00 00 00 01).
fn nal_units(video: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= video.len() {
        if video[i..i + 3] == [0, 0, 1] {
            starts.push(if i > 0 && video[i - 1] == 0 { i - 1 } else { i });
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, &s)| &video[s..starts.get(n + 1).copied().unwrap_or(video.len())])
        .collect()
}

fn notification_key(step: usize) -> String {
    format!("0|com.example.chat|{step}|null|10123")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

async fn reconnect(phone: &Phone, manual: Option<&String>) -> Session {
    let desktop = phone
        .trusted_peers()
        .first()
        .map(|p| p.id)
        .unwrap_or_else(|| fail("not paired yet"));
    let manual: Vec<_> = manual
        .map(|a| parse_manual_address(a).expect("address"))
        .into_iter()
        .collect();
    let mut discovered = Vec::new();
    if manual.is_empty() {
        // Look briefly; the last known address is tried first anyway.
        if let Ok(mut browser) = Browser::start() {
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                while let Some(found) = browser.next().await {
                    if found.is(&desktop) {
                        discovered = found.addrs;
                        break;
                    }
                }
            })
            .await;
        }
    }
    phone
        .reconnect(desktop, &manual, &discovered)
        .await
        .unwrap_or_else(|e| fail(&format!("couldn't connect: {e}")))
}

async fn ping(mut session: Session) {
    for nonce in 1..=3u64 {
        let sent = Instant::now();
        session
            .send(Body::Ping(Ping { nonce }))
            .await
            .expect("send");
        match session.recv().await.expect("reply").body {
            Some(Body::Pong(pong)) if pong.nonce == nonce => {
                println!("pong {nonce} in {:?}", sent.elapsed());
            }
            other => fail(&format!("unexpected reply {other:?}")),
        }
    }
    session.close().await;
}

async fn browse(seconds: u64) {
    let mut browser = Browser::start().expect("mDNS");
    println!("browsing for {seconds} s...");
    let _ = tokio::time::timeout(Duration::from_secs(seconds), async {
        while let Some(found) = browser.next().await {
            println!(
                "found {} \"{}\" at {:?}",
                found.short_id, found.name, found.addrs
            );
        }
    })
    .await;
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(1)
}
