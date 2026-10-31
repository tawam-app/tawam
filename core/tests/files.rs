//! File drop end to end over real links: a phone and a desktop, each with a
//! transfer engine fed by its link, the way the apps wire them. Traffic goes
//! through the test proxy so the connection can be cut in the middle of a file.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tawam_core::Platform;
use tawam_core::files::TransferId;
use tawam_core::identity::{DeviceId, DeviceIdentity};
use tawam_core::link::desktop::{DesktopEvent, DesktopHub};
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::link::{Heartbeat, LinkConfig};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::LocalInfo;
use tawam_core::protocol::v1::FileRefusal;
use tawam_core::transfer::{
    DesktopWire, Direction, LocalFile, ReceiveConfig, StopReason, TransferEvent, Transfers,
    is_file_message,
};
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::phone::Phone;
use tawam_core::trust::TrustStore;
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;

mod common;
use common::{LOCALHOST, Proxy};

fn config() -> LinkConfig {
    LinkConfig {
        active: Heartbeat {
            ping_every: Duration::from_millis(50),
            dead_after: Duration::from_millis(400),
        },
        idle: Heartbeat {
            ping_every: Duration::from_millis(50),
            dead_after: Duration::from_millis(400),
        },
        max_backoff: Duration::from_millis(200),
    }
}

/// Both sides, paired and confirmed, each with its transfer engine wired to
/// its link.
struct World {
    dir: TempDir,
    proxy: Proxy,
    phone: Transfers,
    phone_events: UnboundedReceiver<TransferEvent>,
    phone_receiving: Arc<AtomicBool>,
    desktop: Transfers,
    desktop_events: UnboundedReceiver<TransferEvent>,
    /// The engine the desktop glue feeds; swapped by [`World::restart_desktop`].
    desktop_feed: Arc<Mutex<Transfers>>,
    hub: Arc<DesktopHub>,
    phone_id: DeviceId,
    _link: PhoneLink,
}

impl World {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let desktop = Arc::new(
            Desktop::bind(
                DeviceIdentity::generate().unwrap(),
                TrustStore::open(dir.path().join("desktop.json")).unwrap(),
                LocalInfo::new("Laptop", Platform::Linux),
                std::net::SocketAddr::new(LOCALHOST, 0),
            )
            .unwrap(),
        );
        let proxy = Proxy::start(desktop.local_addr().unwrap()).await;
        let phone = Arc::new(
            Phone::new(
                DeviceIdentity::generate().unwrap(),
                TrustStore::open(dir.path().join("phone.json")).unwrap(),
                LocalInfo::new("Pixel", Platform::Android),
            )
            .unwrap(),
        );
        let mut invite = desktop.open_pairing(vec![LOCALHOST]).unwrap();
        invite.port = proxy.addr.port();
        let (hub, mut hub_events) = DesktopHub::spawn(
            desktop.clone(),
            config(),
            Outbox::open(dir.path().join("d-outbox")),
        );
        let (peer, session) = phone.pair_with_invite(&invite).await.unwrap();
        session.close().await;
        desktop.confirm(&phone.id()).unwrap();
        let (desktop_transfers, desktop_events) = desktop_engine(dir.path(), &hub, phone.id());
        let mut link = PhoneLink::spawn(
            phone.clone(),
            peer.id,
            config(),
            false,
            Outbox::open(dir.path().join("p-outbox")),
        );
        let phone_receiving = Arc::new(AtomicBool::new(true));
        let (phone_transfers, phone_events) = Transfers::spawn(
            link.wire(),
            receive_config(&dir.path().join("phone"), phone_receiving.clone()),
        );

