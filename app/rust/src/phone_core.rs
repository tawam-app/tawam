//! The phone's long-lived core: one per process, shared by the platform
//! (Android JNI in `crate::android`, iOS C ABI in `crate::ios`) and the
//! Flutter UI (through FRB, `crate::api::phone`).
//!
//! The platform starts it and owns its lifetime; the UI attaches to whatever
//! is running. Its state is published on a watch channel that exists before
//! the core starts, so observers can subscribe in any order.

// Only the Android JNI shim calls every platform API; iOS uses some of them,
// other targets run tests. staticlib/cdylib treat
// unused `pub` as dead.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context};
use tawam_core::battery;
use tawam_core::capabilities;
use tawam_core::clipboard::{self, Bulk, Clip, ClipboardSync};
use tawam_core::diagnose::Facts;
use tawam_core::discovery::{canonical_addr, format_addr, parse_manual_address, Browser};
use tawam_core::dnd;
use tawam_core::eventlog::EventLog;
use tawam_core::identity::{load_or_create, DeviceId, KeySealer, SealedKeyStore};
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::link::LinkConfig;
use tawam_core::links;
use tawam_core::notifications::{self, AppList, Forwarder};
use tawam_core::outbox::Outbox;
use tawam_core::pairing::code::PairingCode;
use tawam_core::pairing::invite::PairingInvite;
use tawam_core::protocol::{v1, Body, LocalInfo};
use tawam_core::settings::{Settings, SettingsFile};
use tawam_core::transfer::{
    is_file_message, Direction, LocalFile, ReceiveConfig, StopReason, TransferEvent, Transfers,
    Wire,
};
use tawam_core::transport::phone::Phone;
use tawam_core::transport::session::Session;
use tawam_core::trust::{TrustStore, TrustedPeer};
use tawam_core::Platform;
use tokio::runtime::Runtime;
use tokio::sync::watch;

use crate::api::phone::{DesktopInfo, LinkState, NearbyDesktop, PhoneState};

mod camera;
mod controls;
mod media;
mod mirror;
mod power;
mod screen;
// Only the phone shims pull these commands.
#[cfg_attr(not(target_os = "android"), allow(unused_imports))]
pub use camera::{take_camera_commands, CameraCommand};
#[cfg(any(target_os = "ios", test))]
pub use controls::subscribe_control_commands;
#[cfg_attr(
    not(any(target_os = "android", target_os = "ios")),
    allow(unused_imports)
)]
pub use controls::take_control_commands;
#[cfg_attr(not(target_os = "android"), allow(unused_imports))]
pub use media::{take_desktop_media, take_media_commands, DesktopMedia, MediaCommand};
#[cfg_attr(not(target_os = "android"), allow(unused_imports))]
pub use mirror::{
    set_control_service, set_dimmed, subscribe_mirror, take_mirror_commands, take_mirror_input,
    FrameAnswer, MirrorCommand, MirrorInput,
};
#[cfg_attr(not(target_os = "ios"), allow(unused_imports))]
pub use screen::{take_screen_commands, ScreenCommand};

/// How long the pairing screen keeps looking for desktops.
const BROWSE_FOR: Duration = Duration::from_secs(180);

/// How long "Why isn't it connecting?" looks for desktops over mDNS.
const DIAGNOSE_BROWSE: Duration = Duration::from_secs(5);

/// Longest it waits for a fresh connection attempt to end.
const DIAGNOSE_ATTEMPT: Duration = Duration::from_secs(20);

/// While searching, log every this many attempts (not each one).
const LOG_EVERY_ATTEMPTS: u32 = 10;

static CORE: OnceLock<PhoneCore> = OnceLock::new();
static STARTING: Mutex<()> = Mutex::new(());
static STATE: LazyLock<watch::Sender<PhoneState>> =
    LazyLock::new(|| watch::channel(PhoneState::not_started()).0);
/// What the desktop copied, for the phone's clipboard, latest only; the
/// number tells two copies of the same thing apart.
static CLIPBOARD_IN: LazyLock<watch::Sender<(u64, Option<Clip>)>> =
    LazyLock::new(|| watch::channel((0, None)).0);
/// Bumped when the clipboard switches change from the desktop's side, for
/// the settings screen to show.
static CLIPBOARD_SETTINGS: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);
/// What the desktop asked done to the phone's notifications, oldest first;
/// [`NOTIFICATION_WAKE`] is bumped for each.
static NOTIFICATION_COMMANDS: Mutex<VecDeque<NotificationCommand>> = Mutex::new(VecDeque::new());
static NOTIFICATION_WAKE: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);

/// Links from the desktop, oldest first, for the Android side to show as
/// notifications; [`LINK_WAKE`] is bumped for each.
static LINKS_IN: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static LINK_WAKE: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);

/// File transfer news for the Android side (progress notifications, moving
/// received files into Downloads), oldest first; [`FILE_WAKE`] is bumped.
static FILE_EVENTS: Mutex<VecDeque<FileEvent>> = Mutex::new(VecDeque::new());
static FILE_WAKE: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);

/// Most commands waiting for the Android side; older ones are dropped.
const MAX_COMMANDS: usize = 100;

/// Most file events waiting; progress for the same transfer is merged first.
const MAX_FILE_EVENTS: usize = 500;

/// A transfer, as the phone's notifications show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferUpdate {
    /// Hex transfer ID.
    pub id: String,
    pub incoming: bool,
    /// "active", "done", "cancelled", "refused" or "failed".
    pub state: &'static str,
    /// The first file's name.
    pub name: String,
    pub files: u32,
    pub done: u64,
    pub total: u64,
    /// Why it stopped, or how many files were skipped; else empty.
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileEvent {
    Transfer(TransferUpdate),
    /// A file is in, checked, at `path` (in the app's private folder): move it
    /// to Downloads, keeping `name`'s folders ("Album/1.jpg").
    Saved {
        id: String,
        path: PathBuf,
        name: String,
    },
}

/// The desktop's user acted on one of the phone's notifications.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationCommand {
    Dismiss {
        key: String,
    },
    Action {
        key: String,
        action_id: String,
    },
    Reply {
        key: String,
        action_id: String,
        text: String,
    },
    /// The desktop's Do Not Disturb went on or off: match it on the phone.
    DoNotDisturb {
        on: bool,
    },
}

/// What happened to a copy the phone tried to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardSend {
    Sent = 0,
    /// Not connected: it goes when the link is back, if within 5 minutes.
    Queued = 1,
    /// Empty, too large, or the same as last time.
    Skipped = 2,
    /// The user turned sending off.
    Off = 3,
    NotPaired = 4,
}

/// What happened to a link the user shared to the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkSend {
    Sent = 0,
    /// Not connected: it goes when the link is back (within a day).
    Queued = 1,
    /// Not a single web link: share it as text instead.
    NotALink = 2,
    NotPaired = 3,
    /// Too many messages waiting already.
    Failed = 4,
}

pub struct PhoneCore {
    runtime: Runtime,
    phone: Arc<Phone>,
    /// Must-deliver messages for the desktop, in `tawam/outbox/`.
    outbox: Outbox,
    link: Mutex<Option<CurrentLink>>,
    /// Bumped for every new link, so a finished link's watcher can't
    /// overwrite the state of the one that replaced it.
    generation: AtomicU64,
    screen_on: AtomicBool,
    /// Connects, disconnects, retries, network and screen changes; never
    /// contents. In `tawam/logs/link.log`, exported for bug reports.
    events: EventLog,
    /// Unix time (ms) the link was last connected, for "last connected …".
    last_connected_ms: Mutex<Option<i64>>,
    settings_file: SettingsFile,
    settings: Mutex<Settings>,
    /// Held from reading the settings to keeping the changed ones, so two
    /// changes at once (the user's, the desktop's) can't undo each other.
    settings_write: Mutex<()>,
    clipboard: Mutex<ClipboardSync>,
    notifications: Mutex<Forwarder>,
    /// Apps that posted notifications, in `tawam/notification_apps.json`.
    notification_apps: Mutex<AppList>,
    /// Do Not Disturb, mirrored with the desktop's.
    dnd: Mutex<dnd::Mirror>,
    /// The battery, as last read.
    battery: Mutex<battery::Reporter>,
    /// The ringer, volume and the like, as last read.
    controls: Mutex<Option<v1::PhoneControls>>,
    /// The desktop takes requests to lock and sleep, as it last said.
    desktop_power: AtomicBool,
    /// Where incoming files are received before Android moves them to
    /// Downloads (`tawam/incoming/`).
    incoming_dir: PathBuf,
    /// Unfinished incoming transfers.
    transfers_state: PathBuf,
    /// Transfers as last reported, for the next update's fields.
    transfers: Mutex<BTreeMap<String, TransferUpdate>>,
    /// Screen mirroring to the desktop, while asked for or running.
    mirror: Mutex<Option<mirror::MirrorSession>>,
    /// The camera sent to the desktop, while asked for or running.
    camera: Mutex<Option<camera::CameraSession>>,
    /// An iPhone sends its screen from a broadcast extension, over a helper
    /// connection, not on this link.
    helper_screen: bool,
    screen: Mutex<screen::HelperScreen>,
    /// Calls and players, both ways.
    media: Mutex<media::PhoneMedia>,
}

struct CurrentLink {
    generation: u64,
    desktop: DesktopInfo,
    link: PhoneLink,
    /// File transfers with this desktop; they stop with the link.
    files: Transfers,
    /// Whether the last published status was `Connected` (to log transitions,
    /// not every round-trip update).
    connected: bool,
    /// When the connection was lost, to log how long reconnecting took.
    lost_at: Option<Instant>,
}

