//! Capabilities on a real link: old and new builds, the marker, unknown names,
//! and a feature that isn't sent when the peer doesn't list it.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tawam_core::Platform;
use tawam_core::capabilities::{self, MARKER};
use tawam_core::clipboard;
use tawam_core::identity::DeviceIdentity;
use tawam_core::link::desktop::{DesktopEvent, DesktopHub};
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::link::{Heartbeat, LinkConfig};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::{Body, LocalInfo};
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::phone::Phone;
use tawam_core::trust::TrustStore;
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;

const LOCALHOST: std::net::IpAddr = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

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

fn local(name: &str, platform: Platform, caps: Option<Vec<String>>) -> LocalInfo {
    let mut info = LocalInfo::new(name, platform);
    if let Some(caps) = caps {
        info.capabilities = caps;
    }
    info
}

/// Empty capabilities: a build from before them.
fn legacy(name: &str, platform: Platform) -> LocalInfo {
    local(name, platform, Some(Vec::new()))
}

struct Pair {
    _dir: TempDir,
    hub: Arc<DesktopHub>,
    events: UnboundedReceiver<DesktopEvent>,
    link: PhoneLink,
}

impl Pair {
    async fn connect(phone: LocalInfo, desktop: LocalInfo) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let desktop_id = DeviceIdentity::generate().unwrap();
        let desktop = Arc::new(
            Desktop::bind(
                DeviceIdentity::from_parts(
                    desktop_id.cert_der().to_vec(),
                    desktop_id.key_der().to_vec(),
                )
                .unwrap(),
                TrustStore::open(dir.path().join("desktop.json")).unwrap(),
                desktop,
                SocketAddr::new(LOCALHOST, 0),
            )
            .unwrap(),
        );
        let phone = Arc::new(
            Phone::new(
                DeviceIdentity::generate().unwrap(),
                TrustStore::open(dir.path().join("phone.json")).unwrap(),
                phone,
            )
            .unwrap(),
        );
        let invite = desktop.open_pairing(vec![LOCALHOST]).unwrap();
        let (hub, mut events) = DesktopHub::spawn(
            desktop.clone(),
            config(),
            Outbox::open(dir.path().join("d-outbox")),
        );
        let (peer, session) = phone.pair_with_invite(&invite).await.unwrap();
        session.close().await;
        desktop.confirm(&phone.id()).unwrap();
        // Pairing, then the pairing connection closing.
        let _ = next(&mut events).await;
        let _ = next(&mut events).await;
        let link = PhoneLink::spawn(
            phone,
            peer.id,
            config(),
            false,
            Outbox::open(dir.path().join("p-outbox")),
        );
        status_connected(&link).await;
        loop {
            if matches!(next(&mut events).await, DesktopEvent::Connected { .. }) {
                break;
            }
        }
        Self {
            _dir: dir,
            hub,
            events,
            link,
        }
    }
}

async fn next(events: &mut UnboundedReceiver<DesktopEvent>) -> DesktopEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("desktop event within 5 s")
        .expect("hub running")
}

async fn status_connected(link: &PhoneLink) {
    let mut watch = link.watch_status();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(
                watch.borrow_and_update().clone(),
                LinkStatus::Connected { .. }
            ) {
                return;
            }
            watch.changed().await.expect("link running");
        }
    })
    .await
    .expect("connected");
}

async fn clipboard_reaches_desktop(pair: &mut Pair, text: &str) -> bool {
    pair.link.send(clipboard::text_body(text.to_string(), true));
    let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return false;
        }
        match tokio::time::timeout(left, pair.events.recv()).await {
            Ok(Some(DesktopEvent::Message { envelope, .. })) => {
                if let Some(Body::ClipboardSet(set)) = envelope.body {
                    return set.text == text;
                }
            }
            Ok(Some(_)) => {}
            _ => return false,
        }
    }
}

#[tokio::test]
async fn new_phone_and_new_desktop_share_clipboard() {
    let mut pair = Pair::connect(
        local("Pixel", Platform::Android, None),
        local("Desk", Platform::Linux, None),
    )
    .await;
    assert!(clipboard_reaches_desktop(&mut pair, "hello").await);
    assert!(pair.link.supports(capabilities::CLIPBOARD_TEXT));
}

