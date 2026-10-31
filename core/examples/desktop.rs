//! Developer tool: a headless Tawam desktop for testing against phones and the
//! `phone` example. Advertises over mDNS, opens code or QR pairing, and runs a
//! `DesktopHub` (heartbeats, auto-forget on unpair), printing every event.
//!
//! ```text
//! cargo run -p tawam-core --example desktop -- --state /tmp/tawam-desk [--port 47120] [--code | --qr HOST]... [--auto-confirm]
//! ```

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use tawam_core::Platform;
use tawam_core::discovery::{Advertisement, Advertiser};
use tawam_core::identity::{FileKeyStore, load_or_create};
use tawam_core::link::LinkConfig;
use tawam_core::link::desktop::{DesktopEvent, DesktopHub};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::LocalInfo;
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
    while let Some(event) = events.recv().await {
        match &event {
            DesktopEvent::Paired(peer) if args.auto_confirm => {
                hub.desktop().confirm(&peer.id).expect("confirm");
                println!("paired and confirmed: {} ({})", peer.name, peer.id);
            }
            DesktopEvent::Message { peer, envelope } => {
                println!("message from {peer}: {envelope:?}")
            }
            other => println!("{other:?}"),
        }
    }
}