/// Starts the core, or returns the running one. State lives in
/// `data_dir/tawam/`; `sealer` seals the device key (the Android Keystore,
/// or the iOS Keychain). `platform` goes in `Hello`. Safe to call from
/// several threads and more than once.
pub fn start(
    data_dir: &Path,
    device_name: &str,
    sealer: impl KeySealer,
    platform: Platform,
) -> anyhow::Result<&'static PhoneCore> {
    let _guard = STARTING.lock().expect("start lock poisoned");
    if let Some(core) = CORE.get() {
        return Ok(core);
    }
    let core = PhoneCore::open(&data_dir.join("tawam"), device_name, sealer, platform)?;
    let core = CORE.get_or_init(|| core);
    core.log(format!(
        "core {} started on {device_name} ({})",
        tawam_core::core_version(),
        core.phone.id().short()
    ));
    match core.phone.trusted_peers().into_iter().next() {
        Some(peer) => {
            core.spawn_link(&peer, None);
        }
        None => core.publish_idle(),
    }
    Ok(core)
}

/// The running core, or an error if the platform hasn't started it.
pub fn get() -> anyhow::Result<&'static PhoneCore> {
    CORE.get().context("the Tawam service isn't running")
}

pub fn state() -> PhoneState {
    STATE.borrow().clone()
}

pub fn subscribe() -> watch::Receiver<PhoneState> {
    STATE.subscribe()
}

/// Bumped whenever there are [`take_notification_commands`] to run.
pub fn subscribe_notification_commands() -> watch::Receiver<u64> {
    NOTIFICATION_WAKE.subscribe()
}

/// The desktop's commands for the phone's notifications, oldest first.
pub fn take_notification_commands() -> Vec<NotificationCommand> {
    NOTIFICATION_COMMANDS
        .lock()
        .expect("lock")
        .drain(..)
        .collect()
}

/// Bumped whenever there are [`take_file_events`].
pub fn subscribe_links() -> watch::Receiver<u64> {
    LINK_WAKE.subscribe()
}

/// Links from the desktop not yet shown, oldest first.
pub fn take_links() -> Vec<String> {
    LINKS_IN.lock().expect("lock").drain(..).collect()
}

/// Goes up each time the desktop answers: on connecting, then every heartbeat.
static HEARD: AtomicU64 = AtomicU64::new(0);

/// Counts the desktop's answers. An app back from being suspended may still
/// be told it's connected over a dead link; a higher count proves it is.
pub fn heard() -> u64 {
    HEARD.load(Ordering::Relaxed)
}

pub fn subscribe_file_events() -> watch::Receiver<u64> {
    FILE_WAKE.subscribe()
}

pub fn take_file_events() -> Vec<FileEvent> {
    FILE_EVENTS.lock().expect("lock").drain(..).collect()
}

fn push_file_event(event: FileEvent) {
    let mut queue = FILE_EVENTS.lock().expect("lock");
    // Only the latest progress of a transfer matters.
    if let FileEvent::Transfer(update) = &event {
        if update.state == "active" {
            if let Some(FileEvent::Transfer(last)) = queue.back_mut() {
                if last.id == update.id && last.state == "active" {
                    *last = update.clone();
                    drop(queue);
                    FILE_WAKE.send_modify(|n| *n += 1);
                    return;
                }
            }
        }
    }
    if queue.len() >= MAX_FILE_EVENTS {
        queue.pop_front();
    }
    queue.push_back(event);
    drop(queue);
    FILE_WAKE.send_modify(|n| *n += 1);
}

/// Texts and images from the desktop to put on the phone's clipboard.
pub fn subscribe_clipboard() -> watch::Receiver<(u64, Option<Clip>)> {
    CLIPBOARD_IN.subscribe()
}

/// Bumped when the desktop changed the clipboard switches.
pub fn subscribe_clipboard_settings() -> watch::Receiver<u64> {
    CLIPBOARD_SETTINGS.subscribe()
}

