//! Developer tool: a headless Tawam desktop for testing against phones and the
//! `phone` example. Advertises over mDNS, opens code or QR pairing, and runs a
//! `DesktopHub` (heartbeats, auto-forget on unpair), printing every event.
//!
//! Once a phone is connected, stdin takes:
//! `send PATH` (a file to the phone), `link URL`, `clip TEXT` (clipboard text
//! on the wire; this does not read the Mac clipboard). Received files go in
//! `--state/incoming`. Names and clipboard contents are not printed.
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
use tawam_core::outbox::Outbox;
use tawam_core::protocol::{Body, LocalInfo};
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
                                    other => println!("message from {peer}: {other:?}"),
                                }
                            }
                        }
                    }
                    DesktopEvent::Bulk { peer, stream } => {
                        let engine = engines.lock().expect("lock").get(&peer).cloned();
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
                                Some(clipboard::Bulk::Media(..)) | None => {}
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
                } else {
                    eprintln!("commands: send PATH | link URL | clip TEXT");
                }
            }
        }
    }
}

type Engines = Arc<Mutex<HashMap<DeviceId, Transfers>>>;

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