        // Desktop app glue: the hub's events into the engine.
        let desktop_feed = Arc::new(Mutex::new(desktop_transfers.clone()));
        let current = desktop_feed.clone();
        tokio::spawn(async move {
            while let Some(event) = hub_events.recv().await {
                let feed = current.lock().unwrap().clone();
                match event {
                    DesktopEvent::Connected { .. } => feed.connected(),
                    DesktopEvent::Disconnected { .. } => feed.disconnected(),
                    DesktopEvent::Message { envelope, .. } => {
                        if let Some(body) = envelope.body.filter(is_file_message) {
                            feed.message(body);
                        }
                    }
                    DesktopEvent::Bulk { stream, .. } => feed.bulk(stream),
                    _ => {}
                }
            }
        });
        // Phone app glue: link status, messages and bulk streams.
        let mut status = link.watch_status();
        let mut messages = link.take_incoming().unwrap();
        let mut bulk = link.take_bulk().unwrap();
        let feed = phone_transfers.clone();
        tokio::spawn(async move {
            let mut was_connected = false;
            loop {
                tokio::select! {
                    changed = status.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let now = matches!(*status.borrow_and_update(), LinkStatus::Connected { .. });
                        if now != was_connected {
                            was_connected = now;
                            if now { feed.connected() } else { feed.disconnected() }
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

        Self {
            dir,
            proxy,
            phone: phone_transfers,
            phone_events,
            phone_receiving,
            desktop: desktop_transfers,
            desktop_events,
            desktop_feed,
            hub,
            phone_id: phone.id(),
            _link: link,
        }
    }

    /// The desktop app restarts while the phone stays connected: a new engine
    /// from the same kept state (the old one, dropped, stops its workers).
    fn restart_desktop(&mut self) {
        let (engine, events) = desktop_engine(self.dir.path(), &self.hub, self.phone_id);
        *self.desktop_feed.lock().unwrap() = engine.clone();
        self.desktop = engine;
        self.desktop_events = events;
        self.desktop.connected();
    }

    fn desktop_dir(&self) -> PathBuf {
        self.dir.path().join("desktop/Downloads")
    }

    fn phone_dir(&self) -> PathBuf {
        self.dir.path().join("phone/Downloads")
    }

    /// A file of `size` bytes in the test folder, to send.
    fn file(&self, name: &str, size: usize) -> (LocalFile, Vec<u8>) {
        let data: Vec<u8> = (0..size).map(|i| (i * 7 % 251) as u8).collect();
        let path = self.dir.path().join("source").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &data).unwrap();
        (LocalFile::from_path(&path, name).unwrap(), data)
    }
}

fn desktop_engine(
    dir: &Path,
    hub: &Arc<DesktopHub>,
    phone: DeviceId,
) -> (Transfers, UnboundedReceiver<TransferEvent>) {
    Transfers::spawn_keeping_sends(
        DesktopWire {
            hub: hub.clone(),
            peer: phone,
        },
        receive_config(&dir.join("desktop"), Arc::new(AtomicBool::new(true))),
        dir.join("desktop/sending.json"),
    )
}

fn receive_config(base: &Path, enabled: Arc<AtomicBool>) -> ReceiveConfig {
    ReceiveConfig {
        dir: base.join("Downloads"),
        state: base.join("transfers.json"),
        enabled: Arc::new(move || enabled.load(Ordering::SeqCst)),
        free_space: Arc::new(|_| None),
    }
}

async fn next_event(events: &mut UnboundedReceiver<TransferEvent>) -> TransferEvent {
    tokio::time::timeout(Duration::from_secs(20), events.recv())
        .await
        .expect("a transfer event in time")
        .expect("engine running")
}

/// Events until one matches, returning it.
async fn until(
    events: &mut UnboundedReceiver<TransferEvent>,
    wanted: impl Fn(&TransferEvent) -> bool,
) -> TransferEvent {
    loop {
        let event = next_event(events).await;
        if wanted(&event) {
            return event;
        }
    }
}

fn finished(id: TransferId) -> impl Fn(&TransferEvent) -> bool {
    move |e| matches!(e, TransferEvent::Finished { id: i, failed: 0, .. } if *i == id)
}

fn parts(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.to_string_lossy().ends_with(".tawam-part"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn phone_to_desktop_resumes_after_the_connection_drops() {
    let mut world = World::start().await;
    let (big, big_data) = world.file("video.mp4", 8 * 1024 * 1024);
    let (small, small_data) = world.file("note.txt", 1000);
    world.proxy.set_slow(true);
    let ids = world.phone.send(vec![big, small]);
    assert_eq!(ids.len(), 1);
    let id = ids[0];

    // A third of the way in, the network goes silent.
    let total = (big_data.len() + small_data.len()) as u64;
    until(
        &mut world.phone_events,
        |e| matches!(e, TransferEvent::Progress { done, .. } if *done > total / 3),
    )
    .await;
    world.proxy.set_black_hole(true);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let kept = parts(&world.desktop_dir());
    assert_eq!(kept.len(), 1, "the partial file is kept");
    let kept_len = std::fs::metadata(&kept[0]).unwrap().len();
    assert!(
        kept_len > 0 && kept_len < big_data.len() as u64,
        "{kept_len}"
    );
    while world.phone_events.try_recv().is_ok() {}

    // Back: it picks up where it stopped, not from the start.
    world.proxy.set_black_hole(false);
    world.proxy.set_slow(false);
    let resumed = until(&mut world.phone_events, |e| {
        matches!(e, TransferEvent::Progress { .. })
    })
    .await;
    let TransferEvent::Progress { done, .. } = resumed else {
        unreachable!()
    };
    assert!(done >= kept_len, "resumed at {done}, had {kept_len}");
    until(&mut world.phone_events, finished(id)).await;
    until(&mut world.desktop_events, finished(id)).await;

    let dir = world.desktop_dir();
    assert_eq!(std::fs::read(dir.join("video.mp4")).unwrap(), big_data);
    assert_eq!(std::fs::read(dir.join("note.txt")).unwrap(), small_data);
    assert!(parts(&dir).is_empty());
    let state = std::fs::read_to_string(world.dir.path().join("desktop/transfers.json")).unwrap();
    assert_eq!(state, "[]", "nothing left unfinished");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_download_folder_takes_the_next_transfers() {
    let mut world = World::start().await;
    let (big, big_data) = world.file("video.mp4", 8 * 1024 * 1024);
    world.proxy.set_slow(true);
    let id = world.phone.send(vec![big])[0];
    let total = big_data.len() as u64;
    until(
        &mut world.phone_events,
        |e| matches!(e, TransferEvent::Progress { done, .. } if *done > total / 3),
    )
    .await;

    // Changed mid-file, with a reconnect in between: the file still resumes
    // and finishes where it started.
    let new_dir = world.dir.path().join("Elsewhere");
    world.desktop.set_receive_dir(new_dir.clone());
    world.proxy.set_black_hole(true);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let kept_len = std::fs::metadata(&parts(&world.desktop_dir())[0])
        .unwrap()
        .len();
    while world.phone_events.try_recv().is_ok() {}
    world.proxy.set_black_hole(false);
    world.proxy.set_slow(false);
    let resumed = until(&mut world.phone_events, |e| {
        matches!(e, TransferEvent::Progress { .. })
    })
    .await;
    let TransferEvent::Progress { done, .. } = resumed else {
        unreachable!()
    };
    assert!(done >= kept_len, "resumed at {done}, had {kept_len}");
    until(&mut world.desktop_events, finished(id)).await;
    assert_eq!(
        std::fs::read(world.desktop_dir().join("video.mp4")).unwrap(),
        big_data
    );

    // The next one goes to the new folder.
    let (small, small_data) = world.file("note.txt", 1000);
    let id = world.phone.send(vec![small])[0];
    until(&mut world.desktop_events, finished(id)).await;
    assert_eq!(std::fs::read(new_dir.join("note.txt")).unwrap(), small_data);
    assert!(!world.desktop_dir().join("note.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_to_phone_resumes_after_the_desktop_restarts() {
    let mut world = World::start().await;
    let (big, big_data) = world.file("video.mp4", 8 * 1024 * 1024);
    world.proxy.set_slow(true);
    let id = world.desktop.send(vec![big])[0];

    // A third of the way in, the desktop app goes away mid-file.
    let total = big_data.len() as u64;
    until(
        &mut world.desktop_events,
        |e| matches!(e, TransferEvent::Progress { done, .. } if *done > total / 3),
    )
    .await;
    world.proxy.set_black_hole(true);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let kept = parts(&world.phone_dir());
    assert_eq!(kept.len(), 1, "the phone keeps the partial file");
    let kept_len = std::fs::metadata(&kept[0]).unwrap().len();
    assert!(kept_len > 0 && kept_len < total, "{kept_len}");

    // Started again from what it kept: the same transfer, resumed.
    world.restart_desktop();
    let started = next_event(&mut world.desktop_events).await;
    assert!(
        matches!(started, TransferEvent::Started { id: i, direction: Direction::Outgoing, files: 1, .. } if i == id),
        "{started:?}"
    );
    world.proxy.set_black_hole(false);
    world.proxy.set_slow(false);
    let resumed = until(&mut world.desktop_events, |e| {
        matches!(e, TransferEvent::Progress { .. })
    })
    .await;
    let TransferEvent::Progress { done, .. } = resumed else {
        unreachable!()
    };
    assert!(done >= kept_len, "resumed at {done}, had {kept_len}");
    until(&mut world.desktop_events, finished(id)).await;
    until(&mut world.phone_events, finished(id)).await;

    let dir = world.phone_dir();
    assert_eq!(std::fs::read(dir.join("video.mp4")).unwrap(), big_data);
    assert!(parts(&dir).is_empty());
    let kept = std::fs::read_to_string(world.dir.path().join("desktop/sending.json")).unwrap();
    assert_eq!(kept, "[]", "nothing left to send");
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_to_phone_keeps_folders_and_never_overwrites() {
    let mut world = World::start().await;
    let phone_dir = world.phone_dir();
    std::fs::create_dir_all(phone_dir.join("Trip")).unwrap();
    std::fs::write(phone_dir.join("Trip/a.jpg"), b"already here").unwrap();
    let (a, a_data) = world.file("Trip/a.jpg", 5000);
    let (b, _) = world.file("Trip/day 2/b.jpg", 10);
    let (evil, _) = world.file("evil", 3);
    let evil = LocalFile {
        name: "../../escape.sh".into(),
        ..evil
    };
    let id = world.desktop.send(vec![a, b, evil])[0];
    let mut saved = Vec::new();
    let mut names = Vec::new();
    loop {
        match next_event(&mut world.phone_events).await {
            TransferEvent::Saved { path, name, .. } => {
                saved.push(path);
                names.push(name);
            }
            TransferEvent::Finished { id: i, .. } if i == id => break,
            _ => {}
        }
    }
    assert_eq!(
        saved,
        [
            phone_dir.join("Trip/a (1).jpg"),
            phone_dir.join("Trip/day 2/b.jpg"),
            phone_dir.join("escape.sh"),
        ]
    );
    // What the sender meant, cleaned, without the "(1)" for a name taken here.
    assert_eq!(
        names,
        [
            PathBuf::from("Trip/a.jpg"),
            PathBuf::from("Trip/day 2/b.jpg"),
            PathBuf::from("escape.sh"),
        ]
    );
    assert_eq!(
        std::fs::read(phone_dir.join("Trip/a.jpg")).unwrap(),
        b"already here"
    );
    assert_eq!(std::fs::read(&saved[0]).unwrap(), a_data);
    until(&mut world.desktop_events, finished(id)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_when_off_and_cancel_cleans_up() {
    let mut world = World::start().await;
    world.phone_receiving.store(false, Ordering::SeqCst);
    let (f, _) = world.file("a.bin", 100);
    let id = world.desktop.send(vec![f])[0];
    let stopped = until(&mut world.desktop_events, |e| {
        matches!(e, TransferEvent::Stopped { .. })
    })
    .await;
    assert_eq!(
        stopped,
        TransferEvent::Stopped {
            id,
            direction: Direction::Outgoing,
            reason: StopReason::Refused(FileRefusal::Off),
        }
    );

    // The desktop cancels a slow phone → desktop transfer midway.
    world.proxy.set_slow(true);
    let (big, _) = world.file("big.bin", 8 * 1024 * 1024);
    let id = world.phone.send(vec![big])[0];
    until(&mut world.desktop_events, |e| {
        matches!(e, TransferEvent::Progress { .. })
    })
    .await;
    world.desktop.cancel(id);
    until(&mut world.phone_events, |e| {
        matches!(
            e,
            TransferEvent::Stopped {
                reason: StopReason::CancelledThere,
                ..
            }
        )
    })
    .await;
    // Cleanup happens as the cancel is handled; give the aborted worker a moment.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(parts(&world.desktop_dir()).is_empty());
    assert!(!world.desktop_dir().join("big.bin").exists());
}