impl PhoneCore {
    fn open(
        dir: &Path,
        device_name: &str,
        sealer: impl KeySealer,
        platform: Platform,
    ) -> anyhow::Result<Self> {
        std::fs::create_dir_all(dir).context("creating the data directory")?;
        // Only the sealed key is on disk; a plain-text one is replaced.
        let identity = load_or_create(&SealedKeyStore::new(dir.join("identity.json"), sealer))
            .context("loading the device identity")?;
        let trust = TrustStore::open(dir.join("peers.json")).context("opening the trust store")?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("tawam-core")
            .enable_all()
            .build()
            .context("starting the runtime")?;
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).context("creating the log directory")?;
        let events = EventLog::with_file(logs.join("link.log")).echo_to_logcat();
        let outbox = Outbox::open(dir.join("outbox"));
        let settings_file = SettingsFile::new(dir.join("settings.json"));
        let settings = settings_file.load();
        let notification_apps = AppList::open(dir.join("notification_apps.json"));
        let local = LocalInfo::new(device_name, platform);
        // The endpoint binds its socket on the runtime it's created in.
        let phone = {
            let _entered = runtime.enter();
            Phone::new(identity, trust, local).context("opening the network endpoint")?
        };
        Ok(Self {
            runtime,
            phone: Arc::new(phone),
            outbox,
            link: Mutex::new(None),
            generation: AtomicU64::new(0),
            screen_on: AtomicBool::new(true),
            events,
            last_connected_ms: Mutex::new(None),
            settings_file,
            settings: Mutex::new(settings),
            settings_write: Mutex::new(()),
            clipboard: Mutex::new(ClipboardSync::default()),
            notifications: Mutex::new(Forwarder::default()),
            notification_apps: Mutex::new(notification_apps),
            dnd: Mutex::new(dnd::Mirror::new()),
            battery: Mutex::new(battery::Reporter::default()),
            controls: Mutex::new(None),
            desktop_power: AtomicBool::new(false),
            incoming_dir: dir.join("incoming"),
            transfers_state: dir.join("transfers.json"),
            transfers: Mutex::new(BTreeMap::new()),
            mirror: Mutex::new(None),
            camera: Mutex::new(None),
            helper_screen: platform == Platform::Ios,
            screen: Mutex::new(screen::HelperScreen::default()),
            media: Mutex::new(media::PhoneMedia::default()),
        })
    }

    /// Sends files to the desktop (queued until connected). Returns how many
    /// transfers that made.
    pub fn send_files(&self, files: Vec<LocalFile>) -> anyhow::Result<usize> {
        let link = self.lock_link();
        let current = link.as_ref().context("pair Tawam with a desktop first")?;
        if current.link.refuses(capabilities::FILES) {
            bail!("the desktop doesn't take files");
        }
        let count = files.len();
        let ids = current.files.send(files);
        self.log(format!("sending {count} file(s)"));
        Ok(ids.len())
    }

    /// Files still to send to `desktop`. One for each, so another desktop
    /// paired later can't get them.
    fn sending_file(&self, desktop: &DeviceId) -> PathBuf {
        self.transfers_state
            .with_file_name(format!("sending-{}.json", desktop.to_hex()))
    }

    /// Unpaired: nothing still waiting goes anywhere.
    fn forget_sends(&self) {
        self.transfers.lock().expect("lock").clear();
        let Some(dir) = self.transfers_state.parent() else {
            return;
        };
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with("sending-") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    pub fn cancel_transfer(&self, id: &str) {
        let Some(id) = parse_transfer_id(id) else {
            return;
        };
        if let Some(current) = self.lock_link().as_ref() {
            current.files.cancel(id);
        }
    }

    fn transfer_engine(&'static self, link: &PhoneLink, desktop: &DeviceId) -> Transfers {
        let receive = ReceiveConfig {
            dir: self.incoming_dir.clone(),
            state: self.transfers_state.clone(),
            enabled: Arc::new(|| get().is_ok_and(|core| core.settings().files_receive)),
            free_space: Arc::new(free_space),
        };
        // iOS often ends the app in the background, so keep what's left to send.
        // Android's shared files are open handles, which can't be kept.
        let (engine, mut events) = if cfg!(target_os = "ios") {
            Transfers::spawn_keeping_sends(link.wire(), receive, self.sending_file(desktop))
        } else {
            Transfers::spawn(link.wire(), receive)
        };
        self.runtime.spawn(async move {
            while let Some(event) = events.recv().await {
                self.transfer_event(event);
            }
        });
        engine
    }

    fn transfer_event(&self, event: TransferEvent) {
        let mut transfers = self.transfers.lock().expect("lock");
        let update = match event {
            TransferEvent::Started {
                id,
                direction,
                files,
                total,
                first,
            } => {
                let incoming = direction == Direction::Incoming;
                self.log(format!(
                    "{} {files} file(s), {total} bytes",
                    if incoming { "receiving" } else { "sending" }
                ));
                TransferUpdate {
                    id: hex(&id),
                    incoming,
                    state: "active",
                    name: first,
                    files: files as u32,
                    done: 0,
                    total,
                    detail: String::new(),
                }
            }
            TransferEvent::Progress { id, done, .. } => {
                let Some(t) = transfers.get(&hex(&id)) else {
                    return;
                };
                TransferUpdate { done, ..t.clone() }
            }
            TransferEvent::Saved { id, path, name } => {
                // The sender's name: Downloads picks "name (1)" itself if it's taken.
                let name = name.to_string_lossy().into_owned();
                drop(transfers);
                return push_file_event(FileEvent::Saved {
                    id: hex(&id),
                    path,
                    name,
                });
            }
            TransferEvent::Finished { id, failed, .. } => {
                let Some(t) = transfers.remove(&hex(&id)) else {
                    return;
                };
                self.log(format!("transfer done, {failed} file(s) skipped"));
                let detail = if failed > 0 {
                    format!("{failed} file(s) arrived damaged and were skipped")
                } else {
                    String::new()
                };
                drop(transfers);
                return push_file_event(FileEvent::Transfer(TransferUpdate {
                    state: "done",
                    done: t.total,
                    detail,
                    ..t
                }));
            }
            TransferEvent::Stopped { id, reason, .. } => {
                let Some(t) = transfers.remove(&hex(&id)) else {
                    return;
                };
                let (state, detail) = match reason {
                    StopReason::Refused(v1::FileRefusal::Off) => {
                        ("refused", "The desktop has receiving files turned off")
                    }
                    StopReason::Refused(v1::FileRefusal::NoSpace) => {
                        ("refused", "Not enough space on the desktop")
                    }
                    StopReason::Refused(_) => ("refused", "The desktop couldn't take these files"),
                    StopReason::CancelledHere => ("cancelled", "Cancelled"),
                    StopReason::CancelledThere => ("cancelled", "Cancelled on the desktop"),
                    StopReason::GaveUp => ("failed", "Not finished within a day"),
                    StopReason::Unreadable => ("failed", "A file couldn't be read any more"),
                };
                self.log(format!("transfer stopped: {detail}"));
                drop(transfers);
                return push_file_event(FileEvent::Transfer(TransferUpdate {
                    state,
                    detail: detail.into(),
                    ..t
                }));
            }
        };
        transfers.insert(update.id.clone(), update.clone());
        drop(transfers);
        push_file_event(FileEvent::Transfer(update));
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().expect("lock").clone()
    }

    /// Makes `change` to the latest settings, then saves and keeps them, one
    /// change at a time: one the desktop sets off (its wake-up addresses)
    /// can't put back a switch the user just turned off.
    pub fn update_settings(&self, change: impl FnOnce(&mut Settings)) -> anyhow::Result<()> {
        {
            let _writing = self.settings_write.lock().expect("lock");
            let mut settings = self.settings();
            change(&mut settings);
            self.settings_file
                .save(&settings)
                .context("saving settings")?;
            *self.settings.lock().expect("lock") = settings;
        }
        // After letting go: these take the link lock, which unpairing holds
        // while it waits for `settings_write`.
        self.mirror_send_control();
        self.media_settings_changed();
        self.controls_settings_changed();
        Ok(())
    }

    /// Whether a clipboard change would go anywhere: sending is on and a
    /// desktop is paired. Android checks this before reading the clipboard on
    /// its own, so a phone with nowhere to send it never reads it.
    pub fn clipboard_wanted(&self) -> bool {
        self.settings().clipboard_send && self.is_paired()
    }

    /// The phone's clipboard holds `clip`: send it to the desktop. `explicit`
    /// when the user asked (share sheet, tile), which sends even a repeat,
    /// and even with sending copies by themselves turned off; the desktop
    /// takes it even with taking copies turned off.
    pub fn send_clipboard(&self, clip: Clip, explicit: bool) -> ClipboardSend {
        if !explicit && !self.settings().clipboard_send {
            return ClipboardSend::Off;
        }
        let link = self.lock_link();
        let Some(current) = link.as_ref() else {
            return ClipboardSend::NotPaired;
        };
        if current.connected {
            let cap = match &clip {
                Clip::Text(_) => capabilities::CLIPBOARD_TEXT,
                Clip::Image(_) => capabilities::CLIPBOARD_IMAGE,
            };
            if current.link.refuses(cap) {
                return ClipboardSend::Skipped;
            }
        }
        let mut sync = self.clipboard.lock().expect("lock");
        match sync.copied(clip, current.connected, explicit) {
            Some(clip) => {
                self.send_clip(current, clip, explicit);
                ClipboardSend::Sent
            }
            None if !current.connected && sync.has_unsent() => ClipboardSend::Queued,
            None => ClipboardSend::Skipped,
        }
    }

    /// Text the user shared: if it's a web link, asks the desktop to open it.
    pub fn send_link(&self, text: &str) -> LinkSend {
        let Some(url) = links::link_in(text) else {
            return LinkSend::NotALink;
        };
        let url = self.at_playing_position(url);
        let link = self.lock_link();
        let Some(current) = link.as_ref() else {
            return LinkSend::NotPaired;
        };
        if current.link.refuses(capabilities::LINKS) {
            return LinkSend::Failed;
        }
        let body = Body::OpenUrl(v1::OpenUrl {
            url,
            sent_at_ms: unix_ms(),
        });
        match current.link.send_reliable(body) {
            Ok(_) if current.connected => {
                self.log("link sent");
                LinkSend::Sent
            }
            Ok(_) => {
                self.log("link queued until the desktop is back");
                LinkSend::Queued
            }
            Err(e) => {
                self.log(format!("link not sent: {e}"));
                LinkSend::Failed
            }
        }
    }

    /// The desktop sent a link: hand it to Android to show (it can't open
    /// the browser from the background, and asking first is right anyway).
    fn link_received(&self, open: &v1::OpenUrl) {
        if self.settings().links == links::LinkPolicy::Off {
            self.log("link from the desktop ignored (off)");
            return;
        }
        let Some(url) = links::for_phone(&open.url) else {
            self.log("link from the desktop ignored (not http, https, mailto, tel or geo)");
            return;
        };
        self.log("link from the desktop");
        let mut queue = LINKS_IN.lock().expect("lock");
        if queue.len() >= MAX_COMMANDS {
            queue.pop_front();
        }
        queue.push_back(url.into());
        drop(queue);
        LINK_WAKE.send_modify(|n| *n += 1);
    }

    /// Sends a copy to the desktop: text as a message, an image on a bulk
    /// stream.
    fn send_clip(&self, current: &CurrentLink, clip: Clip, manual: bool) {
        let what = format!("clipboard {} ({} bytes)", clip.kind(), clip.len());
        match clip {
            Clip::Text(text) => {
                current.link.send(clipboard::text_body(text, manual));
                self.log(format!("{what} sent"));
            }
            Clip::Image(image) => {
                let wire = current.link.wire();
                self.runtime.spawn(async move {
                    let sent = match wire.open_bulk().await {
                        Ok(stream) => clipboard::send_image(stream, &image, manual)
                            .await
                            .map_err(|e| e.to_string()),
                        Err(e) => Err(e.to_string()),
                    };
                    if let Ok(core) = get() {
                        match sent {
                            Ok(()) => core.log(format!("{what} sent")),
                            Err(e) => core.log(format!("{what} not sent: {e}")),
                        }
                    }
                });
            }
        }
    }

    /// The desktop sent its clipboard; `manual` if its user sent it on
    /// purpose, which is taken even with taking copies turned off.
    fn clipboard_received(&self, clip: Clip, manual: bool) {
        if !self.settings().clipboard_receive && !manual {
            return;
        }
        if let Some(clip) = self.clipboard.lock().expect("lock").received(clip, manual) {
            self.log(format!(
                "clipboard {} from the desktop ({} bytes)",
                clip.kind(),
                clip.len()
            ));
            CLIPBOARD_IN.send_modify(|(n, latest)| {
                *n += 1;
                *latest = Some(clip);
            });
        }
    }

    /// The user changed the clipboard switches: keep them, and tell the
    /// desktop so its own match.
    pub fn set_clipboard_switches(&self, send: bool, receive: bool) -> anyhow::Result<()> {
        let mut changed = false;
        self.update_settings(|s| {
            changed = s.clipboard_send != send || s.clipboard_receive != receive;
            if changed {
                s.clipboard_send = send;
                s.clipboard_receive = receive;
                s.clipboard_changed_ms = unix_ms();
            }
        })?;
        if changed {
            let body = clipboard::settings_body(&self.settings());
            if let Some(current) = self.lock_link().as_ref() {
                current.link.send(body);
            }
        }
        Ok(())
    }

    /// The desktop's clipboard switches came: take them, mirrored, if they
    /// changed after this phone's.
    fn clipboard_settings_received(&self, theirs: &v1::ClipboardSettings) {
        let mut changed = false;
        let saved = self.update_settings(|s| changed = clipboard::apply_settings(s, theirs));
        match saved {
            Ok(()) if changed => {
                self.log("clipboard switches changed on the desktop");
                CLIPBOARD_SETTINGS.send_modify(|n| *n += 1);
            }
            Ok(()) => {}
            Err(e) => self.log(format!("clipboard switches not taken: {e}")),
        }
    }

    /// A notification was posted or updated on the phone: send it if the
    /// user allows it (feature on, app allowed), hiding what looks like a
    /// one-time code if the user asked for that.
    pub fn post_notification(&self, mut n: v1::NotificationPosted) {
        let settings = self.settings();
        self.notification_apps
            .lock()
            .expect("lock")
            .saw(&n.app_package, &n.app_name);
        if !settings.notifications || !settings.app_notifications(&n.app_package) {
            return;
        }
        if settings.notification_hide_codes && notifications::shows_code(&n) {
            notifications::hide_contents(&mut n);
        }
        let link = self.lock_link();
        let Some(current) = link.as_ref() else {
            return;
        };
        let body = self
            .notifications
            .lock()
            .expect("lock")
            .posted(n, current.connected);
        if let Some(body) = body {
            current.link.send(body);
        }
    }

    /// A notification left the phone: take it off the desktop too.
    pub fn remove_notification(&self, key: &str) {
        let link = self.lock_link();
        let Some(current) = link.as_ref() else {
            return;
        };
        let body = self
            .notifications
            .lock()
            .expect("lock")
            .removed(key, current.connected);
        if let Some(body) = body {
            current.link.send(body);
        }
    }

    /// Apps that have posted notifications: (package, name, allowed).
    pub fn notification_apps(&self) -> Vec<(String, String, bool)> {
        let settings = self.settings();
        self.notification_apps
            .lock()
            .expect("lock")
            .apps()
            .iter()
            .map(|(package, name)| {
                let allowed = settings.app_notifications(package);
                (package.clone(), name.clone(), allowed)
            })
            .collect()
    }

    /// The desktop dismissed, pressed a button on, or replied to one of the
    /// phone's notifications: queue it for the Android side, if the app's
    /// notifications are still allowed.
    fn notification_command(&self, body: &Body) {
        let (command, what) = match body {
            Body::NotificationRemoved(r) => (
                NotificationCommand::Dismiss { key: r.key.clone() },
                "dismissal",
            ),
            Body::NotificationAction(a) => (
                NotificationCommand::Action {
                    key: a.key.clone(),
                    action_id: a.action_id.clone(),
                },
                "notification action",
            ),
            Body::NotificationReply(r) if r.text.len() <= notifications::MAX_REPLY => (
                NotificationCommand::Reply {
                    key: r.key.clone(),
                    action_id: r.action_id.clone(),
                    text: r.text.clone(),
                },
                "reply",
            ),
            _ => return,
        };
        let key = match &command {
            NotificationCommand::Dismiss { key }
            | NotificationCommand::Action { key, .. }
            | NotificationCommand::Reply { key, .. } => key,
            NotificationCommand::DoNotDisturb { .. } => return,
        };
        let settings = self.settings();
        let allowed = settings.notifications
            && key.len() <= notifications::MAX_KEY
            && notifications::package_of_key(key).is_some_and(|p| settings.app_notifications(p));
        if !allowed {
            return;
        }
        if let NotificationCommand::Dismiss { key } = &command {
            // Gone on the desktop already: nothing to send back when Android removes it.
            self.notifications.lock().expect("lock").forget(key);
        }
        self.log(format!("{what} from the desktop"));
        queue_notification_command(command);
    }

    /// Whether Android may carry out the desktop's `command` on `n`, a
    /// notification on the phone now, given as the listener would post it:
    /// only if the phone would send it now (feature on, app allowed, not
    /// hidden for a code), and only through a button or reply it would send.
    pub fn notification_command_allowed(
        &self,
        n: v1::NotificationPosted,
        command: notifications::Command,
    ) -> bool {
        let settings = self.settings();
        settings.notifications
            && settings.app_notifications(&n.app_package)
            && notifications::command_allowed(n, settings.notification_hide_codes, command)
    }

    /// Android's Do Not Disturb, as the notification listener reads it (on
    /// connecting to it, and on every change): tell the desktop if it changed.
    pub fn dnd_changed(&self, on: bool) {
        let link = self.lock_link();
        let connected = link.as_ref().is_some_and(|c| c.connected);
        let body = self
            .dnd
            .lock()
            .expect("lock")
            .read(on, unix_ms(), connected);
        if let (Some(body), Some(current)) = (body, link.as_ref()) {
            if self.settings().dnd_mirror {
                current.link.send(body);
                self.log(format!(
                    "Do Not Disturb {}, told the desktop",
                    if on { "on" } else { "off" }
                ));
            }
        }
    }

    /// The phone's battery, on every change it reports: tell the desktop if
    /// it's different.
    pub fn battery_changed(&self, percent: u32, charging: bool) {
        let body = self
            .battery
            .lock()
            .expect("lock")
            .read(battery::Battery { percent, charging });
        let link = self.lock_link();
        if let (Some(body), Some(current)) = (body, link.as_ref()) {
            if current.connected {
                current.link.send(body);
            }
        }
    }

    /// Android didn't set Do Not Disturb as the desktop asked.
    pub fn dnd_not_applied(&self, on: bool) {
        self.dnd.lock().expect("lock").not_applied(on);
    }

    fn dnd_received(&self, msg: &v1::DoNotDisturb) {
        if !self.settings().dnd_mirror {
            return;
        }
        if let Some(on) = self.dnd.lock().expect("lock").received(msg) {
            self.log(format!(
                "Do Not Disturb {} from the desktop",
                if on { "on" } else { "off" }
            ));
            queue_notification_command(NotificationCommand::DoNotDisturb { on });
        }
    }
}

