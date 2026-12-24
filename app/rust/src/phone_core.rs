//! The phone's long-lived core: one per process, shared by the platform
//! (Android JNI in `crate::android`, iOS C ABI in `crate::ios`) and the
//! Flutter UI (through FRB, `crate::api::phone`).
//!
//! The platform starts it and owns its lifetime; the UI attaches to whatever
//! is running. Its state is published on a watch channel that exists before
//! the core starts, so observers can subscribe in any order.
//!
//! The phone has one link to each desktop it's paired with
//! (docs/several-computers.md). What's kept for one desktop is in its
//! [`CurrentLink`]; a desktop never reaches another's.
//!
//! Lock order: `links` first, then at most the others (`settings_write` then
//! `settings`, `screen`, `mirror`, `camera`, `media`, `transfers` and the
//! rest), never `links` while holding one of them. The std `Mutex` isn't
//! reentrant: only the calls the platform makes and the tasks the core spawns
//! lock `links`; whatever takes [`Links`] or a [`CurrentLink`] is called with
//! it held and must not lock it again.

// Only the Android JNI shim calls every platform API; iOS uses some of them,
// other targets run tests. staticlib/cdylib treat
// unused `pub` as dead.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};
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
use tawam_core::media_control::{Incoming, Outgoing};
use tawam_core::notifications::{self, AppList, Forwarder};
use tawam_core::outbox::Outbox;
use tawam_core::pairing::code::PairingCode;
use tawam_core::pairing::invite::PairingInvite;
use tawam_core::protocol::{v1, Body, Envelope, LocalInfo};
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

use crate::api::phone::{DesktopInfo, LinkState, NearbyDesktop, PairedDesktop, PhoneState};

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

/// Most desktops a phone is paired with at once.
pub const MAX_DESKTOPS: usize = 8;

static CORE: OnceLock<PhoneCore> = OnceLock::new();
static STARTING: Mutex<()> = Mutex::new(());
static STATE: LazyLock<watch::Sender<PhoneState>> =
    LazyLock::new(|| watch::channel(PhoneState::not_started()).0);
/// What a desktop copied, for the phone's clipboard, latest only; the
/// number tells two copies of the same thing apart.
static CLIPBOARD_IN: LazyLock<watch::Sender<(u64, Option<Clip>)>> =
    LazyLock::new(|| watch::channel((0, None)).0);
/// Bumped when the clipboard switches change from a desktop's side, for
/// the settings screen to show.
static CLIPBOARD_SETTINGS: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);
/// What the desktop asked done to the phone's notifications, oldest first;
/// [`NOTIFICATION_WAKE`] is bumped for each.
static NOTIFICATION_COMMANDS: Mutex<VecDeque<NotificationCommand>> = Mutex::new(VecDeque::new());
static NOTIFICATION_WAKE: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);

/// Links from the desktop, oldest first, for the Android side to show as
/// notifications; [`LINK_WAKE`] is bumped for each.
static LINKS_IN: Mutex<VecDeque<IncomingLink>> = Mutex::new(VecDeque::new());
static LINK_WAKE: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);

/// File transfer news for the Android side (progress notifications, moving
/// received files into Downloads), oldest first; [`FILE_WAKE`] is bumped.
static FILE_EVENTS: Mutex<VecDeque<FileEvent>> = Mutex::new(VecDeque::new());
static FILE_WAKE: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);

/// Most commands waiting for the Android side; older ones are dropped.
const MAX_COMMANDS: usize = 100;

/// Most file events waiting; progress for the same transfer is merged first.
const MAX_FILE_EVENTS: usize = 500;

/// The desktop something came from, for the platform to show and answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopRef {
    /// Full device ID, hex.
    pub id: String,
    pub name: String,
}

/// A link a desktop sent, for the user to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingLink {
    pub desktop: DesktopRef,
    pub url: String,
}

/// A transfer, as the phone's notifications show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferUpdate {
    /// The desktop's ID and the transfer's, "desktop.transfer" in hex: two
    /// desktops may pick the same transfer ID.
    pub id: String,
    pub desktop: DesktopRef,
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
        desktop: DesktopRef,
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
    /// Must-deliver messages for the desktops, in `tawam/outbox/`.
    outbox: Outbox,
    links: Mutex<Links>,
    /// Bumped for every new link, so what a replaced link still delivers is
    /// dropped. Also the order they were paired in.
    generation: AtomicU64,
    screen_on: AtomicBool,
    /// Connects, disconnects, retries, network and screen changes; never
    /// contents. In `tawam/logs/link.log`, exported for bug reports.
    events: EventLog,
    /// `tawam/`: each desktop's files are in it, named by its ID.
    dir: PathBuf,
    /// The switches that are about the phone: which apps' notifications stay
    /// on it, code hiding and the first-run steps.
    settings_file: SettingsFile,
    settings: Mutex<Settings>,
    /// Held from reading the phone's settings to keeping the changed ones, so
    /// two changes at once can't undo each other.
    settings_write: Mutex<()>,
    /// Apps that posted notifications, in `tawam/notification_apps.json`.
    notification_apps: Mutex<AppList>,
    /// Do Not Disturb as Android last read it, for a desktop paired later.
    dnd_read: Mutex<Option<bool>>,
    /// The battery, as last read.
    battery: Mutex<battery::Reporter>,
    /// The ringer, volume and the like, as last read.
    controls: Mutex<Option<v1::PhoneControls>>,
    /// Transfers as last reported, for the next update's fields.
    transfers: Mutex<BTreeMap<String, TransferUpdate>>,
    /// Screen mirroring to a desktop, while asked for or running.
    mirror: Mutex<Option<mirror::MirrorSession>>,
    /// The camera sent to a desktop, while asked for or running.
    camera: Mutex<Option<camera::CameraSession>>,
    /// An iPhone sends its screen from a broadcast extension, over a helper
    /// connection, not on this link.
    helper_screen: bool,
    screen: Mutex<screen::HelperScreen>,
    /// Calls and the phone's players.
    media: Mutex<media::PhoneMedia>,
}

/// The paired desktops' links.
type Links = BTreeMap<DeviceId, CurrentLink>;

