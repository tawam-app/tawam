//! Phones' notifications on the desktop, end to end on a private bus: a fake
//! notification server stands in for the desktop's, and a real phone link
//! posts, updates and removes; replies, buttons and dismissals go back.
//! Linux only: these run a private dbus-daemon.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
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
use zbus::zvariant::OwnedValue;
use zbus::{Connection, interface};

mod common;
use common::PrivateBus;

const PATH: &str = "/org/freedesktop/Notifications";
const IFACE: &str = "org.freedesktop.Notifications";

#[derive(Clone, Debug)]
struct Shown {
    app_name: String,
    replaces_id: u32,
    icon: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    hints: HashMap<String, OwnedValue>,
}

#[derive(Default)]
struct Calls {
    shown: Vec<Shown>,
    closed: Vec<u32>,
}

/// Records what it's asked to show; ids count up from 1.
struct FakeServer {
    calls: Arc<Mutex<Calls>>,
}

#[interface(name = "org.freedesktop.Notifications")]
impl FakeServer {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _expire_timeout: i32,
    ) -> u32 {
        let mut calls = self.calls.lock().unwrap();
        calls.shown.push(Shown {
            app_name,
            replaces_id,
            icon: app_icon,
            summary,
            body,
            actions,
            hints,
        });
        if replaces_id > 0 {
            replaces_id
        } else {
            calls.shown.len() as u32
        }
    }

    fn close_notification(&self, id: u32) {
        self.calls.lock().unwrap().closed.push(id);
    }

    fn get_capabilities(&self) -> Vec<String> {
        ["actions", "body", "body-markup", "inline-reply"]
            .map(String::from)
            .to_vec()
    }
}

async fn wait_until<T>(what: impl Fn() -> Option<T>) -> T {
    for _ in 0..200 {
        if let Some(v) = what() {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never happened");
}

async fn next_from_desktop(link: &mut PhoneLink) -> Body {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match link.recv().await.and_then(|e| e.body) {
                // Come by themselves after connecting.
                Some(Body::DesktopPowerInfo(_) | Body::ClipboardSettings(_)) | None => {}
                Some(body) => return body,
            }
        }
    })
    .await
    .expect("a message from the desktop")
}