/// Hands a command to the notification listener (Kotlin), dropping the
/// oldest past [`MAX_COMMANDS`].
fn queue_notification_command(command: NotificationCommand) {
    let mut queue = NOTIFICATION_COMMANDS.lock().expect("lock");
    if queue.len() >= MAX_COMMANDS {
        queue.pop_front();
    }
    queue.push_back(command);
    drop(queue);
    NOTIFICATION_WAKE.send_modify(|n| *n += 1);
}

impl PhoneCore {
    pub fn is_paired(&self) -> bool {
        self.lock_link().is_some()
    }

    /// iOS closed the UDP socket while suspended: bind a fresh one on the
    /// same QUIC endpoint, before the next dial. Android never calls this.
    pub fn rebind_endpoint(&self) -> anyhow::Result<()> {
        self.phone
            .rebind()
            .context("rebinding the network socket")?;
        self.log("rebound the network socket");
        Ok(())
    }

    /// Network or app state changed (`why`, for the log): retry now rather
    /// than after the backoff.
    pub fn nudge(&self, why: &str) {
        if let Some(current) = self.lock_link().as_ref() {
            if !current.connected {
                self.log(format!("{why}: retrying now"));
            }
            current.link.nudge();
        }
    }

    pub fn set_screen_on(&self, on: bool) {
        let was = self.screen_on.swap(on, Ordering::Relaxed);
        if was != on {
            self.log(if on { "screen on" } else { "screen off" });
        }
        if let Some(current) = self.lock_link().as_ref() {
            current.link.set_screen_on(on);
        }
    }

    pub fn log(&self, event: impl AsRef<str>) {
        self.events.record(event);
    }

    /// The whole log, oldest first, for a bug report.
    pub fn export_log(&self) -> String {
        self.events.export()
    }

    /// Desktops announcing themselves on this network, refreshed as they're
    /// found, for the pairing screen. `send` gets the whole list each time and
    /// returns false to stop; it also stops after [`BROWSE_FOR`].
    pub async fn watch_nearby(
        &'static self,
        mut send: impl FnMut(Vec<NearbyDesktop>) -> bool + Send + 'static,
    ) -> anyhow::Result<()> {
        let mut browser = self
            .runtime
            .spawn(async { Browser::start() })
            .await?
            .context("can't look for desktops on this network")?;
        let task = self.runtime.spawn(async move {
            let deadline = tokio::time::Instant::now() + BROWSE_FOR;
            let mut found: BTreeMap<String, NearbyDesktop> = BTreeMap::new();
            if !send(Vec::new()) {
                return;
            }
            loop {
                // Wake up now and then even with nothing new, to notice that
                // nobody is listening any more.
                let next = tokio::time::timeout(Duration::from_secs(2), browser.next());
                tokio::select! {
                    result = next => match result {
                        Ok(Some(desktop)) => {
                            let addresses: Vec<String> = desktop
                                .addrs
                                .iter()
                                .copied()
                                .filter(usable)
                                .map(|a| format_addr(canonical_addr(a)))
                                .collect();
                            if addresses.is_empty() {
                                continue;
                            }
                            found.insert(
                                desktop.short_id.clone(),
                                NearbyDesktop {
                                    short_id: desktop.short_id,
                                    name: desktop.name,
                                    addresses,
                                },
                            );
                        }
                        Ok(None) => return,
                        Err(_) => {}
                    },
                    _ = tokio::time::sleep_until(deadline) => return,
                }
                if !send(found.values().cloned().collect()) {
                    return;
                }
            }
        });
        task.await?;
        Ok(())
    }

    /// Pairs by code with the desktop at any of `addresses` (typed by the
    /// user, or found nearby), tried in order.
    pub async fn pair_with_code(
        &'static self,
        addresses: &[String],
        code: &str,
    ) -> anyhow::Result<DesktopInfo> {
        let addrs = addresses
            .iter()
            .map(|a| parse_manual_address(a))
            .collect::<Result<Vec<_>, _>>()
            .context("not an IP address")?;
        if addrs.is_empty() {
            bail!("no address to pair with");
        }
        let code = PairingCode::parse(code).context("the code is 6 digits")?;
        self.ensure_unpaired()?;
        let phone = self.phone.clone();
        let result = self
            .runtime
            .spawn(async move { anyhow::Ok(phone.pair_with_code_at(&addrs, &code).await?) })
            .await?;
        self.paired(result)
    }

    pub async fn pair_with_link(&'static self, link: &str) -> anyhow::Result<DesktopInfo> {
        let invite = PairingInvite::parse(link).context("not a Tawam pairing code")?;
        self.ensure_unpaired()?;
        let phone = self.phone.clone();
        let result = self
            .runtime
            .spawn(async move { anyhow::Ok(phone.pair_with_invite(&invite).await?) })
            .await?;
        self.paired(result)
    }

    /// The link carries on with the pairing connection.
    fn paired(
        &'static self,
        result: anyhow::Result<(TrustedPeer, Session)>,
    ) -> anyhow::Result<DesktopInfo> {
        match result {
            Ok((peer, session)) => {
                self.log(format!("paired with {} ({})", peer.name, peer.id.short()));
                Ok(self.spawn_link(&peer, Some(session)))
            }
            Err(e) => {
                self.log(format!("pairing failed: {e:#}"));
                Err(e)
            }
        }
    }

    /// Unpairs: the link tells the desktop if it can, forgets it, and ends;
    /// its watcher then clears the state.
    pub fn unpair(&self) -> anyhow::Result<()> {
        match self.lock_link().as_ref() {
            Some(current) => current.link.unpair(),
            None => bail!("not paired"),
        }
        Ok(())
    }

