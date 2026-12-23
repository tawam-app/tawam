//! Developer tool: a headless Tawam desktop for testing against phones and the
//! `phone` example. Advertises over mDNS, opens code or QR pairing, and runs a
//! `DesktopHub` (heartbeats, auto-forget on unpair), printing every event.
//!
//! Once a phone is connected, stdin takes:
//! `send PATH` (a file to the phone), `link URL`, `clip TEXT` (clipboard text
//! on the wire; this does not read the Mac clipboard). Received files go in
//! `--state/incoming`. Names and clipboard contents are not printed.
//!
//! And for the phone's camera: `camera [front|back]` (asks for it),
//! `facing front|back`, `key` (a keyframe) and `stop`. Each media stream's
//! H.264 is saved as `--state/camera-N.h264` (Annex B, as it came).
//!
//! ```text
//! cargo run -p tawam-core --example desktop -- --state /tmp/tawam-desk [--port 47120] [--code | --qr HOST]... [--auto-confirm]
//! ```

use std::collections::HashMap;
use std::io::BufRead;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tawam_core::Platform;
use tawam_core::clipboard::{self, Clip};
use tawam_core::discovery::{Advertisement, Advertiser};
use tawam_core::identity::{DeviceId, FileKeyStore, load_or_create};
use tawam_core::link::LinkConfig;
use tawam_core::link::desktop::{DesktopEvent, DesktopHub};
use tawam_core::media::{self, FrameQueue};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::{Body, LocalInfo, v1};
use tawam_core::transfer::{
    DesktopWire, LocalFile, ReceiveConfig, TransferEvent, Transfers, is_file_message,
};
use tawam_core::transport::DEFAULT_PORT;
use tawam_core::transport::desktop::Desktop;
use tawam_core::trust::TrustStore;

struct Args {
    state: PathBuf,
    port: u16,
    code: bool,
    qr_hosts: Vec<IpAddr>,
    auto_confirm: bool,
}

fn parse_args() -> Args {
    let mut args = Args {
        state: PathBuf::from("tawam-desktop-state"),
        port: DEFAULT_PORT,
        code: false,
        qr_hosts: Vec::new(),
        auto_confirm: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--state" => args.state = it.next().expect("--state DIR").into(),
            "--port" => args.port = it.next().expect("--port N").parse().expect("port"),
            "--code" => args.code = true,
            "--qr" => args
                .qr_hosts
                .push(it.next().expect("--qr HOST").parse().expect("IP address")),
            "--auto-confirm" => args.auto_confirm = true,
            other => panic!("unknown argument {other}"),
        }
    }
    args
}