fn note(key: &str, title: &str) -> v1::NotificationPosted {
    v1::NotificationPosted {
        key: key.into(),
        app_package: "com.example.chat".into(),
        app_name: "Chat".into(),
        title: title.into(),
        text: "see <you> & soon".into(),
        actions: vec![v1::NotificationButton {
            id: "0".into(),
            title: "Mark as read".into(),
        }],
        reply_action_id: "1".into(),
        app_icon: b"\x89PNG\r\n\x1a\nnot really".to_vec(),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn notifications_show_and_answer() {
    let bus = PrivateBus::start();
    let calls = Arc::new(Mutex::new(Calls::default()));
    let server = bus.connect().await;
    server
        .object_server()
        .at(
            PATH,
            FakeServer {
                calls: calls.clone(),
            },
        )
        .await
        .unwrap();
    server.request_name(IFACE).await.unwrap();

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
    let client: Connection = bus.connect().await;
    let icons = desktop_dir.path().join("icons");
    daemon
        .show_notifications(&client, icons.clone())
        .await
        .expect("the fake server answers");
    assert_eq!(daemon.notifications_available(), (true, true));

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

    // Posted: shown with the phone's buttons, an inline reply, and the icon.
    link.send(Body::NotificationPosted(Box::new(note("k1", "Sam"))));
    let shown = wait_until(|| calls.lock().unwrap().shown.first().cloned()).await;
    assert_eq!(shown.app_name, "Chat");
    assert_eq!(shown.summary, "Sam");
    assert_eq!(shown.body, "see &lt;you&gt; &amp; soon");
    assert_eq!(
        shown.actions,
        ["button:0", "Mark as read", "inline-reply", "Reply"]
    );
    assert_eq!(
        shown.icon,
        icons.join("com.example.chat.png").display().to_string()
    );
    assert!(icons.join("com.example.chat.png").exists());
    assert_eq!(
        String::try_from(shown.hints["x-kde-origin-name"].clone()).unwrap(),
        "Test phone"
    );
    // Names the launcher, or Plasma drops it from its history.
    assert_eq!(
        String::try_from(shown.hints["desktop-entry"].clone()).unwrap(),
        "app.tawam.Desktop"
    );
    assert!(
        bool::try_from(shown.hints["resident"].clone()).unwrap(),
        "keeps its buttons in KDE's history"
    );

    // Updated (same key): replaces the one on screen.
    link.send(Body::NotificationPosted(Box::new(note("k1", "Sam (2)"))));
    let update = wait_until(|| calls.lock().unwrap().shown.get(1).cloned()).await;
    assert_eq!(update.replaces_id, 1);

    // Replied on the desktop: the phone gets the text for the reply action.
    server
        .emit_signal(
            None::<()>,
            PATH,
            IFACE,
            "NotificationReplied",
            &(1u32, "on my way"),
        )
        .await
        .unwrap();
    match next_from_desktop(&mut link).await {
        Body::NotificationReply(r) => {
            assert_eq!((r.key.as_str(), r.action_id.as_str()), ("k1", "1"));
            assert_eq!(r.text, "on my way");
        }
        other => panic!("expected a reply, got {other:?}"),
    }
    // Closed after replying: not a dismissal (the next message is the button's).
    server
        .emit_signal(None::<()>, PATH, IFACE, "NotificationClosed", &(1u32, 2u32))
        .await
        .unwrap();

    // A button.
    link.send(Body::NotificationPosted(Box::new(note("k2", "Alex"))));
    wait_until(|| (calls.lock().unwrap().shown.len() == 3).then_some(())).await;
    server
        .emit_signal(
            None::<()>,
            PATH,
            IFACE,
            "ActionInvoked",
            &(3u32, "button:0"),
        )
        .await
        .unwrap();
    match next_from_desktop(&mut link).await {
        Body::NotificationAction(a) => {
            assert_eq!((a.key.as_str(), a.action_id.as_str()), ("k2", "0"));
        }
        other => panic!("expected an action, got {other:?}"),
    }
    // Resident, so it stays here until the phone removes its own.
    link.send(Body::NotificationRemoved(v1::NotificationRemoved {
        key: "k2".into(),
    }));
    wait_until(|| calls.lock().unwrap().closed.contains(&3).then_some(())).await;

    // Dismissed by the user (reason 2): the phone removes its own. Expired
    // (reason 1) isn't a dismissal.
    link.send(Body::NotificationPosted(Box::new(note("k3", "Kim"))));
    link.send(Body::NotificationPosted(Box::new(note("k4", "Lee"))));
    wait_until(|| (calls.lock().unwrap().shown.len() == 5).then_some(())).await;
    server
        .emit_signal(None::<()>, PATH, IFACE, "NotificationClosed", &(5u32, 1u32))
        .await
        .unwrap();
    server
        .emit_signal(None::<()>, PATH, IFACE, "NotificationClosed", &(4u32, 2u32))
        .await
        .unwrap();
    match next_from_desktop(&mut link).await {
        Body::NotificationRemoved(r) => assert_eq!(r.key, "k3"),
        other => panic!("expected a removal, got {other:?}"),
    }
    // The expired one is still in the desktop's history, and its buttons
    // still reach the phone.
    server
        .emit_signal(
            None::<()>,
            PATH,
            IFACE,
            "ActionInvoked",
            &(5u32, "button:0"),
        )
        .await
        .unwrap();
    match next_from_desktop(&mut link).await {
        Body::NotificationAction(a) => assert_eq!(a.key, "k4"),
        other => panic!("expected an action, got {other:?}"),
    }

    // Removed on the phone: closed here.
    link.send(Body::NotificationPosted(Box::new(note("k5", "Max"))));
    wait_until(|| (calls.lock().unwrap().shown.len() == 6).then_some(())).await;
    link.send(Body::NotificationRemoved(v1::NotificationRemoved {
        key: "k5".into(),
    }));
    wait_until(|| calls.lock().unwrap().closed.contains(&6).then_some(())).await;

    let log = daemon.export_log();
    assert!(log.contains("reply sent to"), "{log}");
    assert!(
        !log.contains("on my way") && !log.contains("Sam"),
        "no contents in the log"
    );
    daemon.shutdown();
}