#[tokio::test]
async fn old_phone_and_new_desktop_keep_clipboard() {
    let mut pair = Pair::connect(
        legacy("Pixel", Platform::Android),
        local("Desk", Platform::Linux, None),
    )
    .await;
    assert!(clipboard_reaches_desktop(&mut pair, "from old phone").await);
}

#[tokio::test]
async fn new_phone_and_old_desktop_keep_clipboard() {
    let mut pair = Pair::connect(
        local("Pixel", Platform::Android, None),
        legacy("Desk", Platform::Linux),
    )
    .await;
    assert!(clipboard_reaches_desktop(&mut pair, "to old desktop").await);
}

#[tokio::test]
async fn marker_only_phone_is_not_legacy() {
    let mut pair = Pair::connect(
        local("iPhone", Platform::Ios, Some(vec![MARKER.into()])),
        local("Desk", Platform::Linux, None),
    )
    .await;
    assert!(!pair.link.supports(capabilities::CLIPBOARD_TEXT));
    assert!(!clipboard_reaches_desktop(&mut pair, "should not arrive").await);
    let peer = pair.hub.connected().into_iter().next().unwrap();
    let caps = pair.hub.peer_capabilities(&peer);
    assert_eq!(caps, [MARKER]);
    assert!(!pair.hub.supports(&peer, capabilities::NOTIFY));
    assert!(!pair.hub.supports(&peer, capabilities::BATTERY));
    assert!(!pair.hub.supports(&peer, capabilities::PHONE_RINGER));
}

#[tokio::test]
async fn iphone_clipboard_and_files_reach_the_desktop() {
    let mut pair = Pair::connect(
        local("iPhone", Platform::Ios, Some(capabilities::ios())),
        local("Desk", Platform::Linux, None),
    )
    .await;
    assert!(pair.link.supports(capabilities::CLIPBOARD_TEXT));
    assert!(pair.link.supports(capabilities::FILES));
    assert!(pair.link.supports(capabilities::LINKS));
    assert!(!pair.link.supports(capabilities::NOTIFY));
    assert!(clipboard_reaches_desktop(&mut pair, "from iphone").await);
}

#[tokio::test]
async fn unknown_names_grant_nothing_but_known_ones_work() {
    let mut pair = Pair::connect(
        local(
            "Pixel",
            Platform::Android,
            Some(vec![
                MARKER.into(),
                "made.up/1".into(),
                capabilities::CLIPBOARD_TEXT.into(),
            ]),
        ),
        local("Desk", Platform::Linux, None),
    )
    .await;
    assert!(pair.link.supports(capabilities::CLIPBOARD_TEXT));
    assert!(!pair.link.supports(capabilities::FILES));
    assert!(clipboard_reaches_desktop(&mut pair, "known").await);
    pair.link.send(Body::FileOffer(
        tawam_core::protocol::v1::FileOffer::default(),
    ));
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Ok(event) = pair.events.try_recv() {
        if let DesktopEvent::Message { envelope, .. } = event {
            assert!(
                !matches!(envelope.body, Some(Body::FileOffer(_))),
                "files aren't supported, so the offer must not arrive"
            );
        }
    }
}

#[tokio::test]
async fn unsupported_clipboard_is_not_sent_from_the_desktop() {
    let mut pair = Pair::connect(
        local("iPhone", Platform::Ios, Some(vec![MARKER.into()])),
        local("Desk", Platform::Linux, None),
    )
    .await;
    let peer = pair.hub.connected().into_iter().next().unwrap();
    assert!(
        !pair
            .hub
            .send(&peer, clipboard::text_body("nope".into(), true))
    );
    let got = tokio::time::timeout(Duration::from_millis(300), pair.link.recv()).await;
    assert!(got.is_err(), "the phone must not receive clipboard text");
}

#[tokio::test]
async fn a_phone_that_is_away_refuses_nothing() {
    let pair = Pair::connect(
        local("iPhone", Platform::Ios, Some(vec![MARKER.into()])),
        local("Desk", Platform::Linux, None),
    )
    .await;
    let peer = pair.hub.connected().into_iter().next().unwrap();
    assert!(pair.hub.refuses(&peer, capabilities::LINKS));
    let hub = pair.hub.clone();
    pair.link.shutdown().await;
    for _ in 0..200 {
        if hub.connected().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!hub.supports(&peer, capabilities::LINKS));
    assert!(!hub.refuses(&peer, capabilities::LINKS));
}