#[tokio::main]
async fn main() {
    let args = parse_args();
    std::fs::create_dir_all(&args.state).expect("state dir");
    std::fs::create_dir_all(args.state.join("incoming")).expect("incoming dir");
    let identity =
        load_or_create(&FileKeyStore::new(args.state.join("identity.json"))).expect("identity");
    let trust = TrustStore::open(args.state.join("peers.json")).expect("trust store");
    let id = identity.id();
    let desktop = Arc::new(
        Desktop::bind(
            identity,
            trust,
            LocalInfo::new("Tawam dev desktop", Platform::Linux),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), args.port),
        )
        .expect("bind"),
    );
    let port = desktop.local_addr().expect("address").port();
    println!("desktop {id} listening on UDP {port}");

    let _advertiser = Advertiser::start(&Advertisement {
        id,
        name: "Tawam dev desktop".into(),
        platform: Platform::Linux,
        port,
    })
    .map_err(|e| eprintln!("mDNS unavailable: {e}"))
    .ok();

    if args.code {
        println!("pairing code: {}", desktop.open_code_pairing().as_str());
    }
    if !args.qr_hosts.is_empty() {
        let invite = desktop.open_pairing(args.qr_hosts).expect("invite");
        println!("pairing link: {}", invite.to_uri());
    }

    let (hub, mut events) = DesktopHub::spawn(desktop, LinkConfig::default(), Outbox::in_memory());
    let engines: Engines = Arc::new(Mutex::new(HashMap::new()));
    let current: Arc<Mutex<Option<DeviceId>>> = Arc::new(Mutex::new(None));
    // The camera session asked for last, and how many streams came.
    let mut camera_session: Option<Vec<u8>> = None;
    let streams = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::Builder::new()
        .name("desktop-stdin".into())
        .spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                if cmd_tx.send(line).is_err() {
                    break;
                }
            }
        })
        .ok();

    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { break };
                match event {
                    DesktopEvent::Paired(peer) if args.auto_confirm => {
                        hub.desktop().confirm(&peer.id).expect("confirm");
                        println!("paired and confirmed: {} ({})", peer.name, peer.id);
                        // The pairing connection stays up as the link: no
                        // `Connected` follows it.
                        start_transfers(&hub, peer.id, &args.state, &engines, &current);
                    }
                    DesktopEvent::Connected { peer, confirmed: true } => {
                        start_transfers(&hub, peer, &args.state, &engines, &current);
                        println!("Connected {{ peer: {peer}, confirmed: true }}");
                    }
                    DesktopEvent::Disconnected { peer } => {
                        if let Some(engine) = engines.lock().expect("lock").get(&peer) {
                            engine.disconnected();
                        }
                        println!("Disconnected {{ peer: {peer} }}");
                    }
                    DesktopEvent::Message { peer, envelope } => {
                        if let Some(body) = envelope.body {
                            if is_file_message(&body) {
                                if let Some(engine) = engines.lock().expect("lock").get(&peer) {
                                    engine.message(body);
                                }
                            } else {
                                match body {
                                    Body::ClipboardSet(set) => {
                                        let (clip, _) = clipboard::from_set(set);
                                        match clip {
                                            Clip::Text(text) => {
                                                println!("clipboard text, {} bytes", text.len());
                                            }
                                            Clip::Image(image) => {
                                                println!(
                                                    "clipboard image, {} bytes",
                                                    image.bytes.len()
                                                );
                                            }
                                        }
                                    }
                                    Body::OpenUrl(_) => println!("link received"),
                                    Body::MediaStop(stop) => {
                                        println!(
                                            "media stop: session {}, {:?}",
                                            short_hex(&stop.session_id),
                                            stop.reason()
                                        );
                                    }
                                    Body::MediaInfo(info) => {
                                        println!(
                                            "media info: session {}, {:?}, can switch {}, rotation {}",
                                            short_hex(&info.session_id),
                                            info.facing(),
                                            info.can_switch,
                                            info.rotation
                                        );
                                    }
                                    other => println!("message from {peer}: {other:?}"),
                                }
                            }
                        }
                    }
                    DesktopEvent::Bulk { peer, stream } => {
                        let engine = engines.lock().expect("lock").get(&peer).cloned();
                        let (state, streams) = (args.state.clone(), streams.clone());
                        let hub = hub.clone();
                        tokio::spawn(async move {
                            match clipboard::read_bulk(stream).await {
                                Some(clipboard::Bulk::File(header, stream)) => {
                                    if let Some(engine) = engine {
                                        engine.header(header, stream);
                                    }
                                }
                                Some(clipboard::Bulk::Image(image, _)) => {
                                    println!("clipboard image, {} bytes", image.bytes.len());
                                }
                                Some(clipboard::Bulk::Media(header, stream)) => {
                                    let n = streams.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                                    let path = state.join(format!("camera-{n}.h264"));
                                    save_media(hub, peer, header, stream, path).await;
                                }
                                None => {}
                            }
                        });
                    }
                    other => println!("{other:?}"),
                }
            }
            Some(line) = cmd_rx.recv() => {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let Some(peer) = *current.lock().expect("lock") else {
                    eprintln!("no phone connected");
                    continue;
                };
                if let Some(path) = line.strip_prefix("send ") {
                    let path = path.trim();
                    let name = PathBuf::from(path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file".into());
                    match LocalFile::from_path(path, name) {
                        Ok(file) => {
                            if let Some(engine) = engines.lock().expect("lock").get(&peer) {
                                let n = engine.send(vec![file]).len();
                                println!("sending {n} transfer(s)");
                            }
                        }
                        Err(_) => eprintln!("couldn't open that file"),
                    }
                } else if let Some(url) = line.strip_prefix("link ") {
                    let ok = hub.send(
                        &peer,
                        Body::OpenUrl(tawam_core::protocol::v1::OpenUrl {
                            url: url.trim().into(),
                            sent_at_ms: 0,
                        }),
                    );
                    println!("link {}", if ok { "sent" } else { "not sent" });
                } else if let Some(text) = line.strip_prefix("clip ") {
                    let ok = hub.send(&peer, clipboard::text_body(text.to_string(), true));
                    println!("clipboard {}", if ok { "sent" } else { "not sent" });
                } else if line == "camera" || line.starts_with("camera ") {
                    let id = media::new_session_id();
                    let mut start = v1::MediaStart {
                        session_id: id.clone(),
                        max_size: media::CAMERA_MAX_SIZE,
                        ..Default::default()
                    };
                    start.set_kind(v1::MediaKind::Camera);
                    start.set_facing(facing(line.strip_prefix("camera ").unwrap_or("")));
                    let ok = hub.send(&peer, Body::MediaStart(start));
                    println!(
                        "camera asked: session {}, {}",
                        short_hex(&id),
                        if ok { "sent" } else { "not sent" }
                    );
                    camera_session = Some(id);
                } else if let Some(session_id) = camera_session.clone().filter(|_| {
                    line == "key" || line == "stop" || line.starts_with("facing ")
                }) {
                    let body = if line == "stop" {
                        camera_session = None;
                        let mut stop = v1::MediaStop {
                            session_id,
                            ..Default::default()
                        };
                        stop.set_reason(v1::MediaStopReason::User);
                        Body::MediaStop(stop)
                    } else {
                        let mut control = v1::MediaControl {
                            session_id,
                            request_keyframe: line == "key",
                            ..Default::default()
                        };
                        if let Some(name) = line.strip_prefix("facing ") {
                            control.set_facing(facing(name));
                        }
                        Body::MediaControl(control)
                    };
                    let ok = hub.send(&peer, body);
                    println!("{line}: {}", if ok { "sent" } else { "not sent" });
                } else {
                    eprintln!(
                        "commands: send PATH | link URL | clip TEXT | camera [front|back] | facing front|back | key | stop"
                    );
                }
            }
        }
    }
}