    /// Fills in `facts` (the network, from Android) with what the phone can
    /// see: retries now, looks for desktops for a few seconds, and waits for
    /// that attempt to end.
    pub async fn diagnose(&'static self, mut facts: Facts) -> anyhow::Result<Facts> {
        let (short_id, start, mut statuses) = {
            let link = self.lock_link();
            let current = link.as_ref().context("not paired")?;
            let start = match current.link.status() {
                LinkStatus::Searching { attempt } => attempt,
                LinkStatus::Connected { .. } => {
                    facts.connected = true;
                    return Ok(facts);
                }
                _ => 0,
            };
            current.link.nudge();
            (
                current.desktop.short_id.clone(),
                start,
                current.link.watch_status(),
            )
        };
        self.log("checking the connection");
        facts.last_addr = self
            .phone
            .trusted_peers()
            .first()
            .and_then(|p| p.last_addr)
            .map(canonical_addr);

        let browse = async move {
            let mut announced = None;
            let mut others = std::collections::BTreeSet::new();
            let Ok(mut browser) = Browser::start() else {
                return (announced, others.len());
            };
            let deadline = tokio::time::Instant::now() + DIAGNOSE_BROWSE;
            while let Ok(Some(desktop)) = tokio::time::timeout_at(deadline, browser.next()).await {
                if desktop.short_id == short_id {
                    let addrs: Vec<SocketAddr> = desktop
                        .addrs
                        .iter()
                        .copied()
                        .filter(usable)
                        .map(canonical_addr)
                        .collect();
                    announced = Some(addrs);
                    break;
                }
                others.insert(desktop.short_id);
            }
            (announced, others.len())
        };
        let attempt = async move {
            let _ = tokio::time::timeout(DIAGNOSE_ATTEMPT, async {
                loop {
                    let connected =
                        matches!(*statuses.borrow_and_update(), LinkStatus::Connected { .. });
                    let failed = self
                        .lock_link()
                        .as_ref()
                        .and_then(|c| c.link.last_failure())
                        .is_some_and(|f| f.attempt > start);
                    if connected || failed || statuses.changed().await.is_err() {
                        return;
                    }
                }
            })
            .await;
        };
        let ((announced, others), ()) = self
            .runtime
            .spawn(async move { tokio::join!(browse, attempt) })
            .await?;
        facts.announced = announced;
        facts.other_desktops = others;
        let link = self.lock_link();
        let current = link.as_ref().context("not paired")?;
        facts.connected = matches!(current.link.status(), LinkStatus::Connected { .. });
        facts.failure = current.link.last_failure().map(|f| f.kind);
        Ok(facts)
    }

    /// Addresses the last connection attempt tried, best first.
    pub fn tried_addresses(&self) -> Vec<SocketAddr> {
        self.lock_link()
            .as_ref()
            .and_then(|c| c.link.last_failure())
            .map(|f| f.tried)
            .unwrap_or_default()
    }

    /// Also tries `address` (typed by the user) to reach the desktop; once it
    /// works, it's remembered as the last-known address.
    pub fn set_desktop_address(&self, address: &str) -> anyhow::Result<()> {
        let addr = parse_manual_address(address).context("not an IP address")?;
        let link = self.lock_link();
        let current = link.as_ref().context("not paired")?;
        current.link.set_manual_addresses(vec![addr]);
        self.log(format!("trying {addr} as typed"));
        Ok(())
    }

    /// One desktop at a time for now.
    fn ensure_unpaired(&self) -> anyhow::Result<()> {
        if self.is_paired() {
            bail!("already paired; unpair first");
        }
        Ok(())
    }

    /// Starts the link to `peer`, with `session` as its first connection
    /// when there is one (just paired).
    fn spawn_link(&'static self, peer: &TrustedPeer, session: Option<Session>) -> DesktopInfo {
        let desktop = desktop_info(peer);
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        let mut link = {
            let _entered = self.runtime.enter();
            match session {
                Some(session) => PhoneLink::spawn_paired(
                    self.phone.clone(),
                    LinkConfig::default(),
                    true,
                    self.outbox.clone(),
                    session,
                ),
                None => PhoneLink::spawn(
                    self.phone.clone(),
                    peer.id,
                    LinkConfig::default(),
                    true,
                    self.outbox.clone(),
                ),
            }
        };
        if !self.screen_on.load(Ordering::Relaxed) {
            link.set_screen_on(false);
        }
        let files = {
            let _entered = self.runtime.enter();
            self.transfer_engine(&link, &peer.id)
        };
        // These end with the link.
        if let Some(mut incoming) = link.take_incoming() {
            let files = files.clone();
            self.runtime.spawn(async move {
                while let Some(envelope) = incoming.recv().await {
                    match envelope.body {
                        Some(Body::ClipboardSet(set)) => {
                            let (clip, manual) = clipboard::from_set(set);
                            self.clipboard_received(clip, manual);
                        }
                        Some(Body::ClipboardSettings(msg)) => {
                            self.clipboard_settings_received(&msg);
                        }
                        Some(Body::OpenUrl(open)) => self.link_received(&open),
                        Some(Body::DoNotDisturb(msg)) => self.dnd_received(&msg),
                        Some(Body::SetPhoneControl(msg)) => self.control_received(&msg),
                        Some(Body::DesktopPowerInfo(msg)) => self.power_info_received(&msg),
                        Some(Body::Allowed(_)) => self.allowed(),
                        Some(body @ (Body::MediaPlayers(_) | Body::MediaCommand(_))) => {
                            self.media_message(body);
                        }
                        Some(
                            body @ (Body::MediaStart(_)
                            | Body::MediaStop(_)
                            | Body::MediaControl(_)
                            | Body::MediaInput(_)
                            | Body::MediaHelperReady(_)),
                        ) => self.mirror_message(&body),
                        Some(body) if is_file_message(&body) => files.message(body),
                        Some(body) => self.notification_command(&body),
                        None => {}
                    }
                }
            });
        }
        if let Some(mut bulk) = link.take_bulk() {
            let files = files.clone();
            self.runtime.spawn(async move {
                while let Some(stream) = bulk.recv().await {
                    let files = files.clone();
                    tokio::spawn(async move {
                        match clipboard::read_bulk(stream).await {
                            Some(Bulk::Image(image, manual)) => {
                                if self
                                    .lock_link()
                                    .as_ref()
                                    .is_some_and(|c| !c.link.refuses(capabilities::CLIPBOARD_IMAGE))
                                {
                                    self.clipboard_received(Clip::Image(image), manual);
                                }
                            }
                            Some(Bulk::File(header, stream)) => {
                                if self
                                    .lock_link()
                                    .as_ref()
                                    .is_some_and(|c| !c.link.refuses(capabilities::FILES))
                                {
                                    files.header(header, stream);
                                }
                            }
                            // The desktop doesn't send media.
                            Some(Bulk::Media(..)) | None => {}
                        }
                    });
                }
            });
        }
        let mut statuses = link.watch_status();
        let old = self.lock_link().replace(CurrentLink {
            generation,
            desktop: desktop.clone(),
            link,
            files,
            connected: false,
            lost_at: None,
        });
        drop(old);
        // Publish "paired" before returning, not when the watcher first runs, so
        // nobody who looks right after sees a paired phone as unpaired.
        self.publish(generation, &LinkStatus::Searching { attempt: 0 });

        self.runtime.spawn(async move {
            loop {
                let status = statuses.borrow_and_update().clone();
                let ended = matches!(status, LinkStatus::Unpaired | LinkStatus::Stopped);
                self.publish(generation, &status);
                if ended || statuses.changed().await.is_err() {
                    return;
                }
            }
        });
        desktop
    }

    fn publish(&self, generation: u64, status: &LinkStatus) {
        let mut link = self.lock_link();
        let Some(current) = link.as_mut().filter(|c| c.generation == generation) else {
            return; // Replaced by a newer link.
        };
        let name = current.desktop.name.clone();
        let mut last_connected = self.last_connected_ms.lock().expect("lock");
        let mut state = PhoneState {
            started: true,
            device_id: self.phone.id().short(),
            desktop: Some(current.desktop.clone()),
            ..PhoneState::not_started()
        };
        match status {
            // Refused is still paired: the link keeps trying, and only the
            // user forgets the desktop.
            LinkStatus::Searching { .. } | LinkStatus::Refused => {
                let refused = *status == LinkStatus::Refused;
                let attempt = match status {
                    LinkStatus::Searching { attempt } => *attempt,
                    _ => 0,
                };
                state.link = if refused {
                    LinkState::Refused
                } else {
                    LinkState::Searching
                };
                state.attempt = attempt;
                if current.connected {
                    current.connected = false;
                    self.desktop_power.store(false, Ordering::Relaxed);
                    self.notifications.lock().expect("lock").on_disconnect();
                    current.files.disconnected();
                    current.lost_at = Some(Instant::now());
                    *last_connected = Some(unix_ms());
                    self.log(format!("lost connection to {name}"));
                    self.mirror_link_lost();
                    self.screen_link_lost();
                    self.media_disconnected();
                } else if attempt > 0 && attempt % LOG_EVERY_ATTEMPTS == 0 {
                    self.log(format!("still looking for {name} (attempt {attempt})"));
                }
                if refused {
                    self.log(format!("{name} didn't accept this phone"));
                }
            }
            LinkStatus::Connected { addr, rtt } => {
                HEARD.fetch_add(1, Ordering::Relaxed);
                state.link = LinkState::Connected;
                // The dual-stack socket reports IPv4 peers as ::ffff:a.b.c.d.
                let addr = canonical_addr(*addr);
                state.address = Some(format_addr(addr));
                state.rtt_ms = rtt.map(|d| d.as_millis().min(u32::MAX as u128) as u32);
                *last_connected = Some(unix_ms());
                if !current.connected {
                    current.connected = true;
                    self.send_on_connecting(current);
                    match current.lost_at.take() {
                        Some(lost) => self.log(format!(
                            "reconnected to {name} at {} after {:.1} s",
                            format_addr(addr),
                            lost.elapsed().as_secs_f64()
                        )),
                        None => self.log(format!("connected to {name} at {}", format_addr(addr))),
                    }
                }
            }
            LinkStatus::Unpaired => {
                self.log(format!("unpaired from {name}"));
                self.desktop_power.store(false, Ordering::Relaxed);
                // Not update_settings: its hooks take the link lock, held here.
                let writing = self.settings_write.lock().expect("lock");
                let mut settings = self.settings();
                settings.wake_macs.clear();
                let _ = self.settings_file.save(&settings);
                *self.settings.lock().expect("lock") = settings;
                drop(writing);
                *self.notifications.lock().expect("lock") = Forwarder::default();
                self.mirror_link_lost();
                self.screen_unpaired();
                self.media_disconnected();
                link.take();
                self.forget_sends();
                state.desktop = None;
                *last_connected = None;
            }
            LinkStatus::Stopped => {
                self.mirror_link_lost();
                self.screen_unpaired();
                self.media_disconnected();
                link.take();
                state.desktop = None;
            }
        }
        state.last_connected_ms = *last_connected;
        state.desktop_power =
            state.link == LinkState::Connected && self.desktop_power.load(Ordering::Relaxed);
        state.can_wake_desktop = state.desktop.is_some() && !self.settings().wake_macs.is_empty();
        STATE.send_replace(state);
    }

