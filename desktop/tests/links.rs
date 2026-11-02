//! Links through `tawamd`, end to end on a private bus: a phone's link is
//! asked about (a notification whose Open reaches the OpenURI portal), opened
//! at once or ignored as the setting says, and a D-Bus client sends a link to
//! the phone.
//! Linux only: these run a private dbus-daemon.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
use tawam_desktop::dbus::{self, BUS_NAME, TawamProxy};
use zbus::interface;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

mod common;
use common::PrivateBus;

const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFY_IFACE: &str = "org.freedesktop.Notifications";

#[derive(Default)]
struct Seen {
    /// (id, icon, summary, body, actions)
    notes: Vec<(u32, String, String, String, Vec<String>)>,
    opened: Vec<String>,
    closed: Vec<u32>,
}

struct FakeNotifications {
    seen: Arc<Mutex<Seen>>,
}

#[interface(name = "org.freedesktop.Notifications")]
impl FakeNotifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        _app_name: String,
        _replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        _hints: HashMap<String, OwnedValue>,
        _expire_timeout: i32,
    ) -> u32 {
        let mut seen = self.seen.lock().unwrap();
        let id = seen.notes.len() as u32 + 1;
        seen.notes.push((id, app_icon, summary, body, actions));
        id
    }

    fn close_notification(&self, id: u32) {
        self.seen.lock().unwrap().closed.push(id);
    }

    fn get_capabilities(&self) -> Vec<String> {
        vec!["actions".into(), "body".into()]
    }
}

struct FakePortal {
    seen: Arc<Mutex<Seen>>,
}

