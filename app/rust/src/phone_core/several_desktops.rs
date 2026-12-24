//! One phone core against two and three desktops (docs/several-computers.md).
//! "Never reaches" is checked without waiting: the desktop is sent something
//! afterwards, and what came before it on its link is looked at.

use std::time::Duration;

use tawam_core::identity::DeviceIdentity;
use tawam_core::link::desktop::{DesktopEvent, DesktopHub};
use tawam_core::transport::desktop::Desktop;

use super::tests::{camera_start, next_media_stream, wait_for, DesktopEvents, TestSealer, SERIAL};
use super::*;

const SOON: Duration = Duration::from_secs(10);
const CHAT: &str = "com.example.chat";

/// A core of its own on `dir`, linking to whatever it's paired with there.
fn open(dir: &Path) -> &'static PhoneCore {
    // Never dropped: its runtime can't be, from inside the test's.
    let core = Box::leak(Box::new(
        PhoneCore::open(dir, "Test phone", TestSealer, Platform::Android).unwrap(),
    ));
    core.launch();
    core
}

/// Ends a core's links, as its process ending would.
async fn stop(core: &PhoneCore) {
    let links = std::mem::take(&mut *core.lock_links());
    for current in links.into_values() {
        current.link.shutdown().await;
    }
}

/// Drops what an earlier test left in the queues.
fn drain() {
    take_mirror_commands();
    take_mirror_input();
    take_camera_commands();
    take_file_events();
    take_links();
    take_notification_commands();
    take_media_commands();
    take_desktop_media();
    set_control_service(false);
    STATE.send_modify(|s| *s = PhoneState::not_started());
}

/// The next things queued for the platform.
async fn queued<T>(mut wake: watch::Receiver<u64>, take: impl Fn() -> Vec<T>) -> Vec<T> {
    tokio::time::timeout(SOON, async {
        loop {
            let found = take();
            if !found.is_empty() {
                return found;
            }
            wake.changed().await.unwrap();
        }
    })
    .await
    .expect("queued in time")
}

/// File events, gathered until one is `last`.
async fn file_events_until(last: impl Fn(&FileEvent) -> bool) -> Vec<FileEvent> {
    let wake = subscribe_file_events();
    let mut seen = Vec::new();
    while !seen.iter().any(&last) {
        seen.extend(queued(wake.clone(), take_file_events).await);
    }
    seen
}

/// A test desktop with the phone paired to it.
struct Desk {
    hub: Arc<DesktopHub>,
    events: DesktopEvents,
    /// The phone, as this desktop knows it.
    phone: DeviceId,
    /// This desktop, as the phone knows it.
    id: String,
    name: &'static str,
    _dir: tempfile::TempDir,
}

impl Desk {
    /// Starts a desktop, pairs the phone with it and lets the phone in.
    async fn pair(core: &'static PhoneCore, name: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let desktop = Desktop::bind(
            DeviceIdentity::generate().unwrap(),
            TrustStore::open(dir.path().join("peers.json")).unwrap(),
            LocalInfo::new(name, Platform::Linux),
            SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .unwrap();
        let address = format!("127.0.0.1:{}", desktop.local_addr().unwrap().port());
        let code = desktop.open_code_pairing();
        let (hub, events) = DesktopHub::spawn(
            Arc::new(desktop),
            LinkConfig::default(),
            Outbox::in_memory(),
        );
        let info = core
            .pair_with_code(&[address], code.as_str())
            .await
            .unwrap();
        let mut desk = Self {
            hub,
            events,
            phone: core.phone.id(),
            id: info.id,
            name,
            _dir: dir,
        };
        desk.connected().await;
        desk.hub.desktop().confirm(&desk.phone).unwrap();
        desk.send(Body::Allowed(v1::Allowed {}));
        // What the phone says on hearing that; the earlier try was dropped.
        desk.next(|b| matches!(b, Body::ClipboardSettings(_)).then_some(()))
            .await;
        desk
    }