    fn publish_idle(&self) {
        STATE.send_replace(PhoneState {
            started: true,
            device_id: self.phone.id().short(),
            ..PhoneState::not_started()
        });
    }

    /// What the desktop hears on each new connection: what's unsent, and the
    /// state it's told only on changes.
    fn send_on_connecting(&self, current: &CurrentLink) {
        let unsent = self.clipboard.lock().expect("lock").on_connect();
        if let Some((clip, manual)) = unsent {
            if manual || self.settings().clipboard_send {
                self.send_clip(current, clip, manual);
            }
        }
        current
            .link
            .send(clipboard::settings_body(&self.settings()));
        for body in self.notifications.lock().expect("lock").on_connect() {
            current.link.send(body);
        }
        if self.settings().dnd_mirror {
            if let Some(body) = self.dnd.lock().expect("lock").connected() {
                current.link.send(body);
            }
        }
        if let Some(body) = self.battery.lock().expect("lock").connected() {
            current.link.send(body);
        }
        self.controls_connected(current);
        self.media_connected(current);
        current.files.connected();
    }

    /// The desktop's user allowed this phone while it was connected: the
    /// desktop dropped what it sent before, so send it again.
    fn allowed(&self) {
        let link = self.lock_link();
        if let Some(current) = link.as_ref().filter(|c| c.connected) {
            self.log(format!("{} allowed this phone", current.desktop.name));
            // Icons went with notifications it dropped: send them again.
            self.notifications.lock().expect("lock").on_disconnect();
            self.send_on_connecting(current);
        }
    }

    fn lock_link(&self) -> std::sync::MutexGuard<'_, Option<CurrentLink>> {
        self.link.lock().expect("link lock poisoned")
    }
}