/// The link to one desktop, and what's kept for that desktop only.
struct CurrentLink {
    generation: u64,
    link: PhoneLink,
    /// File transfers with this desktop; they stop with the link.
    files: Transfers,
    /// Whether `files` takes what the desktop sends (its `files_receive`).
    receiving: Arc<AtomicBool>,
    /// Whether the last status was `Connected` (to log transitions, not
    /// every round-trip update).
    connected: bool,
    /// When the connection was lost, to log how long reconnecting took.
    lost_at: Option<Instant>,
    /// As published.
    state: PairedDesktop,
    /// This desktop's switches, in `tawam/desktops/HEX.json`.
    settings: Settings,
    settings_file: SettingsFile,
    clipboard: ClipboardSync,
    notifications: Forwarder,
    /// Do Not Disturb, mirrored with this desktop's.
    dnd: dnd::Mirror,
    /// The phone's players, as this desktop was told them.
    outgoing: Outgoing,
    /// This desktop's players.
    incoming: Incoming,
    /// When this desktop's media last started or stopped playing, counted
    /// across desktops.
    played: u64,
    /// Goes up each time the desktop answers.
    heard: u64,
}

impl CurrentLink {
    fn name(&self) -> &str {
        &self.state.info.name
    }

    fn desktop_ref(&self) -> DesktopRef {
        DesktopRef {
            id: self.state.info.id.clone(),
            name: self.state.info.name.clone(),
        }
    }

    fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) -> anyhow::Result<()> {
        let mut settings = self.settings.clone();
        change(&mut settings);
        self.settings_file
            .save(&settings)
            .context("saving settings")?;
        self.receiving
            .store(settings.files_receive, Ordering::Relaxed);
        self.settings = settings;
        self.state.can_wake = can_wake(&self.settings);
        Ok(())
    }
}

/// Which link something arrived on.
#[derive(Clone, Copy)]
struct Source {
    desktop: DeviceId,
    generation: u64,
}

/// Parses a desktop's ID from the platform: only the exact hex of one.
fn parse_desktop(id: &str) -> anyhow::Result<DeviceId> {
    DeviceId::from_hex(id).ok().context("not a desktop ID")
}

/// The link to the desktop `id` names.
fn paired_with<'a>(links: &'a Links, id: &str) -> anyhow::Result<&'a CurrentLink> {
    links
        .get(&parse_desktop(id)?)
        .context("not paired with that desktop")
}

/// Sends `body` to `desktop`, if it's still paired.
fn send_to(links: &Links, desktop: &DeviceId, body: Body) {
    if let Some(current) = links.get(desktop) {
        current.link.send(body);
    }
}

fn can_wake(settings: &Settings) -> bool {
    !settings.wake_macs.is_empty() && self::power::wake_broadcast_available()
}

fn settings_path(dir: &Path, desktop: &DeviceId) -> PathBuf {
    dir.join("desktops")
        .join(format!("{}.json", desktop.to_hex()))
}

fn receiving_file(dir: &Path, desktop: &DeviceId) -> PathBuf {
    dir.join(format!("transfers-{}.json", desktop.to_hex()))
}

/// Files still to send to `desktop`.
fn sending_file(dir: &Path, desktop: &DeviceId) -> PathBuf {
    dir.join(format!("sending-{}.json", desktop.to_hex()))
}