    /// Waits until the desktop has the phone's connection.
    async fn connected(&self) {
        tokio::time::timeout(SOON, async {
            // Asked again and again: pairing's connection raises no event.
            while !self.hub.connected().contains(&self.phone) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the phone connects in time");
    }

    fn send(&self, body: Body) {
        assert!(self.hub.send(&self.phone, body), "{} is away", self.name);
    }

    /// Everything `pick` takes from the phone's messages, up to the first
    /// that is `last`.
    async fn until<T>(
        &mut self,
        pick: impl Fn(Body) -> Option<T>,
        last: impl Fn(&T) -> bool,
    ) -> Vec<T> {
        tokio::time::timeout(SOON, async {
            let mut seen = Vec::new();
            loop {
                let event = self.events.recv().await.expect("desktop events");
                let DesktopEvent::Message { envelope, .. } = event else {
                    continue;
                };
                if let Some(found) = envelope.body.and_then(&pick) {
                    let done = last(&found);
                    seen.push(found);
                    if done {
                        return seen;
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{} didn't get the message in time", self.name))
    }

    async fn next<T>(&mut self, pick: impl Fn(Body) -> Option<T>) -> T {
        self.until(pick, |_| true).await.remove(0)
    }

    /// Waits until the phone has handled all this desktop sent so far: asks
    /// for something it refuses, and waits for the refusal.
    async fn settle(&mut self) {
        let id = [0xee; 16];
        self.send(Body::MediaStart(v1::MediaStart {
            session_id: id.to_vec(),
            kind: 99,
            ..Default::default()
        }));
        self.until(stop_of, |(session, _)| session[..] == id).await;
    }
}

fn stop_of(body: Body) -> Option<(Vec<u8>, v1::MediaStopReason)> {
    match body {
        Body::MediaStop(stop) => Some((stop.session_id.clone(), stop.reason())),
        _ => None,
    }
}

/// Keys of notifications posted (`true`) and removed.
fn note_of(body: Body) -> Option<(bool, String)> {
    match body {
        Body::NotificationPosted(n) => Some((true, n.key)),
        Body::NotificationRemoved(r) => Some((false, r.key)),
        _ => None,
    }
}

fn copy_of(body: Body) -> Option<String> {
    match body {
        Body::ClipboardSet(set) => Some(set.text),
        _ => None,
    }
}

fn offer_of(body: Body) -> Option<String> {
    match body {
        Body::FileOffer(offer) => Some(offer.files[0].name.clone()),
        _ => None,
    }
}

fn key(n: u32) -> String {
    format!("0|{CHAT}|{n}|null|1")
}

fn post(core: &PhoneCore, n: u32) {
    core.post_notification(v1::NotificationPosted {
        key: key(n),
        app_package: CHAT.into(),
        app_name: "Chat".into(),
        title: "Sam".into(),
        text: "hi".into(),
        ..Default::default()
    });
}

fn dismiss(n: u32) -> Body {
    Body::NotificationRemoved(v1::NotificationRemoved { key: key(n) })
}

fn connected(state: &PhoneState) -> Vec<bool> {
    state
        .desktops
        .iter()
        .map(|d| d.link == LinkState::Connected)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn three_desktops_connect_and_one_leaving_leaves_the_others() {
    let _serial = SERIAL.lock().await;
    drain();
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let mut states = subscribe();
    let mut a = Desk::pair(core, "A").await;
    let mut b = Desk::pair(core, "B").await;
    let c = Desk::pair(core, "C").await;
    wait_for(&mut states, |s| connected(s) == [true, true, true]).await;
    let names: Vec<String> = state().desktops.into_iter().map(|d| d.info.name).collect();
    assert_eq!(names, ["A", "B", "C"], "in the order paired");

    c.hub.shutdown();
    wait_for(&mut states, |s| connected(s) == [true, true, false]).await;
    post(core, 1);
    for desk in [&mut a, &mut b] {
        assert_eq!(desk.next(note_of).await, (true, key(1)));
    }
    stop(core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn notifications_go_to_each_desktop_and_a_dismissal_to_the_others() {
    let _serial = SERIAL.lock().await;
    drain();
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let mut a = Desk::pair(core, "A").await;
    let mut b = Desk::pair(core, "B").await;

    post(core, 1);
    for desk in [&mut a, &mut b] {
        assert_eq!(desk.next(note_of).await, (true, key(1)));
    }
    // Dismissed on A: Android removes it, and says so.
    a.send(dismiss(1));
    let commands = queued(
        subscribe_notification_commands(),
        take_notification_commands,
    )
    .await;
    assert_eq!(commands, [NotificationCommand::Dismiss { key: key(1) }]);
    core.remove_notification(&key(1));
    post(core, 2);
    assert_eq!(b.next(note_of).await, (false, key(1)));
    assert_eq!(b.next(note_of).await, (true, key(2)));
    assert_eq!(a.next(note_of).await, (true, key(2)), "A hears no echo");

    // Off for B: it gets nothing, and what it asks is not done.
    core.update_desktop_settings(&b.id, |s| s.notifications = false)
        .unwrap();
    post(core, 3);
    assert_eq!(a.next(note_of).await, (true, key(3)));
    b.send(dismiss(2));
    b.settle().await;
    assert!(take_notification_commands().is_empty());
    core.update_desktop_settings(&b.id, |s| s.notifications = true)
        .unwrap();
    post(core, 4);
    assert_eq!(b.next(note_of).await, (true, key(4)));
    stop(core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_stays_between_the_phone_and_its_desktop() {
    let _serial = SERIAL.lock().await;
    drain();
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let mut a = Desk::pair(core, "A").await;
    let mut b = Desk::pair(core, "B").await;
    let copy = |text: &str| core.send_clipboard(Clip::Text(text.into()), false);

    let mut clipboard = subscribe_clipboard();
    a.send(clipboard::text_body("from A".into(), false));
    tokio::time::timeout(SOON, clipboard.changed())
        .await
        .expect("the copy in time")
        .unwrap();
    assert_eq!(clipboard.borrow().1, Some(Clip::Text("from A".into())));
    // Android reports the clipboard the core just set.
    assert_eq!(copy("from A"), ClipboardSend::Skipped);
    assert_eq!(copy("from the phone"), ClipboardSend::Sent);
    for desk in [&mut a, &mut b] {
        assert_eq!(desk.next(copy_of).await, "from the phone", "{}", desk.name);
    }
    // The user sending it on purpose still takes it to the other one.
    a.send(clipboard::text_body("again from A".into(), false));
    tokio::time::timeout(SOON, clipboard.changed())
        .await
        .expect("the copy in time")
        .unwrap();
    assert_eq!(
        core.send_clipboard(Clip::Text("again from A".into()), true),
        ClipboardSend::Sent
    );
    assert_eq!(b.next(copy_of).await, "again from A");
    a.until(copy_of, |t| t == "again from A").await;

    // Sending off for B only.
    core.set_clipboard_switches(&b.id, false, true).unwrap();
    assert_eq!(copy("for A only"), ClipboardSend::Sent);
    assert_eq!(a.next(copy_of).await, "for A only");
    core.set_clipboard_switches(&b.id, true, true).unwrap();
    assert_eq!(copy("for both"), ClipboardSend::Sent);
    assert_eq!(b.next(copy_of).await, "for both");
    assert_eq!(a.next(copy_of).await, "for both");

    // A desktop's switches change only its own.
    b.send(Body::ClipboardSettings(v1::ClipboardSettings {
        send: false,
        receive: false,
        changed_at_ms: unix_ms() + 1_000,
    }));
    b.settle().await;
    let of = |id: &str| {
        let s = core.desktop_settings(id).unwrap();
        (s.clipboard_send, s.clipboard_receive)
    };
    assert_eq!(of(&a.id), (true, true));
    assert_eq!(of(&b.id), (false, false));
    assert!(core.clipboard_wanted(), "A still takes copies");
    assert!(core.desktop_settings(&"0".repeat(64)).is_err());
    assert!(core.desktop_settings("../settings").is_err());
    stop(core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn do_not_disturb_reaches_the_others_through_the_phone() {
    let _serial = SERIAL.lock().await;
    drain();
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let mut a = Desk::pair(core, "A").await;
    let mut b = Desk::pair(core, "B").await;
    for desk in [&a, &b] {
        core.update_desktop_settings(&desk.id, |s| s.dnd_mirror = true)
            .unwrap();
    }
    core.dnd_changed(false);
    let dnd = |body| match body {
        Body::DoNotDisturb(msg) => Some(msg.on),
        _ => None,
    };
    a.send(Body::DoNotDisturb(v1::DoNotDisturb {
        on: true,
        changed_at_ms: unix_ms() + 1_000,
        catch_up: false,
    }));
    let commands = queued(
        subscribe_notification_commands(),
        take_notification_commands,
    )
    .await;
    assert_eq!(commands, [NotificationCommand::DoNotDisturb { on: true }]);
    core.dnd_changed(true);
    b.until(dnd, |on| *on).await;
    // Turned off on the phone: A was told nothing in between.
    core.dnd_changed(false);
    post(core, 1);
    let marker = |body| match body {
        Body::DoNotDisturb(msg) => Some(Some(msg.on)),
        Body::NotificationPosted(_) => Some(None),
        _ => None,
    };
    let seen = a.until(marker, Option::is_none).await;
    assert!(!seen.contains(&Some(true)), "{seen:?}");
    stop(core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_stay_with_their_desktop() {
    let _serial = SERIAL.lock().await;
    drain();
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let mut a = Desk::pair(core, "A").await;
    let mut b = Desk::pair(core, "B").await;
    let share = |id: &str, name: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, b"contents").unwrap();
        core.send_files(id, vec![LocalFile::from_path(&path, name).unwrap()])
            .unwrap();
    };
    share(&b.id, "for-b.txt");
    assert_eq!(b.next(offer_of).await, "for-b.txt");
    share(&a.id, "for-a.txt");
    assert_eq!(a.next(offer_of).await, "for-a.txt", "A never saw B's");

    // Both pick the same transfer ID.
    let offer = |name: &str| {
        Body::FileOffer(v1::FileOffer {
            transfer_id: vec![1; 16],
            files: vec![v1::FileEntry {
                name: name.into(),
                size: 5,
            }],
        })
    };
    let answer = |body| match body {
        Body::FileAnswer(answer) => Some(answer.accept),
        _ => None,
    };
    take_file_events();
    a.send(offer("a.txt"));
    assert!(a.next(answer).await);
    b.send(offer("b.txt"));
    assert!(b.next(answer).await);
    let id = |desk: &Desk| format!("{}.{}", desk.id, "01".repeat(16));
    let (in_a, in_b) = (id(&a), id(&b));
    let update = |e: &FileEvent, id: &str, state: &str| matches!(e, FileEvent::Transfer(t) if t.id == id && t.state == state);

    b.send(Body::FileCancel(v1::FileCancel {
        transfer_id: vec![1; 16],
    }));
    let seen = file_events_until(|e| update(e, &in_b, "cancelled")).await;
    assert!(
        !seen.iter().any(|e| update(e, &in_a, "cancelled")),
        "{seen:?}"
    );
    assert!(seen.iter().any(|e| matches!(
        e,
        FileEvent::Transfer(t) if t.id == in_b && t.desktop.name == "B"
    )));

    let cancel = |body| match body {
        Body::FileCancel(cancel) => Some(cancel.transfer_id),
        _ => None,
    };
    core.cancel_transfer(&in_a);
    assert_eq!(a.next(cancel).await, vec![1; 16]);
    file_events_until(|e| update(e, &in_a, "cancelled")).await;

    // Receiving off for B only.
    core.update_desktop_settings(&b.id, |s| s.files_receive = false)
        .unwrap();
    let another = |id: u8| {
        Body::FileOffer(v1::FileOffer {
            transfer_id: vec![id; 16],
            files: vec![v1::FileEntry {
                name: "more.txt".into(),
                size: 5,
            }],
        })
    };
    b.send(another(2));
    assert!(!b.next(answer).await);
    a.send(another(3));
    assert!(a.next(answer).await);

    // Unpairing ends what's left, and says so.
    let left = format!("{}.{}", a.id, "03".repeat(16));
    core.unpair(&a.id).unwrap();
    file_events_until(|e| update(e, &left, "cancelled")).await;
    stop(core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_desktop_cannot_touch_anothers_screen_session() {
    let _serial = SERIAL.lock().await;
    drain();
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let mut a = Desk::pair(core, "A").await;
    let mut b = Desk::pair(core, "B").await;
    for desk in [&a, &b] {
        core.update_desktop_settings(&desk.id, |s| {
            s.screen_mirror = true;
            s.screen_control = true;
        })
        .unwrap();
    }
    set_control_service(true);
    let start = |id: u8| {
        let mut start = v1::MediaStart {
            session_id: vec![id; 16],
            ..Default::default()
        };
        start.set_kind(v1::MediaKind::Screen);
        Body::MediaStart(start)
    };
    let typed = |id: u8, text: &str| {
        Body::MediaInput(v1::MediaInput {
            session_id: vec![id; 16],
            event: Some(v1::media_input::Event::Text(text.into())),
        })
    };

    a.send(start(1));
    let commands = queued(subscribe_mirror(), take_mirror_commands).await;
    assert!(
        matches!(&commands[..], [MirrorCommand::Ask { desktop_id, .. }] if *desktop_id == a.id),
        "{commands:?}"
    );
    // Refused while the user is still being asked.
    b.send(start(2));
    let refused = b.next(stop_of).await;
    assert_eq!(refused, (vec![2; 16], v1::MediaStopReason::Failed));

    assert!(core.mirror_started(1280, 720));
    let (header, _stream) = next_media_stream(&mut a.events).await;
    assert_eq!(header.session_id, vec![1; 16]);
    let frame = |pts| {
        core.mirror_frame(b"\0\0\0\x01\x65", pts, true, false, (1280, 720))
            .0
    };
    assert_eq!(frame(0), FrameAnswer::Sent);

    // B knows the session's ID: none of it counts.
    let control = v1::MediaControl {
        session_id: vec![1; 16],
        request_keyframe: true,
        ..Default::default()
    };
    b.send(Body::MediaControl(control));
    b.send(typed(1, "from B"));
    let mut end = v1::MediaStop {
        session_id: vec![1; 16],
        ..Default::default()
    };
    end.set_reason(v1::MediaStopReason::User);
    b.send(Body::MediaStop(end));
    // And it is refused while A's runs.
    b.send(start(3));
    let refused = b.next(stop_of).await;
    assert_eq!(refused, (vec![3; 16], v1::MediaStopReason::Failed));
    assert_eq!(frame(33_000), FrameAnswer::Sent, "no keyframe for B");
    assert!(take_mirror_commands().is_empty());
    assert!(take_mirror_input().is_empty());

    a.send(typed(1, "from A"));
    let input = queued(subscribe_mirror(), take_mirror_input).await;
    assert_eq!(input, [MirrorInput::Text("from A".into())]);

    // The camera is a separate thing: B may have it meanwhile.
    b.send(camera_start(4, v1::CameraFacing::Back));
    let commands = queued(subscribe_mirror(), take_camera_commands).await;
    assert!(
        matches!(&commands[..], [CameraCommand::Ask { desktop_id, .. }] if *desktop_id == b.id),
        "{commands:?}"
    );

    // B leaving ends its camera, not A's screen.
    b.hub.shutdown();
    let commands = queued(subscribe_mirror(), take_camera_commands).await;
    assert_eq!(commands, [CameraCommand::Stop]);
    assert!(take_mirror_commands().is_empty());
    assert_eq!(frame(66_000), FrameAnswer::Sent);
    set_control_service(false);
    stop(core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unpairing_one_desktop_leaves_the_other() {
    let _serial = SERIAL.lock().await;
    drain();
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let mut states = subscribe();
    let mut a = Desk::pair(core, "A").await;
    let mut b = Desk::pair(core, "B").await;
    core.update_desktop_settings(&a.id, |s| {
        s.camera = false;
        s.wake_macs = vec!["02:00:00:00:00:01".into()];
    })
    .unwrap();
    b.send(camera_start(1, v1::CameraFacing::Back));
    queued(subscribe_mirror(), take_camera_commands).await;

    core.unpair(&a.id).unwrap();
    wait_for(&mut states, |s| s.desktops.len() == 1).await;
    assert_eq!(state().desktops[0].info.id, b.id);
    tokio::time::timeout(SOON, async {
        while !matches!(
            a.events.recv().await.expect("desktop events"),
            DesktopEvent::Unpaired { .. }
        ) {}
    })
    .await
    .expect("A hears it");
    assert!(take_camera_commands().is_empty(), "B's session goes on");
    post(core, 1);
    assert_eq!(b.next(note_of).await, (true, key(1)));
    // The switches are kept for pairing again; the addresses to wake it go.
    let kept = SettingsFile::new(settings_path(dir.path(), &parse_desktop(&a.id).unwrap())).load();
    assert!(!kept.camera);
    assert!(kept.wake_macs.is_empty());

    // Pairing with B again replaces its link. A desktop only takes a pairing
    // from a phone it doesn't know, as after "Remove" while this one was away.
    core.update_desktop_settings(&b.id, |s| s.camera = false)
        .unwrap();
    b.hub.desktop().forget(&b.phone).unwrap();
    let code = b.hub.desktop().open_code_pairing();
    let port = b.hub.desktop().local_addr().unwrap().port();
    core.pair_with_code(&[format!("127.0.0.1:{port}")], code.as_str())
        .await
        .unwrap();
    wait_for(&mut states, |s| connected(s) == [true]).await;
    assert!(!core.desktop_settings(&b.id).unwrap().camera);
    stop(core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_reconnects_every_desktop() {
    let _serial = SERIAL.lock().await;
    drain();
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let mut states = subscribe();
    let mut a = Desk::pair(core, "A").await;
    let mut b = Desk::pair(core, "B").await;
    core.update_desktop_settings(&b.id, |s| s.camera = false)
        .unwrap();
    wait_for(&mut states, |s| connected(s) == [true, true]).await;
    stop(core).await;

    let core = open(dir.path());
    wait_for(&mut states, |s| connected(s) == [true, true]).await;
    assert!(core.desktop_settings(&a.id).unwrap().camera);
    assert!(!core.desktop_settings(&b.id).unwrap().camera);
    a.connected().await;
    b.connected().await;
    post(core, 1);
    for desk in [&mut a, &mut b] {
        assert_eq!(desk.next(note_of).await, (true, key(1)));
    }
    stop(core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn upgrading_a_one_desktop_install_keeps_every_switch() {
    let _serial = SERIAL.lock().await;
    drain();
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let a = Desk::pair(core, "A").await;
    let desktop = parse_desktop(&a.id).unwrap();
    stop(core).await;

    // As the one-desktop app left it: one settings file, one transfers file.
    std::fs::remove_dir_all(dir.path().join("desktops")).unwrap();
    let mut old = Settings::default();
    old.clipboard_send = !old.clipboard_send;
    old.notifications = !old.notifications;
    old.files_receive = !old.files_receive;
    old.camera = !old.camera;
    old.screen_control = !old.screen_control;
    old.wake_macs = vec!["02:00:00:00:00:01".into()];
    SettingsFile::new(dir.path().join("settings.json"))
        .save(&old)
        .unwrap();
    std::fs::write(dir.path().join("transfers.json"), "[]").unwrap();
    std::fs::write(sending_file(dir.path(), &desktop), "[]").unwrap();

    let reopen = || PhoneCore::open(dir.path(), "Test phone", TestSealer, Platform::Android);
    let core = Box::leak(Box::new(reopen().unwrap()));
    assert!(!dir.path().join("transfers.json").exists());
    assert!(receiving_file(dir.path(), &desktop).exists());
    assert!(sending_file(dir.path(), &desktop).exists());
    core.launch();
    assert_eq!(core.desktop_settings(&a.id).unwrap(), old);
    assert_eq!(core.settings(), old);

    // Stopped half way, the upgrade runs again and undoes nothing.
    core.update_desktop_settings(&a.id, |s| s.links = links::LinkPolicy::Off)
        .unwrap();
    stop(core).await;
    std::fs::remove_file(dir.path().join("desktops/upgraded")).unwrap();
    let core = open(dir.path());
    let kept = core.desktop_settings(&a.id).unwrap();
    assert_eq!(kept.links, links::LinkPolicy::Off);
    assert_eq!(kept.camera, old.camera);

    // A desktop paired afterwards starts from the defaults.
    let b = Desk::pair(core, "B").await;
    assert_eq!(core.desktop_settings(&b.id).unwrap(), Settings::default());
    stop(core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_again_with_a_paired_desktop_says_so_and_keeps_it() {
    let _serial = SERIAL.lock().await;
    drain();
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let mut states = subscribe();
    let mut a = Desk::pair(core, "A").await;
    let invite = a
        .hub
        .desktop()
        .open_pairing(vec![IpAddr::from([127, 0, 0, 1])])
        .unwrap();
    let error = core.pair_with_link(&invite.to_uri()).await.unwrap_err();
    assert_eq!(error.to_string(), "this phone is already paired with A");
    // The attempt may have taken the place of the link's connection.
    core.nudge("test");
    wait_for(&mut states, |s| connected(s) == [true]).await;
    a.connected().await;
    // Said again on reconnecting, if it did; either way it gets through.
    post(core, 1);
    assert_eq!(a.next(note_of).await, (true, key(1)));
    stop(core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_desktop_too_many_is_refused_and_not_kept() {
    let _serial = SERIAL.lock().await;
    drain();
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let mut desks = Vec::new();
    for name in ["1", "2", "3", "4", "5", "6", "7", "8"] {
        desks.push(Desk::pair(core, name).await);
    }
    assert_eq!(desks.len(), MAX_DESKTOPS);
    let other_dir = tempfile::tempdir().unwrap();
    let other = Desktop::bind(
        DeviceIdentity::generate().unwrap(),
        TrustStore::open(other_dir.path().join("peers.json")).unwrap(),
        LocalInfo::new("9", Platform::Linux),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .unwrap();
    let address = format!("127.0.0.1:{}", other.local_addr().unwrap().port());
    let code = other.open_code_pairing();
    let (hub, _events) =
        DesktopHub::spawn(Arc::new(other), LinkConfig::default(), Outbox::in_memory());
    // Only pairing tells which desktop a code is for, so it's undone after.
    assert!(core
        .pair_with_code(&[address], code.as_str())
        .await
        .is_err());
    tokio::time::timeout(SOON, async {
        while core.phone.trusted_peers().len() > MAX_DESKTOPS
            || !hub.desktop().trusted_peers().is_empty()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("both sides forget it");
    assert_eq!(state().desktops.len(), MAX_DESKTOPS);
    stop(core).await;
}