fn hex(id: &[u8]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_transfer_id(hex: &str) -> Option<tawam_core::files::TransferId> {
    if hex.len() != 32 || !hex.is_ascii() {
        return None;
    }
    let mut id = [0u8; 16];
    for (i, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(id)
}

/// Free bytes where `path` (or its nearest existing parent) is.
#[cfg(any(target_os = "android", target_os = "ios"))]
fn free_space(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    let stat = rustix::fs::statvfs(existing).ok()?;
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn free_space(_path: &Path) -> Option<u64> {
    None
}

fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Addresses a phone can dial. Link-local IPv6 needs an interface scope;
/// mDNS on Android and the desktop doesn't give one, Network.framework does.
fn usable(addr: &SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(v4) => !v4.is_link_local() && !v4.is_unspecified(),
        IpAddr::V6(v6) if v6.is_unspecified() => false,
        IpAddr::V6(v6) if v6.is_unicast_link_local() => {
            matches!(addr, SocketAddr::V6(v6) if v6.scope_id() != 0)
        }
        IpAddr::V6(_) => true,
    }
}

fn desktop_info(peer: &TrustedPeer) -> DesktopInfo {
    DesktopInfo {
        id: peer.id.to_hex(),
        short_id: peer.id.short(),
        name: peer.name.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tawam_core::identity::{DeviceIdentity, FileKeyStore, IdentityError, KeyStore, Zeroizing};
    use tawam_core::link::desktop::DesktopHub;
    use tawam_core::transport::desktop::Desktop;

    use super::*;

    async fn wait_for(
        states: &mut watch::Receiver<PhoneState>,
        what: impl Fn(&PhoneState) -> bool,
    ) {
        tokio::time::timeout(Duration::from_secs(10), states.wait_for(|s| what(s)))
            .await
            .expect("state reached in time")
            .expect("state channel open");
    }

    /// The next file message the desktop gets from the phone.
    async fn next_file_message(
        events: &mut tokio::sync::mpsc::UnboundedReceiver<tawam_core::link::desktop::DesktopEvent>,
    ) -> Body {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(tawam_core::link::desktop::DesktopEvent::Message { envelope, .. }) =
                    events.recv().await
                {
                    if let Some(body) = envelope.body.filter(is_file_message) {
                        return body;
                    }
                }
            }
        })
        .await
        .expect("a file message in time")
    }

    type DesktopEvents =
        tokio::sync::mpsc::UnboundedReceiver<tawam_core::link::desktop::DesktopEvent>;

    /// The desktop asking for the camera, session `id` (16 times that byte).
    fn camera_start(id: u8, facing: v1::CameraFacing) -> Body {
        let mut start = v1::MediaStart {
            session_id: vec![id; 16],
            max_size: tawam_core::media::CAMERA_MAX_SIZE,
            ..Default::default()
        };
        start.set_kind(v1::MediaKind::Camera);
        start.set_facing(facing);
        Body::MediaStart(start)
    }

    /// The camera commands waiting for the platform, once there are some.
    async fn next_camera_commands(wake: &mut watch::Receiver<u64>) -> Vec<CameraCommand> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let commands = take_camera_commands();
                if !commands.is_empty() {
                    return commands;
                }
                wake.changed().await.unwrap();
            }
        })
        .await
        .expect("camera commands in time")
    }

    /// The next message the desktop gets that `pick` takes.
    async fn next_message<T>(events: &mut DesktopEvents, pick: impl Fn(Body) -> Option<T>) -> T {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(tawam_core::link::desktop::DesktopEvent::Message { envelope, .. }) =
                    events.recv().await
                {
                    if let Some(found) = envelope.body.and_then(&pick) {
                        return found;
                    }
                }
            }
        })
        .await
        .expect("the message in time")
    }

    /// The next media stream the phone opens, after its header.
    async fn next_media_stream(
        events: &mut DesktopEvents,
    ) -> (v1::MediaHeader, tawam_core::media::RecvStream) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(tawam_core::link::desktop::DesktopEvent::Bulk { stream, .. }) =
                    events.recv().await
                {
                    if let Some(Bulk::Media(header, stream)) = clipboard::read_bulk(stream).await {
                        return (header, stream);
                    }
                }
            }
        })
        .await
        .expect("a media stream in time")
    }

    async fn next_packet(stream: &mut tawam_core::media::RecvStream) -> Option<v1::MediaPacket> {
        tokio::time::timeout(
            Duration::from_secs(10),
            tawam_core::transport::framing::read_frame(stream),
        )
        .await
        .expect("a packet in time")
        .expect("a packet that decodes")
    }

    /// The camera, as the desktop's webcam: asked for, started, told about,
    /// sent, switched, taken over by a second request, stopped from each
    /// side, and refused while it's off.
    async fn camera_sessions(
        core: &'static PhoneCore,
        hub: &DesktopHub,
        events: &mut DesktopEvents,
        phone: DeviceId,
    ) {
        use v1::CameraFacing::{Back, Front};
        let mut wake = subscribe_mirror();
        take_camera_commands();
        hub.send(&phone, camera_start(1, Front));
        assert_eq!(
            next_camera_commands(&mut wake).await,
            [CameraCommand::Ask {
                desktop: "Test desktop".into(),
                max_size: 1280,
                facing: Front,
            }]
        );
        // Before the platform started it, frames have nowhere to go.
        let size = (1280, 720);
        assert_eq!(
            core.camera_frame(b"x", 0, true, false, size).0,
            FrameAnswer::Stop
        );
        assert!(core.camera_started(1280, 720));
        let (header, mut stream) = next_media_stream(events).await;
        assert_eq!(header.kind(), v1::MediaKind::Camera);
        assert_eq!(header.codec(), v1::MediaCodec::H264);
        assert_eq!((header.width, header.height), (1280, 720));
        assert_eq!(header.session_id, vec![1; 16]);

        // The turn goes to the desktop when it changes, not again.
        core.camera_info(Front, true, 270);
        core.camera_info(Front, true, 270);
        core.camera_info(Front, true, 0);
        let info = |body| match body {
            Body::MediaInfo(info) => Some(info),
            _ => None,
        };
        let first = next_message(events, info).await;
        assert_eq!(
            (first.facing(), first.can_switch, first.rotation),
            (Front, true, 270)
        );
        assert_eq!(next_message(events, info).await.rotation, 0);

        // Config first, with the size; then frames.
        let config = b"\0\0\0\x01\x67sps\0\0\0\x01\x68pps";
        assert_eq!(
            core.camera_frame(config, 0, false, true, size).0,
            FrameAnswer::Sent
        );
        assert_eq!(
            core.camera_frame(b"\0\0\0\x01\x65", 33_000, true, false, size)
                .0,
            FrameAnswer::Sent
        );
        let packet = next_packet(&mut stream).await.unwrap();
        assert!(packet.config && !packet.keyframe);
        assert_eq!(
            (packet.width, packet.height, &packet.data[..]),
            (1280, 720, &config[..])
        );
        let packet = next_packet(&mut stream).await.unwrap();
        assert!(packet.keyframe && !packet.config);
        assert_eq!((packet.pts_us, packet.width), (33_000, 0));

        // The desktop asks for a keyframe and the other camera.
        let control = |keyframe: bool, facing: v1::CameraFacing| {
            let mut control = v1::MediaControl {
                session_id: vec![1; 16],
                request_keyframe: keyframe,
                ..Default::default()
            };
            control.set_facing(facing);
            Body::MediaControl(control)
        };
        hub.send(&phone, control(true, Back));
        assert_eq!(
            next_camera_commands(&mut wake).await,
            [CameraCommand::Switch(Back)]
        );
        assert_eq!(
            core.camera_frame(b"\0\0\0\x01\x41", 66_000, false, false, size)
                .0,
            FrameAnswer::Keyframe
        );
        // The new camera goes on in the same stream.
        assert!(core.camera_started(1280, 720));
        assert_eq!(
            core.camera_frame(b"\0\0\0\x01\x41", 99_000, false, false, size)
                .0,
            FrameAnswer::Keyframe
        );

        // A second request while it runs: a new session, the old stream ends.
        hub.send(&phone, camera_start(2, Back));
        assert_eq!(
            next_camera_commands(&mut wake).await,
            [CameraCommand::Ask {
                desktop: "Test desktop".into(),
                max_size: 1280,
                facing: Back,
            }]
        );
        while next_packet(&mut stream).await.is_some() {}
        assert!(core.camera_started(1280, 720));
        let (header, _stream) = next_media_stream(events).await;
        assert_eq!(header.session_id, vec![2; 16]);

        // The app left the screen: the desktop hears why, frames stop.
        core.camera_stopped(v1::MediaStopReason::Background);
        let stop = |body| match body {
            Body::MediaStop(stop) => Some(stop),
            _ => None,
        };
        let stopped = next_message(events, stop).await;
        assert_eq!(stopped.session_id, vec![2; 16]);
        assert_eq!(stopped.reason(), v1::MediaStopReason::Background);
        assert_eq!(
            core.camera_frame(b"x", 0, false, false, size).0,
            FrameAnswer::Stop
        );
        // A stop for it after that changes nothing.
        let mut late = v1::MediaStop {
            session_id: vec![2; 16],
            ..Default::default()
        };
        late.set_reason(v1::MediaStopReason::User);
        hub.send(&phone, Body::MediaStop(late));

        // Stopped on the desktop.
        hub.send(&phone, camera_start(3, Back));
        next_camera_commands(&mut wake).await;
        assert!(core.camera_started(640, 480));
        let mut stop_3 = v1::MediaStop {
            session_id: vec![3; 16],
            ..Default::default()
        };
        stop_3.set_reason(v1::MediaStopReason::User);
        hub.send(&phone, Body::MediaStop(stop_3));
        assert_eq!(next_camera_commands(&mut wake).await, [CameraCommand::Stop]);
        assert!(!core.camera_started(640, 480));

        // Turned off on the phone: refused at once.
        core.update_settings(|s| s.camera = false).unwrap();
        hub.send(&phone, camera_start(4, Back));
        let refused = next_message(events, stop).await;
        assert_eq!(refused.session_id, vec![4; 16]);
        assert_eq!(refused.reason(), v1::MediaStopReason::Off);
        assert!(take_camera_commands().is_empty());
        core.update_settings(|s| s.camera = true).unwrap();
    }

    /// Stands in for the Android Keystore: seals by flipping bits.
    struct TestSealer;

    impl KeySealer for TestSealer {
        fn seal(&self, key: &[u8]) -> Result<Vec<u8>, IdentityError> {
            Ok(key.iter().map(|b| !b).collect())
        }

        fn unseal(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, IdentityError> {
            Ok(Zeroizing::new(sealed.iter().map(|b| !b).collect()))
        }
    }

    // One test: the core is a process-wide singleton.
    #[tokio::test(flavor = "multi_thread")]
    async fn singleton_pairs_connects_and_unpairs() {
        let mut states = subscribe();
        assert!(!state().started);
        assert!(get().is_err());

        let dir = tempfile::tempdir().unwrap();
        // A plain-text key from before keys were sealed: replaced, never used.
        let old = tawam_core::identity::load_or_create(&FileKeyStore::new(
            dir.path().join("tawam/identity.json"),
        ))
        .unwrap();
        let core = start(dir.path(), "Test phone", TestSealer, Platform::Android).unwrap();
        assert!(std::ptr::eq(
            core,
            start(dir.path(), "again", TestSealer, Platform::Android).unwrap()
        ));
        assert!(state().started);
        assert_eq!(state().link, LinkState::Idle);
        // Nowhere to send the clipboard yet, so Android doesn't read it.
        assert!(!core.clipboard_wanted());
        assert_ne!(core.phone.id(), old.id());
        let file = std::fs::read(dir.path().join("tawam/identity.json")).unwrap();
        let reloaded = SealedKeyStore::new(dir.path().join("tawam/identity.json"), TestSealer)
            .load()
            .unwrap()
            .unwrap();
        assert_eq!(reloaded.id(), core.phone.id());
        let key = reloaded.key_der();
        assert!(!file.windows(key.len()).any(|w| w == key));
        let file = String::from_utf8(file).unwrap();
        assert!(file.contains("\"sealed_key\"") && !file.contains("\"key\""));

        let desktop_dir = tempfile::tempdir().unwrap();
        let desktop = Desktop::bind(
            DeviceIdentity::generate().unwrap(),
            TrustStore::open(desktop_dir.path().join("peers.json")).unwrap(),
            LocalInfo::new("Test desktop", Platform::Linux),
            SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .unwrap();
        let port = desktop.local_addr().unwrap().port();
        let code = desktop.open_code_pairing();
        let (hub, mut events) = DesktopHub::spawn(
            Arc::new(desktop),
            LinkConfig::default(),
            Outbox::in_memory(),
        );

        assert!(core
            .pair_with_code(&["127.0.0.1".into()], "123")
            .await
            .is_err());
        // The first address has nobody listening; pairing moves on to the second.
        let info = core
            .pair_with_code(
                &["127.0.0.1:9".into(), format!("127.0.0.1:{port}")],
                code.as_str(),
            )
            .await
            .unwrap();
        assert_eq!(info.name, "Test desktop");
        assert!(core.is_paired());
        assert!(core.clipboard_wanted());
        wait_for(&mut states, |s| s.link == LinkState::Connected).await;
        assert_eq!(state().address, Some(format!("127.0.0.1:{port}")));
        assert_eq!(state().desktop, Some(info));
        assert!(core
            .pair_with_code(&["127.0.0.1".into()], "123456")
            .await
            .is_err());
        assert!(state().last_connected_ms.is_some());

        // The battery goes now and is dropped: the desktop hasn't allowed the
        // phone yet. Allowing it sends `Allowed`, and the phone sends it again.
        core.battery_changed(30, false);
        let phone_id = hub.connected()[0];
        hub.desktop().confirm(&phone_id).unwrap();
        assert!(hub.send(&phone_id, Body::Allowed(v1::Allowed {})));
        let battery = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(tawam_core::link::desktop::DesktopEvent::Message { envelope, .. }) =
                    events.recv().await
                {
                    if let Some(Body::BatteryStatus(b)) = envelope.body {
                        return b;
                    }
                }
            }
        })
        .await
        .expect("the battery again after Allowed");
        assert_eq!((battery.percent, battery.charging), (30, false));

        // Clipboard, both ways, once the desktop allows the phone.
        let mut clipboard = subscribe_clipboard();
        let from_desktop = Body::ClipboardSet(v1::ClipboardSet {
            text: "from desktop".into(),
            manual: false,
        });
        assert!(hub.send(&phone_id, from_desktop));
        tokio::time::timeout(Duration::from_secs(10), clipboard.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            clipboard.borrow().1,
            Some(Clip::Text("from desktop".into()))
        );
        // Opening the app then reads the same text back: not an echo.
        assert_eq!(
            core.send_clipboard(Clip::Text("from desktop".into()), false),
            ClipboardSend::Skipped
        );
        assert_eq!(
            core.send_clipboard(Clip::Text("from phone".into()), false),
            ClipboardSend::Sent
        );
        let text = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(tawam_core::link::desktop::DesktopEvent::Message { envelope, .. }) =
                    events.recv().await
                {
                    if let Some(Body::ClipboardSet(set)) = envelope.body {
                        return set.text;
                    }
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(text, "from phone");

        // The desktop's user turns its sending off: the phone's switches
        // follow, mirrored. A copy sent by itself is then dropped; one sent
        // on purpose still lands.
        let mut switches = subscribe_clipboard_settings();
        assert!(hub.send(
            &phone_id,
            Body::ClipboardSettings(v1::ClipboardSettings {
                send: false,
                receive: true,
                changed_at_ms: 5_000,
            })
        ));
        tokio::time::timeout(Duration::from_secs(10), switches.changed())
            .await
            .unwrap()
            .unwrap();
        let s = core.settings();
        assert!(s.clipboard_send && !s.clipboard_receive);
        assert_eq!(s.clipboard_changed_ms, 5_000);
        for (text, manual) in [("by itself", false), ("on purpose", true)] {
            assert!(hub.send(&phone_id, clipboard::text_body(text.into(), manual)));
        }
        tokio::time::timeout(Duration::from_secs(10), clipboard.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(clipboard.borrow().1, Some(Clip::Text("on purpose".into())));

        // The phone's user turns receiving back on: the desktop hears it.
        core.set_clipboard_switches(true, true).unwrap();
        let theirs = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(tawam_core::link::desktop::DesktopEvent::Message { envelope, .. }) =
                    events.recv().await
                {
                    if let Some(Body::ClipboardSettings(msg)) = envelope.body {
                        if msg.changed_at_ms > 5_000 {
                            return msg;
                        }
                    }
                }
            }
        })
        .await
        .unwrap();
        assert!(theirs.send && theirs.receive);

        // Notifications: forwarded, unless the app is turned off; the
        // desktop's reply comes back as a command for Android.
        let note = |key: &str, package: &str| v1::NotificationPosted {
            key: key.into(),
            app_package: package.into(),
            app_name: "Chat".into(),
            title: "Sam".into(),
            text: "hi".into(),
            ..Default::default()
        };
        core.update_settings(|s| {
            s.notification_blocked_apps
                .insert("com.example.game".into());
        })
        .unwrap();
        core.post_notification(note("0|com.example.game|1|null|1", "com.example.game"));
        core.post_notification(note(
            "0|com.x8bit.bitwarden|1|null|1",
            "com.x8bit.bitwarden",
        ));
        core.post_notification(note("0|com.example.chat|1|null|1", "com.example.chat"));
        core.post_notification(v1::NotificationPosted {
            text: "Your code is 482913".into(),
            actions: vec![v1::NotificationButton {
                id: "copy".into(),
                title: "Copy 482913".into(),
            }],
            ..note("0|com.example.chat|2|null|1", "com.example.chat")
        });
        let mut next_posted = async || {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if let Some(tawam_core::link::desktop::DesktopEvent::Message {
                        envelope, ..
                    }) = events.recv().await
                    {
                        if let Some(Body::NotificationPosted(n)) = envelope.body {
                            return *n;
                        }
                    }
                }
            })
            .await
            .unwrap()
        };
        let posted = next_posted().await;
        assert_eq!(
            posted.app_package, "com.example.chat",
            "the game is off, and the password manager off by default"
        );
        let hidden = next_posted().await;
        assert_eq!(hidden.text, notifications::HIDDEN_TEXT);
        assert!(hidden.actions.is_empty());
        assert_eq!(core.notification_apps().len(), 3);
        // Android carries out the desktop's commands only on what it was sent.
        let with_buttons = |key: &str, package: &str| v1::NotificationPosted {
            actions: vec![v1::NotificationButton {
                id: "0".into(),
                title: "Mark as read".into(),
            }],
            reply_action_id: "1".into(),
            ..note(key, package)
        };
        let chat = with_buttons("0|com.example.chat|1|null|1", "com.example.chat");
        use notifications::Command;
        assert!(core.notification_command_allowed(chat.clone(), Command::Dismiss));
        assert!(core.notification_command_allowed(chat.clone(), Command::Button("0")));
        assert!(core.notification_command_allowed(chat.clone(), Command::Reply("1")));
        assert!(!core.notification_command_allowed(chat.clone(), Command::Button("1")));
        assert!(!core.notification_command_allowed(
            with_buttons("0|com.example.game|1|null|1", "com.example.game"),
            Command::Button("0")
        ));
        assert!(!core.notification_command_allowed(
            with_buttons("0|com.x8bit.bitwarden|1|null|1", "com.x8bit.bitwarden"),
            Command::Dismiss
        ));
        let with_code = v1::NotificationPosted {
            text: "Your code is 482913".into(),
            ..chat.clone()
        };
        assert!(!core.notification_command_allowed(with_code, Command::Dismiss));
        let mut commands = subscribe_notification_commands();
        hub.send_reliable(
            &phone_id,
            Body::NotificationReply(v1::NotificationReply {
                key: posted.key.clone(),
                action_id: "1".into(),
                text: "on my way".into(),
            }),
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(10), commands.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            take_notification_commands(),
            [NotificationCommand::Reply {
                key: posted.key,
                action_id: "1".into(),
                text: "on my way".into(),
            }]
        );
        core.set_clipboard_switches(false, true).unwrap();
        let off = core.settings();
        assert!(!off.clipboard_send && off.clipboard_changed_ms > 0);
        assert_eq!(
            core.send_clipboard(Clip::Text("x".into()), false),
            ClipboardSend::Off
        );
        assert_ne!(
            core.send_clipboard(Clip::Text("x".into()), true),
            ClipboardSend::Off,
            "sent on purpose"
        );
        assert!(!core.clipboard_wanted());
        assert_eq!(
            SettingsFile::new(dir.path().join("tawam/settings.json")).load(),
            off
        );

        // Files: a share goes out as an offer; an offer from the desktop is
        // answered by the phone's engine, per the receive switch.
        let shared = dir.path().join("shared.jpg");
        std::fs::write(&shared, b"jpeg").unwrap();
        assert_eq!(
            core.send_files(vec![LocalFile::from_path(&shared, "shared.jpg").unwrap()])
                .unwrap(),
            1
        );
        match next_file_message(&mut events).await {
            Body::FileOffer(offer) => assert_eq!(offer.files[0].name, "shared.jpg"),
            other => panic!("expected an offer, got {other:?}"),
        }
        let offer = |id: u8| {
            Body::FileOffer(v1::FileOffer {
                transfer_id: vec![id; 16],
                files: vec![v1::FileEntry {
                    name: "from desktop.txt".into(),
                    size: 5,
                }],
            })
        };
        take_file_events();
        hub.send(&phone_id, offer(1));
        match next_file_message(&mut events).await {
            Body::FileAnswer(answer) => assert!(answer.accept),
            other => panic!("expected an answer, got {other:?}"),
        }
        let started = take_file_events();
        assert!(
            started.iter().any(|e| matches!(
                e,
                FileEvent::Transfer(t) if t.incoming && t.state == "active" && t.name == "from desktop.txt"
            )),
            "{started:?}"
        );
        core.update_settings(|s| s.files_receive = false).unwrap();
        hub.send(&phone_id, offer(2));
        match next_file_message(&mut events).await {
            Body::FileAnswer(answer) => {
                assert!(!answer.accept);
                assert_eq!(answer.refusal(), v1::FileRefusal::Off);
            }
            other => panic!("expected an answer, got {other:?}"),
        }

        // Links: a shared link goes to the desktop, other text doesn't; a
        // link from the desktop waits for Android to show it.
        assert_eq!(core.send_link("just words"), LinkSend::NotALink);
        assert_eq!(
            core.send_link("Look: https://example.com/a"),
            LinkSend::Sent
        );
        let url = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(tawam_core::link::desktop::DesktopEvent::Message { envelope, .. }) =
                    events.recv().await
                {
                    if let Some(Body::OpenUrl(open)) = envelope.body {
                        return open.url;
                    }
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(url, "https://example.com/a");
        take_links();
        let mut links_wake = subscribe_links();
        for url in [
            "javascript:alert(1)",
            "https://example.com/b",
            "tel:+15550100199",
            "tel:*#06#",
        ] {
            hub.send_reliable(
                &phone_id,
                Body::OpenUrl(v1::OpenUrl {
                    url: url.into(),
                    sent_at_ms: 0,
                }),
            )
            .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(10), links_wake.changed())
            .await
            .unwrap()
            .unwrap();
        // Numbers to call too, but never a service code.
        let mut got = take_links();
        for _ in 0..50 {
            if got.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            got.extend(take_links());
        }
        assert_eq!(got, ["https://example.com/b", "tel:+15550100199"]);

        camera_sessions(core, &hub, &mut events, phone_id).await;

        // Diagnostics: connected needs no looking around.
        let facts = core
            .diagnose(tawam_core::diagnose::Facts::default())
            .await
            .unwrap();
        assert!(facts.connected);
        assert!(core.set_desktop_address("not an address").is_err());
        core.set_desktop_address(&format!("127.0.0.1:{port}"))
            .unwrap();
        assert!(core.export_log().contains("trying 127.0.0.1:"));

        // A camera asked for when the pairing ends is stopped.
        let mut wake = subscribe_mirror();
        hub.send(&phone_id, camera_start(9, v1::CameraFacing::Unspecified));
        next_camera_commands(&mut wake).await;
        core.set_screen_on(false);
        core.nudge("test");
        core.unpair().unwrap();
        wait_for(&mut states, |s| s.started && s.desktop.is_none()).await;
        assert_eq!(next_camera_commands(&mut wake).await, [CameraCommand::Stop]);
        assert!(core
            .diagnose(tawam_core::diagnose::Facts::default())
            .await
            .is_err());
        assert_eq!(state().link, LinkState::Idle);
        assert!(!core.is_paired());
        assert!(core.unpair().is_err());

        let log = core.export_log();
        assert!(log.contains("paired with Test desktop"), "{log}");
        assert!(
            log.contains("connected to Test desktop at 127.0.0.1:"),
            "{log}"
        );
        assert!(log.contains("screen off"), "{log}");
        assert!(log.contains("unpaired from Test desktop"), "{log}");
        assert!(!log.contains(code.as_str()), "the log never holds the code");
        hub.shutdown();
    }
}
