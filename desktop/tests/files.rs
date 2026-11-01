//! File drop through `tawamd`, end to end on a private bus: a real phone link
//! sends a file in (saved to the download folder, a "Received" notification
//! whose "Show in folder" reaches the file manager), then a script, which
//! "Open" only shows, and a D-Bus client sends a folder out to the phone.
//! Linux only: these run a private dbus-daemon.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tawam_core::Platform;
use tawam_core::identity::DeviceIdentity;
use tawam_core::link::LinkConfig;
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::LocalInfo;
use tawam_core::transfer::{
    Direction, LocalFile, ReceiveConfig, TransferEvent, Transfers, is_file_message,
};
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::phone::Phone;
use tawam_core::trust::TrustStore;
use tawam_desktop::daemon::Daemon;
use tawam_desktop::dbus::{self, BUS_NAME, TawamProxy, Transfer};
use zbus::interface;
use zbus::zvariant::OwnedValue;

mod common;
use common::PrivateBus;

const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFY_IFACE: &str = "org.freedesktop.Notifications";

#[derive(Default)]
struct Seen {
    /// (id, summary, body, actions)
    notes: Vec<(u32, String, String, Vec<String>)>,
    shown_in_folder: Vec<String>,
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
        _app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        _hints: HashMap<String, OwnedValue>,
        _expire_timeout: i32,
    ) -> u32 {
        let mut seen = self.seen.lock().unwrap();
        let id = seen.notes.len() as u32 + 1;
        seen.notes.push((id, summary, body, actions));
        id
    }

    fn close_notification(&self, _id: u32) {}

    fn get_capabilities(&self) -> Vec<String> {
        vec!["actions".into(), "body".into()]
    }
}

struct FakeFileManager {
    seen: Arc<Mutex<Seen>>,
}

#[interface(name = "org.freedesktop.FileManager1")]
impl FakeFileManager {
    fn show_items(&self, uris: Vec<String>, _startup_id: String) {
        self.seen.lock().unwrap().shown_in_folder.extend(uris);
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

async fn transfers_until(
    client: &TawamProxy<'_>,
    check: impl Fn(&[Transfer]) -> bool,
) -> Vec<Transfer> {
    for _ in 0..400 {
        let list = client.get_transfers().await.unwrap();
        if check(&list) {
            return list;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "transfers never matched: {:?}",
        client.get_transfers().await.unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn files_both_ways_through_tawamd() {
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
            "/org/freedesktop/FileManager1",
            FakeFileManager { seen: seen.clone() },
        )
        .await
        .unwrap();
    services.request_name(NOTIFY_IFACE).await.unwrap();
    services
        .request_name("org.freedesktop.FileManager1")
        .await
        .unwrap();

    // tawamd, as main.rs sets it up.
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
    let downloads = dir.path().join("Downloads/Tawam");
    daemon.serve_files(
        dir.path().join("transfers"),
        downloads.clone(),
        Some(daemon_bus.clone()),
    );
    dbus::serve(daemon.clone(), &daemon_bus).await.unwrap();
    daemon_bus.request_name(BUS_NAME).await.unwrap();
    let client_bus = bus.connect().await;
    let client = TawamProxy::new(&client_bus).await.unwrap();
    assert_eq!(
        client.get_settings().await.unwrap().files_dir,
        downloads.display().to_string()
    );

    // A phone, paired, confirmed and connected, with its own engine.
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
    let phone_downloads = dir.path().join("phone/Download/Tawam");
    let (engine, mut phone_events) = Transfers::spawn(
        link.wire(),
        ReceiveConfig {
            dir: phone_downloads.clone(),
            state: dir.path().join("phone/transfers.json"),
            enabled: Arc::new(|| true),
            free_space: Arc::new(|_| None),
        },
    );
    let mut status = link.watch_status();
    let mut messages = link.take_incoming().unwrap();
    let mut bulk = link.take_bulk().unwrap();
    let feed = engine.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = status.changed() => {
                    if changed.is_err() { return; }
                    if matches!(*status.borrow_and_update(), LinkStatus::Connected { .. }) {
                        feed.connected();
                    } else {
                        feed.disconnected();
                    }
                }
                Some(envelope) = messages.recv() => {
                    if let Some(body) = envelope.body.filter(is_file_message) {
                        feed.message(body);
                    }
                }
                Some(stream) = bulk.recv() => feed.bulk(stream),
            }
        }
    });

    // Phone → desktop: lands in the download folder, with a notification.
    let photo = dir.path().join("photo.jpg");
    let data: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
    std::fs::write(&photo, &data).unwrap();
    engine.send(vec![LocalFile::from_path(&photo, "photo.jpg").unwrap()]);
    let list = transfers_until(&client, |l| l.first().is_some_and(|t| t.state == "done")).await;
    assert!(list[0].incoming && list[0].name == "photo.jpg" && list[0].done == 300_000);
    assert_eq!(std::fs::read(downloads.join("photo.jpg")).unwrap(), data);
    let (note_id, summary, body, actions) = eventually("the received notification", || {
        seen.lock().unwrap().notes.last().cloned()
    })
    .await;
    assert_eq!(summary, "Received from Test phone");
    assert_eq!(body, "photo.jpg");
    assert_eq!(
        actions,
        ["default", "Open", "open", "Open", "show", "Show in folder"]
    );