type Engines = Arc<Mutex<HashMap<DeviceId, Transfers>>>;

fn facing(name: &str) -> v1::CameraFacing {
    match name.trim() {
        "front" => v1::CameraFacing::Front,
        "back" => v1::CameraFacing::Back,
        _ => v1::CameraFacing::Unspecified,
    }
}

/// The start of a session ID, to tell sessions apart in the output.
fn short_hex(id: &[u8]) -> String {
    id.iter().take(4).map(|b| format!("{b:02x}")).collect()
}

/// Saves a media stream's H.264 to `path` as it comes, asking for a
/// keyframe when frames had to be dropped, and prints what came.
async fn save_media(
    hub: Arc<DesktopHub>,
    peer: DeviceId,
    header: v1::MediaHeader,
    stream: quinn::RecvStream,
    path: PathBuf,
) {
    let session = short_hex(&header.session_id);
    println!(
        "media stream: session {session}, {:?}, {}×{}, saving to {}",
        header.kind(),
        header.width,
        header.height,
        path.display()
    );
    if !media::supported(&header) {
        media::refuse(stream);
        return;
    }
    let queue = Arc::new(FrameQueue::new(media::QUEUE_LIMIT));
    let writer = {
        let queue = queue.clone();
        let session = session.clone();
        tokio::spawn(async move {
            let Ok(mut file) = std::fs::File::create(&path) else {
                eprintln!("can't write {}", path.display());
                queue.close();
                return;
            };
            let (mut frames, mut keyframes, mut configs) = (0u64, 0u64, 0u64);
            while let Some(packet) = queue.pop().await {
                use std::io::Write;
                if file.write_all(&packet.data).is_err() {
                    break;
                }
                if packet.config {
                    configs += 1;
                    println!(
                        "media config: session {session}, {}×{}",
                        packet.width, packet.height
                    );
                    continue;
                }
                frames += 1;
                keyframes += u64::from(packet.keyframe);
                if frames % 30 == 0 {
                    println!("media frames: session {session}, {frames}");
                }
            }
            println!(
                "media stream ended: session {session}, {frames} frames, {keyframes} keyframes, {configs} configs"
            );
        })
    };
    let id = header.session_id.clone();
    let result = media::receive(
        stream,
        &queue,
        || {
            hub.send(
                &peer,
                Body::MediaControl(v1::MediaControl {
                    session_id: id.clone(),
                    request_keyframe: true,
                    ..Default::default()
                }),
            );
        },
        |_| {},
    )
    .await;
    if let Err(e) = result {
        println!("media stream failed: session {session}: {e}");
    }
    queue.close();
    let _ = writer.await;
}

/// A transfer engine for a confirmed, connected phone; it becomes the one
/// stdin commands go to. Prints progress without names.
fn start_transfers(
    hub: &Arc<DesktopHub>,
    peer: DeviceId,
    state: &std::path::Path,
    engines: &Engines,
    current: &Arc<Mutex<Option<DeviceId>>>,
) {
    *current.lock().expect("lock") = Some(peer);
    let (engine, mut file_events) = Transfers::spawn(
        DesktopWire {
            hub: hub.clone(),
            peer,
        },
        ReceiveConfig {
            dir: state.join("incoming"),
            state: state.join("transfers.json"),
            enabled: Arc::new(|| true),
            free_space: Arc::new(|_| None),
        },
    );
    engine.connected();
    engines.lock().expect("lock").insert(peer, engine);
    tokio::spawn(async move {
        while let Some(event) = file_events.recv().await {
            match event {
                TransferEvent::Progress { .. } => {}
                TransferEvent::Saved { .. } => println!("file received"),
                TransferEvent::Finished { failed, .. } => {
                    println!("transfer finished, {failed} skipped");
                }
                TransferEvent::Started { files, total, .. } => {
                    println!("transfer started, {files} file(s), {total} bytes");
                }
                TransferEvent::Stopped { .. } => println!("transfer stopped"),
            }
        }
    });
}