/// Moves what an install paired with one desktop kept into that desktop's own
/// files. Safe to run again if it stopped half way.
fn upgrade(dir: &Path, peers: &[TrustedPeer], settings: &Settings) -> anyhow::Result<()> {
    // Written once every paired desktop has its switches. After that a
    // missing file means a newly paired desktop, which gets the defaults, not
    // what was turned on for another.
    let done = dir.join("desktops").join("upgraded");
    if !done.exists() {
        std::fs::create_dir_all(dir.join("desktops")).context("creating the data directory")?;
        for peer in peers {
            let path = settings_path(dir, &peer.id);
            if !path.exists() {
                SettingsFile::new(path)
                    .save(settings)
                    .context("saving settings")?;
            }
        }
        std::fs::write(&done, []).context("saving settings")?;
    }
    let old = dir.join("transfers.json");
    if old.exists() {
        match peers.first() {
            Some(peer) if !receiving_file(dir, &peer.id).exists() => {
                std::fs::rename(&old, receiving_file(dir, &peer.id))
                    .context("keeping unfinished transfers")?;
            }
            // Nobody to finish them with.
            _ => {
                let _ = std::fs::remove_file(&old);
            }
        }
    }
    Ok(())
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
    core.launch();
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

/// The desktops' commands for the phone's notifications, oldest first.
pub fn take_notification_commands() -> Vec<NotificationCommand> {
    NOTIFICATION_COMMANDS
        .lock()
        .expect("lock")
        .drain(..)
        .collect()
}

/// Bumped whenever there are [`take_links`].
pub fn subscribe_links() -> watch::Receiver<u64> {
    LINK_WAKE.subscribe()
}

/// Links from desktops not yet shown, oldest first.
pub fn take_links() -> Vec<IncomingLink> {
    LINKS_IN.lock().expect("lock").drain(..).collect()
}

/// Counts `desktop_id`'s answers: it goes up on connecting, then every
/// heartbeat; 0 if unknown. An app back from being suspended may still be told
/// it's connected over a dead link; a higher count proves it is.
#[cfg_attr(target_os = "android", allow(dead_code))]
pub fn heard(desktop_id: &str) -> u64 {
    let Ok(core) = get() else {
        return 0;
    };
    let links = core.lock_links();
    paired_with(&links, desktop_id).map_or(0, |c| c.heard)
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

/// Texts and images from a desktop to put on the phone's clipboard.
pub fn subscribe_clipboard() -> watch::Receiver<(u64, Option<Clip>)> {
    CLIPBOARD_IN.subscribe()
}

/// Bumped when a desktop changed the clipboard switches.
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
        upgrade(dir, trust.peers(), &settings)?;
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
            links: Mutex::new(Links::new()),
            generation: AtomicU64::new(0),
            screen_on: AtomicBool::new(true),
            events,
            dir: dir.to_owned(),
            settings_file,
            settings: Mutex::new(settings),
            settings_write: Mutex::new(()),
            notification_apps: Mutex::new(notification_apps),
            dnd_read: Mutex::new(None),
            battery: Mutex::new(battery::Reporter::default()),
            controls: Mutex::new(None),
            transfers: Mutex::new(BTreeMap::new()),
            mirror: Mutex::new(None),
            camera: Mutex::new(None),
            helper_screen: platform == Platform::Ios,
            screen: Mutex::new(screen::HelperScreen::default()),
            media: Mutex::new(media::PhoneMedia::default()),
        })
    }

    /// Links to every paired desktop, and publishes the state.
    fn launch(&'static self) {
        let mut links = self.lock_links();
        for peer in self.phone.trusted_peers() {
            self.spawn_link(&mut links, &peer, None);
        }
        self.publish(&links);
    }

    /// Sends files to the desktop `desktop_id` (queued until connected).
    /// Returns how many transfers that made.
    pub fn send_files(&self, desktop_id: &str, files: Vec<LocalFile>) -> anyhow::Result<usize> {
        let links = self.lock_links();
        let current = paired_with(&links, desktop_id)?;
        if current.link.refuses(capabilities::FILES) {
            bail!("the desktop doesn't take files");
        }
        let count = files.len();
        let ids = current.files.send(files);
        self.log(format!("sending {count} file(s) to {}", current.name()));
        Ok(ids.len())
    }

    /// Stops a transfer, by [`TransferUpdate::id`].
    pub fn cancel_transfer(&self, id: &str) {
        let Some((desktop, id)) = id.split_once('.') else {
            return;
        };
        let Some(id) = parse_transfer_id(id) else {
            return;
        };
        if let Ok(current) = paired_with(&self.lock_links(), desktop) {
            current.files.cancel(id);
        }
    }

    fn transfer_engine(
        &'static self,
        link: &PhoneLink,
        desktop: &DeviceId,
        from: DesktopRef,
        receiving: Arc<AtomicBool>,
    ) -> Transfers {
        let receive = ReceiveConfig {
            dir: self.dir.join("incoming").join(desktop.to_hex()),
            state: receiving_file(&self.dir, desktop),
            enabled: Arc::new(move || receiving.load(Ordering::Relaxed)),
            free_space: Arc::new(free_space),
        };
        // iOS often ends the app in the background, so keep what's left to send.
        // Android's shared files are open handles, which can't be kept.
        let (engine, mut events) = if cfg!(target_os = "ios") {
            Transfers::spawn_keeping_sends(link.wire(), receive, sending_file(&self.dir, desktop))
        } else {
            Transfers::spawn(link.wire(), receive)
        };
        self.runtime.spawn(async move {
            while let Some(event) = events.recv().await {
                self.transfer_event(&from, event);
            }
        });
        engine
    }

    fn transfer_event(&self, desktop: &DesktopRef, event: TransferEvent) {
        let key = |id: &[u8]| format!("{}.{}", desktop.id, hex(id));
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
                    id: key(&id),
                    desktop: desktop.clone(),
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
                let Some(t) = transfers.get(&key(&id)) else {
                    return;
                };
                TransferUpdate { done, ..t.clone() }
            }
            TransferEvent::Saved { id, path, name } => {
                // The sender's name: Downloads picks "name (1)" itself if it's taken.
                let name = name.to_string_lossy().into_owned();
                drop(transfers);
                return push_file_event(FileEvent::Saved {
                    id: key(&id),
                    desktop: desktop.clone(),
                    path,
                    name,
                });
            }
            TransferEvent::Finished { id, failed, .. } => {
                let Some(t) = transfers.remove(&key(&id)) else {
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
                let Some(t) = transfers.remove(&key(&id)) else {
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

    /// The switches that are about the phone, not one desktop: apps whose
    /// notifications stay on it, code hiding and the first-run steps.
    pub fn settings(&self) -> Settings {
        self.settings.lock().expect("lock").clone()
    }

    /// Makes `change` to the latest of [`Self::settings`], then saves and keeps
    /// them, one change at a time.
    pub fn update_settings(&self, change: impl FnOnce(&mut Settings)) -> anyhow::Result<()> {
        let _writing = self.settings_write.lock().expect("lock");
        let mut settings = self.settings();
        change(&mut settings);
        self.settings_file
            .save(&settings)
            .context("saving settings")?;
        *self.settings.lock().expect("lock") = settings;
        Ok(())
    }

    /// The switches of the desktop `desktop_id`.
    pub fn desktop_settings(&self, desktop_id: &str) -> anyhow::Result<Settings> {
        Ok(paired_with(&self.lock_links(), desktop_id)?
            .settings
            .clone())
    }

    /// Makes `change` to the switches of the desktop `desktop_id`, saves them,
    /// and tells that desktop what it has to hear.
    pub fn update_desktop_settings(
        &self,
        desktop_id: &str,
        change: impl FnOnce(&mut Settings),
    ) -> anyhow::Result<()> {
        let desktop = parse_desktop(desktop_id)?;
        let mut links = self.lock_links();
        let current = links
            .get_mut(&desktop)
            .context("not paired with that desktop")?;
        let had_controls = current.settings.phone_controls;
        current.change_settings(change)?;
        self.media_settings_changed(current);
        self.controls_settings_changed(current, had_controls);
        self.mirror_send_control(&links);
        self.publish(&links);
        Ok(())
    }

    /// Whether a clipboard change would go anywhere: a desktop is paired with
    /// sending on. Android checks this before reading the clipboard on its
    /// own, so a phone with nowhere to send it never reads it.
    pub fn clipboard_wanted(&self) -> bool {
        self.lock_links()
            .values()
            .any(|c| c.settings.clipboard_send)
    }

    /// The phone's clipboard holds `clip`: send it to each desktop that takes
    /// copies. `explicit` when the user asked (share sheet, tile), which sends
    /// even a repeat, and even with sending copies by themselves turned off; a
    /// desktop takes it even with taking copies turned off. The answer is the
    /// best that happened to any of them.
    pub fn send_clipboard(&'static self, clip: Clip, explicit: bool) -> ClipboardSend {
        self.lock_links()
            .values_mut()
            .map(|current| self.send_clipboard_to(current, clip.clone(), explicit))
            .min_by_key(|sent| *sent as u8)
            .unwrap_or(ClipboardSend::NotPaired)
    }

    fn send_clipboard_to(
        &'static self,
        current: &mut CurrentLink,
        clip: Clip,
        explicit: bool,
    ) -> ClipboardSend {
        if !explicit && !current.settings.clipboard_send {
            return ClipboardSend::Off;
        }
        if current.connected {
            let cap = match &clip {
                Clip::Text(_) => capabilities::CLIPBOARD_TEXT,
                Clip::Image(_) => capabilities::CLIPBOARD_IMAGE,
            };
            if current.link.refuses(cap) {
                return ClipboardSend::Skipped;
            }
        }
        match current.clipboard.copied(clip, current.connected, explicit) {
            Some(clip) => {
                self.send_clip(current, clip, explicit);
                ClipboardSend::Sent
            }
            None if !current.connected && current.clipboard.has_unsent() => ClipboardSend::Queued,
            None => ClipboardSend::Skipped,
        }
    }

    /// Text the user shared: if it's a web link, asks the desktop
    /// `desktop_id` to open it.
    pub fn send_link(&self, desktop_id: &str, text: &str) -> LinkSend {
        let Some(url) = links::link_in(text) else {
            return LinkSend::NotALink;
        };
        let url = self.at_playing_position(url);
        let paired = self.lock_links();
        let Ok(current) = paired_with(&paired, desktop_id) else {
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

    /// A desktop sent a link: hand it to Android to show (it can't open
    /// the browser from the background, and asking first is right anyway).
    fn link_received(&self, current: &CurrentLink, open: &v1::OpenUrl) {
        if current.settings.links == links::LinkPolicy::Off {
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
        queue.push_back(IncomingLink {
            desktop: current.desktop_ref(),
            url: url.into(),
        });
        drop(queue);
        LINK_WAKE.send_modify(|n| *n += 1);
    }

    /// Sends a copy to a desktop: text as a message, an image on a bulk
    /// stream.
    fn send_clip(&'static self, current: &CurrentLink, clip: Clip, manual: bool) {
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
                    match sent {
                        Ok(()) => self.log(format!("{what} sent")),
                        Err(e) => self.log(format!("{what} not sent: {e}")),
                    }
                });
            }
        }
    }

    /// A desktop sent its clipboard; `manual` if its user sent it on
    /// purpose, which is taken even with taking copies turned off.
    fn clipboard_received(&self, links: &mut Links, from: DeviceId, clip: Clip, manual: bool) {
        let Some(current) = links.get_mut(&from) else {
            return;
        };
        if !current.settings.clipboard_receive && !manual {
            return;
        }
        let Some(clip) = current.clipboard.received(clip, manual) else {
            return;
        };
        // The phone's clipboard will hold it: that's no copy of the user's to
        // pass on to the other desktops.
        for (_, other) in links.iter_mut().filter(|(id, _)| **id != from) {
            other.clipboard.noted(&clip);
        }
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

    /// The user changed the clipboard switches of the desktop `desktop_id`:
    /// keep them, and tell it so its own match.
    pub fn set_clipboard_switches(
        &self,
        desktop_id: &str,
        send: bool,
        receive: bool,
    ) -> anyhow::Result<()> {
        let desktop = parse_desktop(desktop_id)?;
        let mut links = self.lock_links();
        let current = links
            .get_mut(&desktop)
            .context("not paired with that desktop")?;
        if current.settings.clipboard_send == send && current.settings.clipboard_receive == receive
        {
            return Ok(());
        }
        current.change_settings(|s| {
            s.clipboard_send = send;
            s.clipboard_receive = receive;
            s.clipboard_changed_ms = unix_ms();
        })?;
        current
            .link
            .send(clipboard::settings_body(&current.settings));
        Ok(())
    }

    /// A desktop's clipboard switches came: take them, mirrored, if they
    /// changed after this phone's for it.
    fn clipboard_settings_received(
        &self,
        current: &mut CurrentLink,
        theirs: &v1::ClipboardSettings,
    ) {
        let mut changed = false;
        let saved = current.change_settings(|s| changed = clipboard::apply_settings(s, theirs));
        match saved {
            Ok(()) if changed => {
                self.log("clipboard switches changed on the desktop");
                CLIPBOARD_SETTINGS.send_modify(|n| *n += 1);
            }
            Ok(()) => {}
            Err(e) => self.log(format!("clipboard switches not taken: {e}")),
        }
    }

    /// A notification was posted or updated on the phone: send it to each
    /// desktop that shows notifications, if the app is allowed, hiding what
    /// looks like a one-time code if the user asked for that.
    pub fn post_notification(&self, mut n: v1::NotificationPosted) {
        let settings = self.settings();
        self.notification_apps
            .lock()
            .expect("lock")
            .saw(&n.app_package, &n.app_name);
        if !settings.app_notifications(&n.app_package) {
            return;
        }
        if settings.notification_hide_codes && notifications::shows_code(&n) {
            notifications::hide_contents(&mut n);
        }
        for current in self.lock_links().values_mut() {
            if !current.settings.notifications {
                continue;
            }
            if let Some(body) = current.notifications.posted(n.clone(), current.connected) {
                current.link.send(body);
            }
        }
    }

    /// A notification left the phone: take it off the desktops too.
    pub fn remove_notification(&self, key: &str) {
        for current in self.lock_links().values_mut() {
            if let Some(body) = current.notifications.removed(key, current.connected) {
                current.link.send(body);
            }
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

    /// A desktop dismissed, pressed a button on, or replied to one of the
    /// phone's notifications: queue it for the Android side, if that desktop
    /// is shown notifications and the app's are still allowed.
    fn notification_command(&self, current: &mut CurrentLink, body: &Body) {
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
        let allowed = current.settings.notifications
            && key.len() <= notifications::MAX_KEY
            && notifications::package_of_key(key).is_some_and(|p| settings.app_notifications(p));
        if !allowed {
            return;
        }
        if let NotificationCommand::Dismiss { key } = &command {
            // Gone on that desktop already: nothing to send back to it when
            // Android removes it. The others still hear.
            current.notifications.forget(key);
        }
        self.log(format!("{what} from the desktop"));
        queue_notification_command(command);
    }

    /// Whether Android may carry out a desktop's `command` on `n`, a
    /// notification on the phone now, given as the listener would post it:
    /// only if the phone would send it now (to some desktop, app allowed, not
    /// hidden for a code), and only through a button or reply it would send.
    pub fn notification_command_allowed(
        &self,
        n: v1::NotificationPosted,
        command: notifications::Command,
    ) -> bool {
        let settings = self.settings();
        self.lock_links().values().any(|c| c.settings.notifications)
            && settings.app_notifications(&n.app_package)
            && notifications::command_allowed(n, settings.notification_hide_codes, command)
    }

    /// Android's Do Not Disturb, as the notification listener reads it (on
    /// connecting to it, and on every change): tell the desktops if it changed.
    pub fn dnd_changed(&self, on: bool) {
        let mut links = self.lock_links();
        *self.dnd_read.lock().expect("lock") = Some(on);
        for current in links.values_mut() {
            // Read even with mirroring off, to know what changed while it was.
            let body = current.dnd.read(on, unix_ms(), current.connected);
            if let Some(body) = body.filter(|_| current.settings.dnd_mirror) {
                current.link.send(body);
                self.log(format!(
                    "Do Not Disturb {}, told {}",
                    if on { "on" } else { "off" },
                    current.name()
                ));
            }
        }
    }

    /// The phone's battery, on every change it reports: tell the desktops if
    /// it's different.
    pub fn battery_changed(&self, percent: u32, charging: bool) {
        let links = self.lock_links();
        let body = self
            .battery
            .lock()
            .expect("lock")
            .read(battery::Battery { percent, charging });
        if let Some(body) = body {
            for current in links.values().filter(|c| c.connected) {
                current.link.send(body.clone());
            }
        }
    }

    /// Android didn't set Do Not Disturb as a desktop asked.
    pub fn dnd_not_applied(&self, on: bool) {
        for current in self.lock_links().values_mut() {
            current.dnd.not_applied(on);
        }
    }

    fn dnd_received(&self, current: &mut CurrentLink, msg: &v1::DoNotDisturb) {
        if !current.settings.dnd_mirror {
            return;
        }
        if let Some(on) = current.dnd.received(msg) {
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
        !self.lock_links().is_empty()
    }

    /// iOS closed the UDP socket while suspended: bind a fresh one on the
    /// same QUIC endpoint, before the next dial. Android never calls this.
    #[cfg_attr(target_os = "android", allow(dead_code))]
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
        for current in self.lock_links().values() {
            if !current.connected {
                self.log(format!("{why}: retrying {} now", current.name()));
            }
            current.link.nudge();
        }
    }

    pub fn set_screen_on(&self, on: bool) {
        let links = self.lock_links();
        let was = self.screen_on.swap(on, Ordering::Relaxed);
        if was != on {
            self.log(if on { "screen on" } else { "screen off" });
        }
        for current in links.values() {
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
        let phone = self.phone.clone();
        let result = self
            .runtime
            .spawn(async move { anyhow::Ok(phone.pair_with_code_at(&addrs, &code).await?) })
            .await?;
        self.paired(result).await
    }

    pub async fn pair_with_link(&'static self, link: &str) -> anyhow::Result<DesktopInfo> {
        let invite = PairingInvite::parse(link).context("not a Tawam pairing code")?;
        // The link names the desktop, so a full phone needn't bother it.
        self.check_room(&self.lock_links(), &invite.desktop_id)?;
        let desktop = invite.desktop_id;
        let phone = self.phone.clone();
        let result = self
            .runtime
            .spawn(async move { anyhow::Ok(phone.pair_with_invite(&invite).await?) })
            .await?;
        // A desktop that still knows this phone takes it as reconnecting, and
        // ends the pairing. Only one that forgot it can be paired again.
        let known = self.lock_links().get(&desktop).map(|c| c.name().to_owned());
        if let (Err(_), Some(name)) = (&result, known) {
            bail!("this phone is already paired with {name}");
        }
        self.paired(result).await
    }

    fn check_room(&self, links: &Links, desktop: &DeviceId) -> anyhow::Result<()> {
        if links.len() >= MAX_DESKTOPS && !links.contains_key(desktop) {
            bail!("already paired with {MAX_DESKTOPS} desktops; unpair one first");
        }
        Ok(())
    }

    /// The link carries on with the pairing connection. Pairing with a paired
    /// desktop again replaces its link.
    async fn paired(
        &'static self,
        result: anyhow::Result<(TrustedPeer, Session)>,
    ) -> anyhow::Result<DesktopInfo> {
        let (peer, session) = match result {
            Ok(paired) => paired,
            Err(e) => {
                self.log(format!("pairing failed: {e:#}"));
                return Err(e);
            }
        };
        let old = self.remove_link(&mut self.lock_links(), &peer.id);
        if let Some(old) = old {
            // Ended first, so it can't forget the new pairing.
            old.link.shutdown().await;
        }
        let mut links = self.lock_links();
        if let Err(e) = self.check_room(&links, &peer.id) {
            // Tell the desktop, which has stored the pairing already.
            let _entered = self.runtime.enter();
            PhoneLink::spawn_paired(
                self.phone.clone(),
                LinkConfig::default(),
                false,
                self.outbox.clone(),
                session,
            )
            .unpair();
            return Err(e);
        }
        self.log(format!("paired with {} ({})", peer.name, peer.id.short()));
        let desktop = self.spawn_link(&mut links, &peer, Some(session));
        self.publish(&links);
        Ok(desktop)
    }

    /// Unpairs from the desktop `desktop_id`: its link tells it if it can,
    /// forgets it, and ends; the watcher then clears its state.
    pub fn unpair(&self, desktop_id: &str) -> anyhow::Result<()> {
        paired_with(&self.lock_links(), desktop_id)?.link.unpair();
        Ok(())
    }

    /// Fills in `facts` (the network, from Android) with what the phone can
    /// see of the desktop `desktop_id`: retries now, looks for it for a few
    /// seconds, and waits for that attempt to end.
    pub async fn diagnose(
        &'static self,
        desktop_id: &str,
        mut facts: Facts,
    ) -> anyhow::Result<Facts> {
        let desktop = parse_desktop(desktop_id)?;
        let (short_id, paired, start, mut statuses) = {
            let links = self.lock_links();
            let current = links
                .get(&desktop)
                .context("not paired with that desktop")?;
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
                desktop.short(),
                links.keys().map(DeviceId::short).collect::<Vec<_>>(),
                start,
                current.link.watch_status(),
            )
        };
        self.log("checking the connection");
        facts.last_addr = self
            .phone
            .trusted_peers()
            .iter()
            .find(|p| p.id == desktop)
            .and_then(|p| p.last_addr)
            .map(canonical_addr);

        let browse = async move {
            let mut announced = None;
            let mut others = std::collections::BTreeSet::new();
            let Ok(mut browser) = Browser::start() else {
                return (announced, others.len());
            };
            let deadline = tokio::time::Instant::now() + DIAGNOSE_BROWSE;
            while let Ok(Some(found)) = tokio::time::timeout_at(deadline, browser.next()).await {
                if found.short_id == short_id {
                    let addrs: Vec<SocketAddr> = found
                        .addrs
                        .iter()
                        .copied()
                        .filter(usable)
                        .map(canonical_addr)
                        .collect();
                    announced = Some(addrs);
                    break;
                }
                // Another paired desktop is no sign that this one's app is off.
                if !paired.contains(&found.short_id) {
                    others.insert(found.short_id);
                }
            }
            (announced, others.len())
        };
        let attempt = async move {
            let _ = tokio::time::timeout(DIAGNOSE_ATTEMPT, async {
                loop {
                    let connected =
                        matches!(*statuses.borrow_and_update(), LinkStatus::Connected { .. });
                    let failed = self
                        .lock_links()
                        .get(&desktop)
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
        let links = self.lock_links();
        let current = links
            .get(&desktop)
            .context("not paired with that desktop")?;
        facts.connected = matches!(current.link.status(), LinkStatus::Connected { .. });
        facts.failure = current.link.last_failure().map(|f| f.kind);
        Ok(facts)
    }

    /// Addresses the last attempt to reach `desktop_id` tried, best first.
    pub fn tried_addresses(&self, desktop_id: &str) -> anyhow::Result<Vec<SocketAddr>> {
        Ok(paired_with(&self.lock_links(), desktop_id)?
            .link
            .last_failure()
            .map(|f| f.tried)
            .unwrap_or_default())
    }

    /// Also tries `address` (typed by the user) to reach the desktop
    /// `desktop_id`; once it works, it's remembered as the last-known address.
    pub fn set_desktop_address(&self, desktop_id: &str, address: &str) -> anyhow::Result<()> {
        let addr = parse_manual_address(address).context("not an IP address")?;
        let links = self.lock_links();
        paired_with(&links, desktop_id)?
            .link
            .set_manual_addresses(vec![addr]);
        self.log(format!("trying {addr} as typed"));
        Ok(())
    }

    /// Starts the link to `peer`, with `session` as its first connection
    /// when there is one (just paired).
    fn spawn_link(
        &'static self,
        links: &mut Links,
        peer: &TrustedPeer,
        session: Option<Session>,
    ) -> DesktopInfo {
        let desktop = desktop_info(peer);
        let from = Source {
            desktop: peer.id,
            generation: self.generation.fetch_add(1, Ordering::Relaxed) + 1,
        };
        let _entered = self.runtime.enter();
        let mut link = match session {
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
        };
        if !self.screen_on.load(Ordering::Relaxed) {
            link.set_screen_on(false);
        }
        let settings_file = SettingsFile::new(settings_path(&self.dir, &peer.id));
        let settings = settings_file.load();
        if !settings_file.path().exists() {
            if let Err(e) = settings_file.save(&settings) {
                self.log(format!("couldn't save settings: {e}"));
            }
        }
        let desktop_ref = DesktopRef {
            id: desktop.id.clone(),
            name: desktop.name.clone(),
        };
        let receiving = Arc::new(AtomicBool::new(settings.files_receive));
        let files = self.transfer_engine(&link, &peer.id, desktop_ref, receiving.clone());
        let mut dnd = dnd::Mirror::new();
        if let Some(on) = *self.dnd_read.lock().expect("lock") {
            // Recorded as the starting point, so the next change is told.
            dnd.read(on, 0, false);
        }
        let incoming = link.take_incoming();
        let bulk = link.take_bulk();
        let mut statuses = link.watch_status();
        let state = PairedDesktop {
            info: desktop.clone(),
            link: LinkState::Searching,
            attempt: 0,
            address: None,
            rtt_ms: None,
            last_connected_ms: None,
            power: false,
            can_wake: can_wake(&settings),
        };
        let outgoing = self.players_for(&settings);
        links.insert(
            peer.id,
            CurrentLink {
                generation: from.generation,
                link,
                files,
                receiving,
                connected: false,
                lost_at: None,
                state,
                settings,
                settings_file,
                clipboard: ClipboardSync::default(),
                notifications: Forwarder::default(),
                dnd,
                outgoing,
                incoming: Incoming::default(),
                played: 0,
                heard: 0,
            },
        );
        // These end with the link.
        if let Some(mut incoming) = incoming {
            self.runtime.spawn(async move {
                while let Some(envelope) = incoming.recv().await {
                    self.received(from, envelope);
                }
            });
        }
        if let Some(mut bulk) = bulk {
            self.runtime.spawn(async move {
                while let Some(stream) = bulk.recv().await {
                    tokio::spawn(async move {
                        if let Some(bulk) = clipboard::read_bulk(stream).await {
                            self.bulk_received(from, bulk);
                        }
                    });
                }
            });
        }
        self.runtime.spawn(async move {
            loop {
                let status = statuses.borrow_and_update().clone();
                let ended = matches!(status, LinkStatus::Unpaired | LinkStatus::Stopped);
                self.link_status(from, &status);
                if ended || statuses.changed().await.is_err() {
                    return;
                }
            }
        });
        desktop
    }

    /// A message the link `from` delivered.
    fn received(&'static self, from: Source, envelope: Envelope) {
        let mut links = self.lock_links();
        let desktop = from.desktop;
        let Some(current) = links
            .get_mut(&desktop)
            .filter(|c| c.generation == from.generation)
        else {
            return; // Replaced or gone.
        };
        match envelope.body {
            Some(Body::ClipboardSet(set)) => {
                let (clip, manual) = clipboard::from_set(set);
                self.clipboard_received(&mut links, desktop, clip, manual);
            }
            Some(Body::ClipboardSettings(msg)) => self.clipboard_settings_received(current, &msg),
            Some(Body::OpenUrl(open)) => self.link_received(current, &open),
            Some(Body::DoNotDisturb(msg)) => self.dnd_received(current, &msg),
            Some(Body::SetPhoneControl(msg)) => self.control_received(current, &msg),
            Some(Body::DesktopPowerInfo(msg)) => {
                self.power_info_received(current, &msg);
                self.publish(&links);
            }
            Some(Body::Allowed(_)) => self.allowed(current),
            Some(Body::MediaPlayers(players)) => {
                self.players_received(&mut links, desktop, players)
            }
            Some(Body::MediaCommand(command)) => self.media_command(current, command),
            Some(
                body @ (Body::MediaStart(_)
                | Body::MediaStop(_)
                | Body::MediaControl(_)
                | Body::MediaInput(_)
                | Body::MediaHelperReady(_)),
            ) => self.mirror_message(&links, from, &body),
            Some(body) if is_file_message(&body) => current.files.message(body),
            Some(body) => self.notification_command(current, &body),
            None => {}
        }
    }

    /// A bulk stream the link `from` delivered.
    fn bulk_received(&self, from: Source, bulk: Bulk) {
        let mut links = self.lock_links();
        let Some(current) = links
            .get_mut(&from.desktop)
            .filter(|c| c.generation == from.generation)
        else {
            return;
        };
        match bulk {
            Bulk::Image(image, manual) => {
                if !current.link.refuses(capabilities::CLIPBOARD_IMAGE) {
                    self.clipboard_received(&mut links, from.desktop, Clip::Image(image), manual);
                }
            }
            Bulk::File(header, stream) => {
                if !current.link.refuses(capabilities::FILES) {
                    current.files.header(header, stream);
                }
            }
            // Desktops don't send media.
            Bulk::Media(..) => {}
        }
    }

    fn link_status(&'static self, from: Source, status: &LinkStatus) {
        let mut links = self.lock_links();
        let desktop = from.desktop;
        let Some(current) = links
            .get_mut(&desktop)
            .filter(|c| c.generation == from.generation)
        else {
            return; // Replaced by a newer link.
        };
        let name = current.name().to_owned();
        match status {
            // Refused is still paired: the link keeps trying, and only the
            // user forgets the desktop.
            LinkStatus::Searching { .. } | LinkStatus::Refused => {
                let refused = *status == LinkStatus::Refused;
                let attempt = match status {
                    LinkStatus::Searching { attempt } => *attempt,
                    _ => 0,
                };
                current.state.link = if refused {
                    LinkState::Refused
                } else {
                    LinkState::Searching
                };
                current.state.attempt = attempt;
                current.state.address = None;
                current.state.rtt_ms = None;
                current.state.power = false;
                if refused {
                    self.log(format!("{name} didn't accept this phone"));
                }
                if current.connected {
                    current.connected = false;
                    current.notifications.on_disconnect();
                    current.files.disconnected();
                    current.lost_at = Some(Instant::now());
                    current.state.last_connected_ms = Some(unix_ms());
                    self.log(format!("lost connection to {name}"));
                    self.mirror_link_lost(desktop);
                    self.screen_link_lost(&links, desktop);
                    self.media_disconnected(&mut links, desktop);
                } else if attempt > 0 && attempt % LOG_EVERY_ATTEMPTS == 0 {
                    self.log(format!("still looking for {name} (attempt {attempt})"));
                }
            }
            LinkStatus::Connected { addr, rtt } => {
                current.heard += 1;
                current.state.link = LinkState::Connected;
                current.state.attempt = 0;
                // The dual-stack socket reports IPv4 peers as ::ffff:a.b.c.d.
                let addr = canonical_addr(*addr);
                current.state.address = Some(format_addr(addr));
                current.state.rtt_ms = rtt.map(|d| d.as_millis().min(u32::MAX as u128) as u32);
                current.state.last_connected_ms = Some(unix_ms());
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
                // The switches are kept for pairing again; the addresses
                // to wake it go.
                if let Err(e) = current.change_settings(|s| s.wake_macs.clear()) {
                    self.log(format!("couldn't save settings: {e}"));
                }
                self.remove_link(&mut links, &desktop);
                // Nothing still waiting goes anywhere.
                let _ = std::fs::remove_file(sending_file(&self.dir, &desktop));
            }
            LinkStatus::Stopped => {
                self.remove_link(&mut links, &desktop);
            }
        }
        self.publish(&links);
    }

    /// Takes the link to `desktop` out, ending what was going on with it.
    fn remove_link(&self, links: &mut Links, desktop: &DeviceId) -> Option<CurrentLink> {
        if !links.contains_key(desktop) {
            return None;
        }
        self.mirror_link_lost(*desktop);
        self.screen_unpaired(links, *desktop);
        self.media_disconnected(links, *desktop);
        let prefix = format!("{}.", desktop.to_hex());
        let mut ended = Vec::new();
        self.transfers.lock().expect("lock").retain(|id, transfer| {
            let theirs = id.starts_with(&prefix);
            if theirs {
                ended.push(transfer.clone());
            }
            !theirs
        });
        // They end with the link, which says nothing of them.
        for transfer in ended {
            push_file_event(FileEvent::Transfer(TransferUpdate {
                state: "cancelled",
                detail: "Unpaired".into(),
                ..transfer
            }));
        }
        links.remove(desktop)
    }

    /// Publishes the state, if it changed.
    fn publish(&self, links: &Links) {
        let mut paired: Vec<&CurrentLink> = links.values().collect();
        paired.sort_by_key(|c| c.generation);
        let state = PhoneState {
            started: true,
            device_id: self.phone.id().short(),
            desktops: paired.iter().map(|c| c.state.clone()).collect(),
        };
        STATE.send_if_modified(|published| {
            let changed = *published != state;
            *published = state;
            changed
        });
    }

    /// What a desktop hears on each new connection: what's unsent, and the
    /// state it's told only on changes.
    fn send_on_connecting(&'static self, current: &mut CurrentLink) {
        if let Some((clip, manual)) = current.clipboard.on_connect() {
            if manual || current.settings.clipboard_send {
                self.send_clip(current, clip, manual);
            }
        }
        current
            .link
            .send(clipboard::settings_body(&current.settings));
        for body in current.notifications.on_connect() {
            current.link.send(body);
        }
        if current.settings.dnd_mirror {
            if let Some(body) = current.dnd.connected() {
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
    fn allowed(&'static self, current: &mut CurrentLink) {
        if current.connected {
            self.log(format!("{} allowed this phone", current.name()));
            // Icons went with notifications it dropped: send them again.
            current.notifications.on_disconnect();
            self.send_on_connecting(current);
        }
    }

    fn lock_links(&self) -> MutexGuard<'_, Links> {
        self.links.lock().expect("link lock poisoned")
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
mod several_desktops;
#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tawam_core::identity::{DeviceIdentity, FileKeyStore, IdentityError, KeyStore, Zeroizing};
    use tawam_core::link::desktop::DesktopHub;
    use tawam_core::transport::desktop::Desktop;

    use super::*;

    /// The command queues and the state are the process's: one core at a time.
    pub(super) static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    pub(super) async fn wait_for(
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

    pub(super) type DesktopEvents =
        tokio::sync::mpsc::UnboundedReceiver<tawam_core::link::desktop::DesktopEvent>;

    /// The desktop asking for the camera, session `id` (16 times that byte).
    pub(super) fn camera_start(id: u8, facing: v1::CameraFacing) -> Body {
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
    pub(super) async fn next_message<T>(
        events: &mut DesktopEvents,
        pick: impl Fn(Body) -> Option<T>,
    ) -> T {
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
    pub(super) async fn next_media_stream(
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
        let id = state().desktops[0].info.id.clone();
        let mut wake = subscribe_mirror();
        take_camera_commands();
        hub.send(&phone, camera_start(1, Front));
        assert_eq!(
            next_camera_commands(&mut wake).await,
            [CameraCommand::Ask {
                desktop_id: id.clone(),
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
                desktop_id: id.clone(),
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
        core.update_desktop_settings(&id, |s| s.camera = false)
            .unwrap();
        hub.send(&phone, camera_start(4, Back));
        let refused = next_message(events, stop).await;
        assert_eq!(refused.session_id, vec![4; 16]);
        assert_eq!(refused.reason(), v1::MediaStopReason::Off);
        assert!(take_camera_commands().is_empty());
        core.update_desktop_settings(&id, |s| s.camera = true)
            .unwrap();
    }

    /// Stands in for the Android Keystore: seals by flipping bits.
    pub(super) struct TestSealer;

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
        let _serial = SERIAL.lock().await;
        take_links();
        take_file_events();
        take_notification_commands();
        STATE.send_modify(|s| *s = PhoneState::not_started());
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
        assert!(state().desktops.is_empty());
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
        wait_for(&mut states, |s| {
            s.desktops
                .first()
                .is_some_and(|d| d.link == LinkState::Connected)
        })
        .await;
        let id = info.id.clone();
        assert_eq!(
            state().desktops[0].address,
            Some(format!("127.0.0.1:{port}"))
        );
        assert_eq!(state().desktops[0].info, info);
        assert!(core
            .pair_with_code(&["127.0.0.1".into()], "123456")
            .await
            .is_err());
        assert!(state().desktops[0].last_connected_ms.is_some());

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
        let s = core.desktop_settings(&id).unwrap();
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
        core.set_clipboard_switches(&id, true, true).unwrap();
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
        core.set_clipboard_switches(&id, false, true).unwrap();
        let off = core.desktop_settings(&id).unwrap();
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
            SettingsFile::new(settings_path(&dir.path().join("tawam"), &core_desktop(&id))).load(),
            off
        );

        // Files: a share goes out as an offer; an offer from the desktop is
        // answered by the phone's engine, per the receive switch.
        let shared = dir.path().join("shared.jpg");
        std::fs::write(&shared, b"jpeg").unwrap();
        assert_eq!(
            core.send_files(
                &id,
                vec![LocalFile::from_path(&shared, "shared.jpg").unwrap()]
            )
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
        core.update_desktop_settings(&id, |s| s.files_receive = false)
            .unwrap();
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
        assert_eq!(core.send_link(&id, "just words"), LinkSend::NotALink);
        assert_eq!(
            core.send_link(&id, "Look: https://example.com/a"),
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
        let urls = || take_links().into_iter().map(|l| l.url);
        let mut got: Vec<String> = urls().collect();
        while got.len() < 2 {
            tokio::time::timeout(Duration::from_secs(10), links_wake.changed())
                .await
                .expect("the second link in time")
                .unwrap();
            got.extend(urls());
        }
        assert_eq!(got, ["https://example.com/b", "tel:+15550100199"]);

        camera_sessions(core, &hub, &mut events, phone_id).await;

        // Diagnostics: connected needs no looking around.
        let facts = core
            .diagnose(&id, tawam_core::diagnose::Facts::default())
            .await
            .unwrap();
        assert!(facts.connected);
        assert!(core.set_desktop_address(&id, "not an address").is_err());
        core.set_desktop_address(&id, &format!("127.0.0.1:{port}"))
            .unwrap();
        assert!(core.export_log().contains("trying 127.0.0.1:"));

        // A camera asked for when the pairing ends is stopped.
        let mut wake = subscribe_mirror();
        hub.send(&phone_id, camera_start(9, v1::CameraFacing::Unspecified));
        next_camera_commands(&mut wake).await;
        core.set_screen_on(false);
        core.nudge("test");
        core.unpair(&id).unwrap();
        wait_for(&mut states, |s| s.started && s.desktops.is_empty()).await;
        assert_eq!(next_camera_commands(&mut wake).await, [CameraCommand::Stop]);
        assert!(core
            .diagnose(&id, tawam_core::diagnose::Facts::default())
            .await
            .is_err());
        assert!(!core.is_paired());
        assert!(core.unpair(&id).is_err());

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
        take_camera_commands();
    }

    fn core_desktop(id: &str) -> DeviceId {
        parse_desktop(id).unwrap()
    }
}