#[interface(name = "org.freedesktop.portal.OpenURI")]
impl FakePortal {
    #[zbus(name = "OpenURI")]
    fn open_uri(
        &self,
        _parent_window: String,
        uri: String,
        _options: HashMap<String, OwnedValue>,
    ) -> OwnedObjectPath {
        self.seen.lock().unwrap().opened.push(uri);
        OwnedObjectPath::try_from("/org/freedesktop/portal/desktop/request/1/t").unwrap()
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

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn open_url(url: &str, sent_at_ms: i64) -> Body {
    Body::OpenUrl(v1::OpenUrl {
        url: url.into(),
        sent_at_ms,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn links_both_ways_through_tawamd() {
    let bus = PrivateBus::start();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let services = bus.connect().await;
    services
        .object_server()
        .at(NOTIFY_PATH, FakeNotifications { seen: seen.clone() })
        .await
        .unwrap();
    services
        .object_server()
        .at(
            "/org/freedesktop/portal/desktop",
            FakePortal { seen: seen.clone() },
        )
        .await
        .unwrap();
    services.request_name(NOTIFY_IFACE).await.unwrap();
    services
        .request_name("org.freedesktop.portal.Desktop")
        .await
        .unwrap();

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
    let client_bus = bus.connect().await;
    let client = TawamProxy::new(&client_bus).await.unwrap();
    assert_eq!(client.get_settings().await.unwrap().links, "ask");

    let phone = Arc::new(
        Phone::new(
            DeviceIdentity::generate().unwrap(),
            TrustStore::open(dir.path().join("phone-peers.json")).unwrap(),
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
    let mut status = link.watch_status();
    tokio::time::timeout(
        Duration::from_secs(10),
        status.wait_for(|s| matches!(s, LinkStatus::Connected { .. })),
    )
    .await
    .unwrap()
    .unwrap();

    // Ask (the default): a notification, and Open opens it.
    link.send_reliable(open_url("https://example.com/a?b=1", now_ms()))
        .unwrap();
    let (note_id, icon, summary, body, actions) = eventually("the link notification", || {
        seen.lock().unwrap().notes.last().cloned()
    })
    .await;
    assert_eq!(icon, "web-browser");
    assert_eq!(summary, "Link from Test phone");
    assert_eq!(body, "example.com\nhttps://example.com/a?b=1");
    assert_eq!(actions, ["default", "Open", "open", "Open"]);
    assert!(seen.lock().unwrap().opened.is_empty(), "not before asking");
    // The popup times out first: Open still works from the history.
    services
        .emit_signal(
            None::<()>,
            NOTIFY_PATH,
            NOTIFY_IFACE,
            "NotificationClosed",
            &(note_id, 1u32),
        )
        .await
        .unwrap();
    services
        .emit_signal(
            None::<()>,
            NOTIFY_PATH,
            NOTIFY_IFACE,
            "ActionInvoked",
            &(note_id, "open"),
        )
        .await
        .unwrap();
    eventually("the portal opens it", || {
        let seen = seen.lock().unwrap();
        (seen.opened == ["https://example.com/a?b=1"]).then_some(())
    })
    .await;
    eventually("the used notification closed", || {
        seen.lock().unwrap().closed.contains(&note_id).then_some(())
    })
    .await;

    // Open right away: straight to the portal, unless it waited too long.
    let mut settings = client.get_settings().await.unwrap();
    settings.links = "open".into();
    client.set_settings(&settings).await.unwrap();
    link.send_reliable(open_url("https://example.org/", now_ms()))
        .unwrap();
    eventually("opened without asking", || {
        let seen = seen.lock().unwrap();
        (seen.opened.len() == 2).then_some(())
    })
    .await;
    assert_eq!(seen.lock().unwrap().opened[1], "https://example.org/");
    assert_eq!(seen.lock().unwrap().notes.len(), 1);
    link.send_reliable(open_url("https://example.net/", now_ms() - 3_600_000))
        .unwrap();
    eventually("an hour-old link is asked about", || {
        (seen.lock().unwrap().notes.len() == 2).then_some(())
    })
    .await;

    // Never anything but web and mail links, and nothing at all when off.
    link.send_reliable(open_url("file:///etc/passwd", now_ms()))
        .unwrap();
    // The desktop doesn't call: a number from the phone is no link here.
    link.send_reliable(open_url("tel:+15550100199", now_ms()))
        .unwrap();
    settings.links = "off".into();
    client.set_settings(&settings).await.unwrap();
    link.send_reliable(open_url("https://example.com/off", now_ms()))
        .unwrap();
    settings.links = "sometimes".into();
    assert!(client.set_settings(&settings).await.is_err());
    tokio::time::sleep(Duration::from_millis(300)).await;
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.opened.len(), 2);
        assert_eq!(seen.notes.len(), 2);
    }
    let log = client.get_log().await.unwrap();
    assert!(log.contains("not http, https, mailto or geo"), "{log}");
    assert!(log.contains("ignored (off)"), "{log}");
    assert!(!log.contains("example.com"), "the log never holds links");

    // Desktop → phone.
    let id = phone.id().to_hex();
    // No clipboard in this test, so nothing to send; nor to an unknown phone.
    assert!(client.send_clipboard(&id).await.is_err());
    assert!(client.send_clipboard("nonsense").await.is_err());
    assert!(client.send_link(&id, "javascript:alert(1)").await.is_err());
    assert!(
        client
            .send_link("nonsense", "https://x.example")
            .await
            .is_err()
    );
    client
        .send_link(&id, "https://example.com/from-desktop")
        .await
        .unwrap();
    let got = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(Body::OpenUrl(open)) = link.recv().await.unwrap().body {
                return open;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(got.url, "https://example.com/from-desktop");
    assert!((now_ms() - got.sent_at_ms).abs() < 60_000);

    // A number to call, as people write it, goes as a tel: link; a service
    // code doesn't go at all.
    assert!(client.send_link(&id, "*#06#").await.is_err());
    client.send_link(&id, "+1 (555) 010-0199").await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(Body::OpenUrl(open)) = link.recv().await.unwrap().body {
                return open;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(got.url, "tel:+15550100199");
    assert!(
        client
            .get_log()
            .await
            .unwrap()
            .contains("number to call sent")
    );

    // A clicked number goes straight to the only phone.
    assert!(client.call("tel:*21#").await.is_err());
    client.call("tel:+44%2020%207946%200958").await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(Body::OpenUrl(open)) = link.recv().await.unwrap().body {
                return open;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(got.url, "tel:+442079460958");
}
