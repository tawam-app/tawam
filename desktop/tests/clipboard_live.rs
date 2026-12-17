//! Clipboard sync against this session's real clipboard: a `tawamd` daemon and
//! an in-process phone, with KDE's Klipper standing in for another app. It
//! changes the clipboard (and puts the old text back), so it's opt-in:
//!
//! ```sh
//! cargo test -p tawam-desktop --test clipboard_live -- --ignored
//! ```
//!
//! Needs a Wayland session with data-control (KDE Plasma) and `qdbus`.

use std::net::SocketAddr;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use tawam_core::Platform;
use tawam_core::identity::DeviceIdentity;
use tawam_core::link::LinkConfig;
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::{Body, LocalInfo, v1};
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::phone::Phone;
use tawam_core::trust::TrustStore;
use tawam_desktop::daemon::Daemon;

fn klipper(args: &[&str]) -> String {
    let out = Command::new("qdbus")
        .args(["org.kde.klipper", "/klipper"])
        .args(args)
        .output()
        .expect("qdbus (KDE) is needed");
    String::from_utf8_lossy(&out.stdout)
        .trim_end_matches('\n')
        .to_string()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses the real desktop clipboard"]
async fn desktop_and_phone_share_the_clipboard() {
    let saved = klipper(&["getClipboardContents"]);

    let desktop_dir = tempfile::tempdir().unwrap();
    let desktop = Desktop::bind(
        DeviceIdentity::generate().unwrap(),
        TrustStore::open(desktop_dir.path().join("peers.json")).unwrap(),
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
    daemon.watch_clipboard().expect("data-control clipboard");

    let phone_dir = tempfile::tempdir().unwrap();
    let phone = Arc::new(
        Phone::new(
            DeviceIdentity::generate().unwrap(),
            TrustStore::open(phone_dir.path().join("peers.json")).unwrap(),
            LocalInfo::new("Test phone", Platform::Android),
        )
        .unwrap(),
    );
    let (peer, session) = phone.pair_with_code(addr, &code).await.unwrap();
    session.close().await;
    daemon.confirm(&phone.id().to_hex()).unwrap();
    let mut link = PhoneLink::spawn(
        phone.clone(),
        peer.id,
        LinkConfig::default(),
        false,
        Outbox::in_memory(),
    );
    link.set_manual_addresses(vec![addr]);
    tokio::time::timeout(
        Duration::from_secs(5),
        link.watch_status()
            .wait_for(|s| matches!(s, LinkStatus::Connected { .. })),
    )
    .await
    .unwrap()
    .unwrap();
    // Let the daemon see the connection before copying.
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Desktop → phone: another app copies.
    let copied = format!("copied on the desktop {}", std::process::id());
    klipper(&["setClipboardContents", &copied]);
    let received = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(Body::ClipboardSet(set)) = link.recv().await.and_then(|e| e.body) {
                return set.text;
            }
        }
    })
    .await
    .expect("the phone got the copy");
    assert_eq!(received, copied);

    // Phone → desktop: another app can paste it, and it isn't sent back.
    let from_phone = format!("copied on the phone {} مرحبا", std::process::id());
    link.send(Body::ClipboardSet(v1::ClipboardSet {
        text: from_phone.clone(),
        manual: false,
    }));
    let mut pasted = String::new();
    for _ in 0..50 {
        pasted = klipper(&["getClipboardContents"]);
        if pasted == from_phone {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(pasted, from_phone);
    let echo = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(Body::ClipboardSet(set)) = link.recv().await.and_then(|e| e.body) {
                return set.text;
            }
        }
    })
    .await;
    assert!(echo.is_err(), "echoed back: {echo:?}");

    // "Send clipboard": what's on it now goes again when asked.
    daemon.send_clipboard(&phone.id().to_hex()).unwrap();
    let resent = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(Body::ClipboardSet(set)) = link.recv().await.and_then(|e| e.body) {
                return set.text;
            }
        }
    })
    .await
    .expect("sent when asked");
    assert_eq!(resent, from_phone);

    let log = daemon.export_log();
    assert_eq!(log.matches(") sent to ").count(), 2, "{log}");
    assert!(log.contains("clipboard text from"), "{log}");
    assert!(
        !log.contains(&copied) && !log.contains(&from_phone),
        "no contents in the log"
    );

    daemon.shutdown();
    klipper(&["setClipboardContents", &saved]);
}