    // "Show in folder" selects the file in the file manager.
    services
        .emit_signal(
            None::<()>,
            NOTIFY_PATH,
            NOTIFY_IFACE,
            "ActionInvoked",
            &(note_id, "show"),
        )
        .await
        .unwrap();
    let shown = eventually("the file manager shows it", || {
        let seen = seen.lock().unwrap();
        (!seen.shown_in_folder.is_empty()).then(|| seen.shown_in_folder.clone())
    })
    .await;
    assert!(shown[0].starts_with("file://") && shown[0].ends_with("/Downloads/Tawam/photo.jpg"));

    // A script named to read as "Scanhs.pdf": it lands without the bidi
    // override and without an exec bit, and "Open" shows it in the file
    // manager rather than running it.
    let script = dir.path().join("script");
    std::fs::write(&script, b"true\n").unwrap();
    engine.send(vec![
        LocalFile::from_path(&script, "Scan\u{202E}fdp.sh").unwrap(),
    ]);
    let list = transfers_until(&client, |l| {
        l.first()
            .is_some_and(|t| t.name == "Scanfdp.sh" && t.state == "done")
    })
    .await;
    assert!(list[0].incoming);
    let saved_script = downloads.join("Scanfdp.sh");
    assert_eq!(std::fs::read(&saved_script).unwrap(), b"true\n");
    let mode = std::fs::metadata(&saved_script)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0, "no exec bit");
    let script_note = eventually("the script's notification", || {
        let seen = seen.lock().unwrap();
        seen.notes
            .iter()
            .find(|(_, _, body, _)| body == "Scanfdp.sh")
            .map(|(id, ..)| *id)
    })
    .await;
    services
        .emit_signal(
            None::<()>,
            NOTIFY_PATH,
            NOTIFY_IFACE,
            "ActionInvoked",
            &(script_note, "default"),
        )
        .await
        .unwrap();
    let shown = eventually("the file manager shows the script", || {
        let seen = seen.lock().unwrap();
        (seen.shown_in_folder.len() > 1).then(|| seen.shown_in_folder.clone())
    })
    .await;
    assert!(shown[1].ends_with("/Downloads/Tawam/Scanfdp.sh"));

    // Desktop → phone over D-Bus: a folder, with its name.
    let album = dir.path().join("Album");
    std::fs::create_dir_all(&album).unwrap();
    std::fs::write(album.join("1.jpg"), b"one").unwrap();
    std::fs::write(album.join("2.jpg"), b"two").unwrap();
    let ids = client
        .send_files(&phone.id().to_hex(), &[album.display().to_string()])
        .await
        .unwrap();
    assert_eq!(ids.len(), 1);
    let finished = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(TransferEvent::Finished {
                direction: Direction::Incoming,
                ..
            }) = phone_events.recv().await
            {
                return;
            }
        }
    })
    .await;
    assert!(finished.is_ok(), "the phone got the folder");
    let saved: Vec<PathBuf> = ["Album/1.jpg", "Album/2.jpg"]
        .iter()
        .map(|p| phone_downloads.join(p))
        .collect();
    assert_eq!(std::fs::read(&saved[0]).unwrap(), b"one");
    assert_eq!(std::fs::read(&saved[1]).unwrap(), b"two");
    let list = transfers_until(&client, |l| {
        l.first()
            .is_some_and(|t| !t.incoming && t.state == "done" && t.id == ids[0])
    })
    .await;
    assert_eq!((list[0].files, list[0].name.as_str()), (2, "Album/1.jpg"));

    // While the phone is away, a transfer says it's waiting rather than
    // looking stuck.
    link.shutdown().await;
    eventually("the phone is away", || {
        daemon
            .export_log()
            .trim_end()
            .ends_with("disconnected")
            .then_some(())
    })
    .await;
    let later = client
        .send_files(&phone.id().to_hex(), &[photo.display().to_string()])
        .await
        .unwrap();
    let list = transfers_until(&client, |l| l.first().is_some_and(|t| t.id == later[0])).await;
    assert_eq!(
        (list[0].state.as_str(), list[0].detail.as_str()),
        ("active", "Waiting for the phone to come back")
    );

    // Bad input is refused with a message, not a crash.
    assert!(client.send_files("nonsense", &[]).await.is_err());
    assert!(client.cancel_transfer("00").await.is_err());
    let log = daemon.export_log();
    assert!(
        !log.contains("photo.jpg") && !log.contains("Album"),
        "no names in the log"
    );
    daemon.shutdown();

    // tawamd restarts with the phone still away: the unsent transfer is kept,
    // still waiting for it.
    let again = Daemon::start(
        Arc::new(
            Desktop::bind(
                DeviceIdentity::generate().unwrap(),
                TrustStore::open(dir.path().join("peers.json")).unwrap(),
                LocalInfo::new("Test desktop", Platform::Linux),
                SocketAddr::from(([127, 0, 0, 1], 0)),
            )
            .unwrap(),
        ),
        "Test desktop".into(),
        LinkConfig::default(),
        Outbox::in_memory(),
    );
    again.serve_files(dir.path().join("transfers"), downloads.clone(), None);
    let kept = eventually("the kept transfer is listed", || {
        again.transfers().into_iter().find(|t| t.id == later[0])
    })
    .await;
    assert_eq!(
        (kept.state.as_str(), kept.detail.as_str(), kept.incoming),
        ("active", "Waiting for the phone to come back", false)
    );
    again.shutdown();
}
