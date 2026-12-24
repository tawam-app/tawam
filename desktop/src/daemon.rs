//! What `tawamd` knows and does, independent of D-Bus: runs the desktop hub,
//! tracks which phones are connected, owns the pairing window, and keeps the
//! event log.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use tawam_core::battery::{self, Battery};
use tawam_core::capabilities;
use tawam_core::clipboard::{self, Bulk, Clip, ClipboardSync};
use tawam_core::dnd;
use tawam_core::eventlog::EventLog;
use tawam_core::files::TransferId;
use tawam_core::identity::DeviceId;
use tawam_core::link::LinkConfig;
use tawam_core::link::desktop::{DesktopEvent, DesktopHub};
use tawam_core::links::{self, LinkAction};
use tawam_core::notifications::{MAX_REPLY, truncate};
use tawam_core::outbox::Outbox;
use tawam_core::pairing::PAIRING_TTL;
use tawam_core::phone_controls::{self, Command};
use tawam_core::power;
use tawam_core::protocol::{Body, v1};
use tawam_core::settings::{Settings, SettingsFile};
use tawam_core::transfer::{
    DesktopWire, Direction, ReceiveConfig, StopReason, TransferEvent, Transfers, is_file_message,
};
use tawam_core::transport::DEFAULT_PORT;
use tawam_core::transport::desktop::Desktop;
use tawam_core::trust::TrustedPeer;
use tokio::sync::{mpsc, watch};

use crate::clipboard::{Clipboard, ClipboardError};
use crate::dbus::{Device, Pairing, ReplyRequest, State, Transfer};
use crate::dnd::DesktopDnd;
use crate::filemenu::{FileMenus, Target};
use crate::files;
use crate::notifications::{self, Notifier};

mod media;
mod mirror;
pub use mirror::{PipeEnd, facing_name, parse_facing};

pub struct Daemon {
    hub: Arc<DesktopHub>,
    name: String,
    port: u16,
    connected: Mutex<HashSet<DeviceId>>,
    /// When each phone last dropped, to log how long it was away.
    dropped_at: Mutex<HashMap<DeviceId, std::time::Instant>>,
    /// Unix time each phone was last connected (since tawamd started).
    last_seen: Mutex<HashMap<DeviceId, u64>>,
    /// Connected phones' batteries, and each phone's alerts so far.
    batteries: Mutex<HashMap<DeviceId, Battery>>,
    battery_alerts: Mutex<HashMap<DeviceId, battery::Alerts>>,
    /// Connected phones' controls.
    phone_controls: Mutex<HashMap<DeviceId, v1::PhoneControls>>,
    /// Connects, disconnects, pairing: on stderr (the journal) and for `GetLog`.
    events: EventLog,
    pairing: Mutex<Option<OpenPairing>>,
    pairing_generation: AtomicU64,
    /// Bumped on every change; the D-Bus side turns that into `Changed`.
    changes: watch::Sender<u64>,
    /// Phones that just paired and wait for the user to confirm them.
    paired: watch::Sender<Option<Device>>,
    settings: Mutex<Settings>,
    /// Where settings are saved; in memory only until [`Daemon::load_settings`].
    settings_file: OnceLock<SettingsFile>,
    /// The desktop clipboard, once [`Daemon::watch_clipboard`] succeeded.
    clipboard: OnceLock<Clipboard>,
    clipboard_sync: Mutex<ClipboardSync>,
    /// The desktop's notification server, once [`Daemon::show_notifications`] succeeded.
    notifier: OnceLock<Notifier>,
    /// The desktop's Do Not Disturb, once [`Daemon::mirror_dnd`] found it.
    dnd: OnceLock<DesktopDnd>,
    dnd_mirror: Mutex<dnd::Mirror>,
    /// File drop, once [`Daemon::serve_files`] was called.
    files: OnceLock<FilesSetup>,
    /// Each phone's transfer engine, made when it's first needed.
    engines: Mutex<HashMap<DeviceId, Transfers>>,
    /// Newest first: the active ones and the last few finished.
    transfer_list: Mutex<Vec<Transfer>>,
    /// Files each incoming transfer saved, for "Show in folder".
    saved: Mutex<HashMap<String, Vec<PathBuf>>>,
    /// Bumped when the transfer list changes; D-Bus sends `TransfersChanged`.
    transfer_changes: watch::Sender<u64>,
    /// "Received" notification tag → transfer ID.
    file_notes: Mutex<HashMap<u64, String>>,
    /// Outgoing transfer ID → the tag of its "Sending to" notification, which
    /// becomes "Sent to" (or says why not) when it ends.
    send_notes: Mutex<HashMap<String, u64>>,
    /// "Link from" notification tag → the link.
    link_notes: Mutex<HashMap<u64, String>>,
    /// Replies the window asks for, oldest first (desktops without inline reply).
    replies: Mutex<Vec<PendingReply>>,
    /// The command that opens the Tawam window (`--app`).
    app_command: OnceLock<Vec<String>>,
    /// Screen mirroring, while it runs and after it ended.
    mirror: Mutex<Option<mirror::Session>>,
    /// The phone as a webcam, the same way.
    camera: Mutex<Option<mirror::Session>>,
    /// Calls and players, both ways.
    media: Mutex<media::MediaState>,
    /// MPRIS, once [`Daemon::serve_media`] ran.
    media_setup: OnceLock<media::MediaSetup>,
    next_tag: AtomicU64,
}

/// Reply pressed on a phone's notification where the desktop has no inline
/// reply: the window asks for the text.
struct PendingReply {
    peer: DeviceId,
    key: String,
    action_id: String,
    request: ReplyRequest,
}

/// Replies waiting at most; past this the oldest is dropped.
const MAX_REPLIES: usize = 20;

struct FilesSetup {
    /// Unfinished incoming transfers, one file per phone.
    state: PathBuf,
    /// Where received files go.
    receive_dir: PathBuf,
    /// For the file chooser and the file manager.
    bus: Option<zbus::Connection>,
}

/// Finished transfers kept in the list.
const KEEP_FINISHED: usize = 20;

/// An active transfer's detail while its phone is away: it carries on when
/// the phone is back, and the list shouldn't look stuck meanwhile.
const WAITING: &str = "Waiting for the phone to come back";

struct OpenPairing {
    generation: u64,
    code: String,
    link: String,
    expires_at: u64,
}

#[derive(Debug)]
pub enum DaemonError {
    BadDeviceId,
    Failed(String),
}

impl std::fmt::Display for DaemonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadDeviceId => f.write_str("not a device ID"),
            Self::Failed(e) => f.write_str(e),
        }
    }
}

impl Daemon {
    /// Starts serving phones on `desktop`, with must-deliver messages queued in `outbox`.
    /// Events go to stderr (the journal).
    pub fn start(
        desktop: Arc<Desktop>,
        name: String,
        config: LinkConfig,
        outbox: Outbox,
    ) -> Arc<Self> {
        let log = EventLog::in_memory().echo_to_stderr();
        Self::start_with_log(desktop, name, config, outbox, log)
    }

    /// [`Self::start`], with events recorded in `log` (a file on Windows,
    /// which has no journal).
    pub fn start_with_log(
        desktop: Arc<Desktop>,
        name: String,
        config: LinkConfig,
        outbox: Outbox,
        log: EventLog,
    ) -> Arc<Self> {
        let port = desktop
            .local_addr()
            .map(|a| a.port())
            .unwrap_or(DEFAULT_PORT);
        let (hub, events) = DesktopHub::spawn(desktop, config, outbox);
        let daemon = Arc::new(Self {
            hub,
            name,
            port,
            connected: Mutex::new(HashSet::new()),
            dropped_at: Mutex::new(HashMap::new()),
            last_seen: Mutex::new(HashMap::new()),
            batteries: Mutex::new(HashMap::new()),
            battery_alerts: Mutex::new(HashMap::new()),
            phone_controls: Mutex::new(HashMap::new()),
            events: log,
            pairing: Mutex::new(None),
            pairing_generation: AtomicU64::new(0),
            changes: watch::channel(0).0,
            paired: watch::channel(None).0,
            settings: Mutex::new(Settings::default()),
            settings_file: OnceLock::new(),
            clipboard: OnceLock::new(),
            clipboard_sync: Mutex::new(ClipboardSync::default()),
            notifier: OnceLock::new(),
            dnd: OnceLock::new(),
            dnd_mirror: Mutex::new(dnd::Mirror::new()),
            files: OnceLock::new(),
            engines: Mutex::new(HashMap::new()),
            transfer_list: Mutex::new(Vec::new()),
            saved: Mutex::new(HashMap::new()),
            transfer_changes: watch::channel(0).0,
            file_notes: Mutex::new(HashMap::new()),
            send_notes: Mutex::new(HashMap::new()),
            link_notes: Mutex::new(HashMap::new()),
            replies: Mutex::new(Vec::new()),
            app_command: OnceLock::new(),
            mirror: Mutex::new(None),
            camera: Mutex::new(None),
            media: Mutex::new(media::MediaState::default()),
            media_setup: OnceLock::new(),
            next_tag: AtomicU64::new(1),
        });
        tokio::spawn(daemon.clone().handle_events(events));
        daemon
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// Each newly paired phone, once.
    pub fn subscribe_paired(&self) -> watch::Receiver<Option<Device>> {
        self.paired.subscribe()
    }

    /// What the phone `id` can do, while connected (docs/protocol.md,
    /// "Hello"); empty while it's away.
    pub fn capabilities(&self, id: &str) -> Result<Vec<String>, DaemonError> {
        Ok(self.hub.peer_capabilities(&parse_id(id)?))
    }

    pub fn state(&self) -> State {
        let desktop = self.hub.desktop();
        let id = desktop.id();
        let connected = self.connected.lock().expect("lock").clone();
        let last_seen = self.last_seen.lock().expect("lock").clone();
        let batteries = self.batteries.lock().expect("lock").clone();
        let controls = self.phone_controls.lock().expect("lock").clone();
        let now = unix_now();
        let devices = desktop
            .trusted_peers()
            .into_iter()
            .map(|peer| {
                let connected = connected.contains(&peer.id);
                let seen = if connected {
                    now
                } else {
                    last_seen.get(&peer.id).copied().unwrap_or(0)
                };
                let battery = batteries.get(&peer.id).copied();
                Device {
                    battery: battery.map_or(-1, |b| b.percent as i32),
                    charging: battery.is_some_and(|b| b.charging),
                    controls: controls
                        .get(&peer.id)
                        .map(shown_controls)
                        .unwrap_or_default(),
                    ..device(peer, connected, seen)
                }
            })
            .collect();
        let pairing = match self.pairing.lock().expect("lock").as_ref() {
            Some(open) => Pairing {
                open: true,
                code: open.code.clone(),
                link: open.link.clone(),
                expires_at: open.expires_at,
            },
            None => Pairing::default(),
        };
        State {
            id: id.to_hex(),
            short_id: id.short(),
            name: self.name.clone(),
            port: self.port,
            addresses: lan_addresses().iter().map(|a| a.to_string()).collect(),
            devices,
            pairing,
            replies: self
                .replies
                .lock()
                .expect("lock")
                .iter()
                .map(|r| r.request.clone())
                .collect(),
            mirror: self.mirror_info(),
            camera: self.camera_info(),
        }
    }

    /// Opens a 2-minute window for one phone to pair, by code or QR link.
    pub fn start_pairing(self: &Arc<Self>) -> Result<Pairing, DaemonError> {
        let desktop = self.hub.desktop();
        let code = desktop.open_code_pairing().as_str().to_string();
        let link = desktop
            .open_pairing(lan_addresses())
            .map_err(|e| DaemonError::Failed(e.to_string()))?
            .to_uri();
        let generation = self.pairing_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let expires_at = unix_now() + PAIRING_TTL.as_secs();
        *self.pairing.lock().expect("lock") = Some(OpenPairing {
            generation,
            code: code.clone(),
            link: link.clone(),
            expires_at,
        });
        self.changed();

        // Close it in the UI when the core's window closes.
        let daemon = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(PAIRING_TTL).await;
            daemon.close_pairing(Some(generation));
        });
        Ok(Pairing {
            open: true,
            code,
            link,
            expires_at,
        })
    }

    pub fn cancel_pairing(&self) {
        // Revoke the code and QR secret in the core too, not just in the UI.
        self.hub.desktop().close_pairing();
        self.close_pairing(None);
    }

    pub fn confirm(self: &Arc<Self>, id: &str) -> Result<(), DaemonError> {
        let id = parse_id(id)?;
        match self.hub.desktop().confirm(&id) {
            Ok(true) => {
                // Allowed while connected: data flows from now, so each side
                // sends what it sends on connecting, which the other dropped.
                if self.connected.lock().expect("lock").contains(&id) {
                    self.hub.send(&id, Body::Allowed(v1::Allowed {}));
                    if let Some(engine) = self.engine(id) {
                        engine.connected();
                    }
                    if self.settings().dnd_mirror
                        && let Some(body) = self.dnd_mirror.lock().expect("lock").connected()
                    {
                        self.hub.send(&id, body);
                    }
                    self.media_connected(id);
                    self.send_power_info(Some(id));
                }
                self.changed();
                Ok(())
            }
            Ok(false) => Err(DaemonError::Failed("no such device".into())),
            Err(e) => Err(DaemonError::Failed(e.to_string())),
        }
    }

    /// Gives a phone the name the user chose.
    pub fn rename(&self, id: &str, name: &str) -> Result<(), DaemonError> {
        let id = parse_id(id)?;
        if name.trim().is_empty() {
            return Err(DaemonError::Failed("a name can't be empty".into()));
        }
        match self.hub.desktop().rename(&id, name) {
            Ok(true) => {
                self.changed();
                Ok(())
            }
            Ok(false) => Err(DaemonError::Failed("no such device".into())),
            Err(e) => Err(DaemonError::Failed(e.to_string())),
        }
    }

    /// Unpairs (or rejects a phone waiting for confirmation).
    pub fn unpair(&self, id: &str) -> Result<(), DaemonError> {
        let id = parse_id(id)?;
        self.hub.unpair(&id);
        Ok(())
    }

    /// Reads settings from `file`, and saves every change there from now on.
    pub fn load_settings(&self, file: SettingsFile) {
        *self.settings.lock().expect("lock") = file.load();
        let _ = self.settings_file.set(file);
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().expect("lock").clone()
    }

    pub fn set_settings(&self, settings: Settings) -> Result<(), DaemonError> {
        if let Some(file) = self.settings_file.get() {
            file.save(&settings)
                .map_err(|e| DaemonError::Failed(format!("saving settings: {e}")))?;
        }
        if !settings.dnd_mirror
            && let Some(desktop_dnd) = self.dnd.get()
        {
            // Phones no longer keep this desktop quiet.
            let release = desktop_dnd.release();
            tokio::spawn(release);
        }
        #[cfg(target_os = "macos")]
        if let Some(clipboard) = self.clipboard.get() {
            clipboard.report(settings.clipboard_send);
        }
        if !settings.notifications
            && let Some(notifier) = self.notifier.get()
        {
            for peer in self.hub.desktop().trusted_peers() {
                notifier.close_all(peer.id);
            }
        }
        let share_changed = {
            let mut current = self.settings.lock().expect("lock");
            let changed = current.media_share != settings.media_share;
            *current = settings;
            changed
        };
        if share_changed {
            self.media_settings_changed();
        }
        self.changed();
        Ok(())
    }

    /// Keeps file managers' "Send with Tawam" entries in step with the
    /// paired, allowed phones and their names; none while the `file_menus`
    /// setting is off.
    pub fn sync_file_menus(self: &Arc<Self>, menus: FileMenus) {
        let daemon = Arc::downgrade(self);
        let mut changes = self.subscribe();
        tokio::spawn(async move {
            let mut written: Option<Vec<Target>> = None;
            loop {
                let Some(daemon) = daemon.upgrade() else {
                    return;
                };
                let on = daemon.settings().file_menus;
                let phones: Vec<Target> = daemon
                    .hub
                    .desktop()
                    .trusted_peers()
                    .into_iter()
                    .filter(|p| on && p.confirmed)
                    .map(|p| Target {
                        id: p.id.to_hex(),
                        name: p.name,
                    })
                    .collect();
                if written.as_ref() != Some(&phones) {
                    match menus.write(&phones) {
                        Ok(()) => written = Some(phones),
                        Err(e) => daemon.log(format!("file manager menus: {e}")),
                    }
                }
                drop(daemon);
                if changes.changed().await.is_err() {
                    return;
                }
            }
        });
    }

    /// Starts syncing the desktop clipboard with phones: through Wayland
    /// data-control, else X11 (X11 sessions, GNOME through Xwayland). Fails
    /// where neither works.
    pub fn watch_clipboard(self: &Arc<Self>) -> Result<(), ClipboardError> {
        let daemon: Weak<Self> = Arc::downgrade(self);
        // Copies arrive on the clipboard's own thread; sending an image needs the runtime.
        let runtime = tokio::runtime::Handle::current();
        let clipboard = Clipboard::watch(move |clip| {
            if let Some(daemon) = daemon.upgrade() {
                let _entered = runtime.enter();
                daemon.copied_here(clip);
            }
        })?;
        #[cfg(target_os = "macos")]
        clipboard.report(self.settings().clipboard_send);
        self.log(format!("clipboard sync through {}", clipboard.kind()));
        let _ = self.clipboard.set(clipboard);
        self.changed();
        Ok(())
    }

    pub fn clipboard_available(&self) -> bool {
        self.clipboard.get().is_some()
    }

    /// Starts showing phones' notifications through the notification server
    /// on `bus`; app icons are kept in `icons`.
    pub async fn show_notifications(
        self: &Arc<Self>,
        bus: &zbus::Connection,
        icons: std::path::PathBuf,
    ) -> zbus::Result<()> {
        let daemon: Weak<Self> = Arc::downgrade(self);
        let notifier = Notifier::start(bus, icons, move |event| {
            if let Some(daemon) = daemon.upgrade() {
                daemon.notification_event(event);
            }
        })
        .await?;
        let _ = self.notifier.set(notifier);
        self.changed();
        Ok(())
    }

    /// Starts showing phones' notifications through UserNotifications; app
    /// icons would be kept in `icons`. Needs the embedded agent bundle.
    #[cfg(target_os = "macos")]
    pub fn show_macos(self: &Arc<Self>, icons: std::path::PathBuf) -> Result<(), String> {
        let daemon: Weak<Self> = Arc::downgrade(self);
        let logger: Weak<Self> = Arc::downgrade(self);
        let notifier = Notifier::start_macos(
            icons,
            move |event| {
                if let Some(daemon) = daemon.upgrade() {
                    daemon.notification_event(event);
                }
            },
            move |line| {
                if let Some(daemon) = logger.upgrade() {
                    daemon.log(line);
                }
            },
        )?;
        let _ = self.notifier.set(notifier);
        self.changed();
        Ok(())
    }

    /// Starts showing phones' notifications as Windows toasts; app icons are
    /// kept in `icons`.
    #[cfg(windows)]
    pub fn show_toasts(self: &Arc<Self>, icons: std::path::PathBuf) -> Result<(), String> {
        let daemon: Weak<Self> = Arc::downgrade(self);
        let notifier = Notifier::start_toasts(icons, move |event| {
            if let Some(daemon) = daemon.upgrade() {
                daemon.notification_event(event);
            }
        })?;
        let _ = self.notifier.set(notifier);
        // Without it toasts still reach the Action Center, just quietly.
        if let Err(e) = crate::win::toasts::start_menu_shortcut() {
            self.log(format!("no Start menu shortcut, toasts won't pop up: {e}"));
        }
        self.changed();
        Ok(())
    }

    /// Starts mirroring Do Not Disturb between this desktop and phones, if
    /// Tawam can reach this desktop's (KDE Plasma, GNOME, Windows' Focus
    /// assist). Windows has no `bus`.
    pub async fn mirror_dnd(
        self: &Arc<Self>,
        bus: Option<&zbus::Connection>,
    ) -> Result<(), String> {
        let desktop_dnd = DesktopDnd::detect(bus).await.ok_or(crate::dnd::MISSING)?;
        if let Some(on) = desktop_dnd.get().await {
            self.dnd_mirror
                .lock()
                .expect("lock")
                .read(on, unix_ms(), false);
        }
        let daemon: Weak<Self> = Arc::downgrade(self);
        desktop_dnd.watch(move |on| {
            if let Some(daemon) = daemon.upgrade() {
                daemon.dnd_here(on);
            }
        });
        self.log(format!("mirroring Do Not Disturb ({})", desktop_dnd.kind()));
        let _ = self.dnd.set(desktop_dnd);
        self.changed();
        Ok(())
    }

    pub fn dnd_available(&self) -> bool {
        self.dnd.get().is_some()
    }

    /// This desktop's DND went on or off: tell the phones, unless a phone
    /// asked for it.
    fn dnd_here(&self, on: bool) {
        let desktop = self.hub.desktop();
        let phones: Vec<DeviceId> = self
            .connected
            .lock()
            .expect("lock")
            .iter()
            .copied()
            .filter(|p| desktop.is_confirmed(p))
            .collect();
        let body = self
            .dnd_mirror
            .lock()
            .expect("lock")
            .read(on, unix_ms(), !phones.is_empty());
        let Some(body) = body.filter(|_| self.settings().dnd_mirror) else {
            return;
        };
        for phone in phones {
            self.hub.send(&phone, body.clone());
        }
        self.log(format!(
            "Do Not Disturb {} here, told the phones",
            if on { "on" } else { "off" }
        ));
    }

    /// A phone's DND went on or off: match it here.
    fn dnd_from(self: &Arc<Self>, peer: DeviceId, msg: &v1::DoNotDisturb) {
        if !self.settings().dnd_mirror || !self.hub.desktop().is_confirmed(&peer) {
            return;
        }
        let Some(on) = self.dnd_mirror.lock().expect("lock").received(msg) else {
            return;
        };
        let phone = self.phone_name(&peer);
        let daemon = self.clone();
        tokio::spawn(async move {
            let Some(desktop_dnd) = daemon.dnd.get() else {
                daemon.dnd_mirror.lock().expect("lock").not_applied(on);
                return;
            };
            let reason = format!("{phone} is on Do Not Disturb");
            if let Err(e) = desktop_dnd.set(on, &reason).await {
                daemon.log(format!("couldn't set Do Not Disturb: {e}"));
            }
            // Plasma can't turn off what its user turned on; then the
            // desktop's DND is not ours to wait for.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            if desktop_dnd.get().await != Some(on) {
                daemon.dnd_mirror.lock().expect("lock").not_applied(on);
            }
            daemon.log(format!(
                "Do Not Disturb {} as {} asked",
                if on { "on" } else { "off" },
                peer.short()
            ));
        });
    }

    /// Whether phones' notifications can be shown here, and replied to inline.
    pub fn notifications_available(&self) -> (bool, bool) {
        match self.notifier.get() {
            Some(n) => (true, n.inline_reply()),
            None => (false, false),
        }
    }

    /// A phone posted, updated or removed a notification.
    fn notification_from(&self, peer: DeviceId, body: &Body) {
        let Some(notifier) = self.notifier.get() else {
            return;
        };
        let desktop = self.hub.desktop();
        if !desktop.is_confirmed(&peer) {
            return;
        }
        match body {
            Body::NotificationPosted(n) if self.settings().notifications => {
                let phone = desktop
                    .trusted_peers()
                    .into_iter()
                    .find(|p| p.id == peer)
                    .map(|p| p.name)
                    .unwrap_or_default();
                notifier.show(peer, phone, n.clone());
            }
            Body::NotificationRemoved(r) => notifier.close(peer, r.key.clone()),
            _ => {}
        }
    }

    /// The user did something with a phone's notification here: tell the phone.
    fn notification_event(self: &Arc<Self>, event: notifications::Event) {
        let (peer, body, what) = match event {
            notifications::Event::Local { tag, action } => {
                let link = self.link_notes.lock().expect("lock").remove(&tag);
                return match link {
                    Some(url) => self.link_note_action(&url, &action),
                    None => self.file_note_action(tag, &action),
                };
            }
            notifications::Event::ReplyWanted {
                peer,
                key,
                action_id,
                app,
                title,
                text,
                token,
            } => {
                let id = self.next_tag.fetch_add(1, Ordering::Relaxed);
                let request = ReplyRequest {
                    id: id.to_string(),
                    phone: self.phone_name(&peer),
                    app,
                    title,
                    text,
                };
                let mut replies = self.replies.lock().expect("lock");
                replies.retain(|r| !(r.peer == peer && r.key == key));
                if replies.len() >= MAX_REPLIES {
                    replies.remove(0);
                }
                replies.push(PendingReply {
                    peer,
                    key,
                    action_id,
                    request,
                });
                drop(replies);
                self.changed();
                self.run_app(&["--reply", &id.to_string()], token.as_deref());
                return;
            }
            notifications::Event::Dismissed { peer, key } => (
                peer,
                Body::NotificationRemoved(v1::NotificationRemoved { key }),
                "dismissal",
            ),
            notifications::Event::Action {
                peer,
                key,
                action_id,
            } => (
                peer,
                Body::NotificationAction(v1::NotificationAction { key, action_id }),
                "notification action",
            ),
            notifications::Event::Replied {
                peer,
                key,
                action_id,
                mut text,
            } => {
                truncate(&mut text, MAX_REPLY);
                (
                    peer,
                    Body::NotificationReply(v1::NotificationReply {
                        key,
                        action_id,
                        text,
                    }),
                    "reply",
                )
            }
        };
        let cap = match &body {
            Body::NotificationReply(_) => capabilities::NOTIFY_REPLY,
            _ => capabilities::NOTIFY,
        };
        if self.hub.refuses(&peer, cap) {
            self.log(format!(
                "{what} for {} not sent: the phone doesn't support it",
                peer.short()
            ));
            return;
        }
        match self.hub.send_reliable(&peer, body) {
            Ok(_) => self.log(format!("{what} sent to {}", peer.short())),
            Err(e) => self.log(format!("{what} for {} not sent: {e}", peer.short())),
        }
    }

    /// Sends the reply the window asked for (`id` from [`State::replies`]).
    pub fn send_reply(self: &Arc<Self>, id: &str, text: String) -> Result<(), DaemonError> {
        let reply = self.take_reply(id)?;
        if text.trim().is_empty() {
            return Ok(());
        }
        self.notification_event(notifications::Event::Replied {
            peer: reply.peer,
            key: reply.key,
            action_id: reply.action_id,
            text,
        });
        Ok(())
    }

    /// The user closed the reply window without sending.
    pub fn cancel_reply(&self, id: &str) -> Result<(), DaemonError> {
        self.take_reply(id).map(drop)
    }

    fn take_reply(&self, id: &str) -> Result<PendingReply, DaemonError> {
        let mut replies = self.replies.lock().expect("lock");
        let i = replies
            .iter()
            .position(|r| r.request.id == id)
            .ok_or_else(|| DaemonError::Failed("no such reply".into()))?;
        let reply = replies.remove(i);
        drop(replies);
        self.changed();
        Ok(reply)
    }

    /// Sets the command that opens the Tawam window (`--app`).
    pub fn set_app_command(&self, command: Vec<String>) {
        let _ = self.app_command.set(command);
    }

    /// Opens the Tawam window, or brings it up if it's open.
    pub fn open_window(&self) {
        self.run_app(&[], None);
    }

    /// Runs the app command with `extra` arguments. `token`, from the
    /// notification the user clicked, lets its window take focus; without one
    /// GNOME may only say it's ready.
    fn run_app(&self, extra: &[&str], token: Option<&str>) {
        #[cfg(target_os = "macos")]
        let full = self
            .app_command
            .get()
            .map(|c| crate::macos_with_extras(c.clone(), extra));
        #[cfg(not(target_os = "macos"))]
        let full = self.app_command.get().map(|c| {
            let mut c = c.clone();
            c.extend(extra.iter().map(|s| (*s).to_string()));
            c
        });
        let Some((program, args)) = full.as_deref().and_then(|c| c.split_first()) else {
            return;
        };
        let mut command = std::process::Command::new(program);
        command.args(args);
        if let Some(token) = token {
            // Wayland, and X11's startup notification.
            command
                .env("XDG_ACTIVATION_TOKEN", token)
                .env("DESKTOP_STARTUP_ID", token);
        }
        match command.spawn() {
            // Reap it when it exits.
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(e) => self.log(format!("can't open the Tawam window ({program}): {e}")),
        }
    }

    /// Something was copied on this desktop: send it to every connected phone.
    fn copied_here(self: &Arc<Self>, clip: Clip) {
        if !self.settings().clipboard_send {
            return;
        }
        let desktop = self.hub.desktop();
        let phones: Vec<DeviceId> = self
            .connected
            .lock()
            .expect("lock")
            .iter()
            .filter(|id| desktop.is_confirmed(id))
            .copied()
            .collect();
        let clip =
            self.clipboard_sync
                .lock()
                .expect("lock")
                .copied(clip, !phones.is_empty(), false);
        if let Some(clip) = clip {
            for phone in phones {
                self.send_clip(phone, clip.clone(), false);
            }
        }
    }

    /// Sends what's on this desktop's clipboard to phone `id` now (its card's
    /// "Send clipboard"), even with sending copies turned off; the phone takes
    /// it even with taking copies turned off.
    pub fn send_clipboard(self: &Arc<Self>, id: &str) -> Result<(), DaemonError> {
        let peer = parse_id(id)?;
        if !self.hub.desktop().is_confirmed(&peer) {
            return Err(DaemonError::Failed("no such phone".into()));
        }
        let clipboard = self.clipboard.get().ok_or_else(|| {
            DaemonError::Failed("this desktop doesn’t let Tawam read the clipboard".into())
        })?;
        let clip = clipboard.current().filter(Clip::is_valid).ok_or_else(|| {
            DaemonError::Failed("there’s nothing to send on the clipboard".into())
        })?;
        if !self.connected.lock().expect("lock").contains(&peer) {
            return Err(DaemonError::Failed("the phone isn’t connected".into()));
        }
        let cap = match &clip {
            Clip::Text(_) => capabilities::CLIPBOARD_TEXT,
            Clip::Image(_) => capabilities::CLIPBOARD_IMAGE,
        };
        if self.hub.refuses(&peer, cap) {
            return Err(DaemonError::Failed(
                "the phone doesn't take clipboard copies".into(),
            ));
        }
        // Noted, so the same copy isn't sent again by itself.
        self.clipboard_sync
            .lock()
            .expect("lock")
            .copied(clip.clone(), true, true);
        self.send_clip(peer, clip, true);
        Ok(())
    }

    /// [`Self::send_clipboard`] from the tray: a notification says how it
    /// went, since nothing else would.
    pub fn send_clipboard_noted(self: &Arc<Self>, id: &str) {
        let result = self.send_clipboard(id);
        let (Some(notifier), Ok(peer)) = (self.notifier.get(), parse_id(id)) else {
            return;
        };
        let phone = self.phone_name(&peer);
        let tag = self.next_tag.fetch_add(1, Ordering::Relaxed);
        let (icon, summary, body) = match result {
            Ok(()) => (
                "edit-paste",
                format!("Clipboard sent to {phone}"),
                String::new(),
            ),
            Err(e) => (
                "dialog-error",
                format!("Couldn't send the clipboard to {phone}"),
                e.to_string(),
            ),
        };
        notifier.show_local(tag, icon, summary, body, Vec::new());
    }

    /// Sends a copy to `peer`: text as a message, an image on a bulk stream.
    /// `manual` if the user sent it on purpose.
    fn send_clip(self: &Arc<Self>, peer: DeviceId, clip: Clip, manual: bool) {
        let what = format!("clipboard {} ({} bytes)", clip.kind(), clip.len());
        match clip {
            Clip::Text(text) => {
                if self.hub.send(&peer, clipboard::text_body(text, manual)) {
                    self.log(format!("{what} sent to {}", peer.short()));
                }
            }
            Clip::Image(image) => {
                let daemon = self.clone();
                tokio::spawn(async move {
                    let sent = match daemon.hub.open_bulk(&peer).await {
                        Ok(stream) => clipboard::send_image(stream, &image, manual)
                            .await
                            .map_err(|e| e.to_string()),
                        Err(e) => Err(e.to_string()),
                    };
                    match sent {
                        Ok(()) => daemon.log(format!("{what} sent to {}", peer.short())),
                        Err(e) => daemon.log(format!("{what} for {} not sent: {e}", peer.short())),
                    }
                });
            }
        }
    }

    /// A phone sent its clipboard; `manual` if its user sent it on purpose,
    /// which is taken even with taking copies turned off.
    fn clipboard_from(&self, peer: DeviceId, clip: Clip, manual: bool) {
        if !(self.settings().clipboard_receive || manual) || !self.hub.desktop().is_confirmed(&peer)
        {
            return;
        }
        let Some(clipboard) = self.clipboard.get() else {
            return;
        };
        if let Some(clip) = self
            .clipboard_sync
            .lock()
            .expect("lock")
            .received(clip, manual)
        {
            self.log(format!(
                "clipboard {} from {} ({} bytes)",
                clip.kind(),
                peer.short(),
                clip.len()
            ));
            clipboard.set(clip);
        }
    }

    /// A phone's clipboard switches changed (or it just connected): take
    /// them if they're newer than this desktop's, and pass them on to the
    /// other phones.
    fn clipboard_settings_from(&self, peer: DeviceId, theirs: &v1::ClipboardSettings) {
        if !self.hub.desktop().is_confirmed(&peer) {
            return;
        }
        let mut settings = self.settings();
        if !clipboard::apply_settings(&mut settings, theirs) {
            return;
        }
        match self.set_settings(settings) {
            Ok(()) => {
                self.log(format!("clipboard switches changed on {}", peer.short()));
                self.send_clipboard_settings(Some(peer));
                self.changed();
            }
            Err(e) => self.log(format!("clipboard switches not taken: {e}")),
        }
    }

    /// Tells every connected phone (but `except`) this desktop's clipboard
    /// switches, after they changed.
    pub fn send_clipboard_settings(&self, except: Option<DeviceId>) {
        let body = clipboard::settings_body(&self.settings());
        let desktop = self.hub.desktop();
        let phones: Vec<DeviceId> = self
            .connected
            .lock()
            .expect("lock")
            .iter()
            .filter(|id| Some(**id) != except && desktop.is_confirmed(id))
            .copied()
            .collect();
        for phone in phones {
            self.hub.send(&phone, body.clone());
        }
    }

    /// Where received files go (the user's choice, else the default), once
    /// [`Self::serve_files`] has run.
    pub fn receive_dir(&self) -> Option<PathBuf> {
        let default = self.files.get()?.receive_dir.clone();
        Some(self.settings().files_dir.unwrap_or(default))
    }

    /// Received files go to `dir` from now on (`None`: the default folder).
    /// Transfers already coming finish where they started.
    pub fn set_files_dir(&self, dir: Option<PathBuf>) -> Result<(), DaemonError> {
        if let Some(dir) = &dir {
            if !dir.is_absolute() {
                return Err(DaemonError::Failed("not an absolute path".into()));
            }
            std::fs::create_dir_all(dir)
                .map_err(|e| DaemonError::Failed(format!("can't use {}: {e}", dir.display())))?;
        }
        let mut settings = self.settings();
        settings.files_dir = dir;
        self.set_settings(settings)?;
        if let Some(dir) = self.receive_dir() {
            for engine in self.engines.lock().expect("lock").values() {
                engine.set_receive_dir(dir.clone());
            }
            self.log("download folder changed");
        }
        Ok(())
    }

    /// Lets the user pick the folder for received files with the desktop's
    /// file chooser. Returns at once; `Changed` follows a choice.
    pub fn pick_files_dir(self: &Arc<Self>) -> Result<(), DaemonError> {
        let bus = self.chooser_bus()?;
        let current = self.receive_dir();
        let daemon = self.clone();
        tokio::spawn(async move {
            match files::pick_folder(bus.as_ref(), "Save received files in", current.as_deref())
                .await
            {
                Ok(Some(dir)) => {
                    if let Err(e) = daemon.set_files_dir(Some(dir)) {
                        daemon.log(format!("download folder not changed: {e}"));
                    }
                }
                Ok(None) => {}
                Err(e) => daemon.log(format!("file chooser unavailable: {e}")),
            }
        });
        Ok(())
    }

    /// Starts taking and sending files: received ones go to `receive_dir`,
    /// unfinished transfers both ways are kept in `state`. `bus` is for the
    /// file chooser and the file manager.
    pub fn serve_files(
        self: &Arc<Self>,
        state: PathBuf,
        receive_dir: PathBuf,
        bus: Option<zbus::Connection>,
    ) {
        let _ = self.files.set(FilesSetup {
            state,
            receive_dir,
            bus,
        });
        self.recover_recordings();
        // Every phone's engine now, so sends kept from before a restart show
        // (waiting, until their phone is back).
        let desktop = self.hub.desktop();
        for peer in desktop.trusted_peers() {
            if !peer.confirmed {
                continue;
            }
            if let Some(engine) = self.engine(peer.id)
                && self.connected.lock().expect("lock").contains(&peer.id)
            {
                engine.connected();
            }
        }
    }

    /// The bus for the file chooser: the portal's on Linux, none needed on
    /// Windows or macOS.
    fn chooser_bus(&self) -> Result<Option<zbus::Connection>, DaemonError> {
        let bus = self.files.get().and_then(|f| f.bus.clone());
        if cfg!(target_os = "linux") && bus.is_none() {
            return Err(DaemonError::Failed(
                "no session bus for the file chooser".into(),
            ));
        }
        Ok(bus)
    }

    pub fn subscribe_transfers(&self) -> watch::Receiver<u64> {
        self.transfer_changes.subscribe()
    }

    pub fn transfers(&self) -> Vec<Transfer> {
        self.transfer_list.lock().expect("lock").clone()
    }

    /// Sends files and folders to a phone (queued until it's connected).
    pub async fn send_files(
        self: &Arc<Self>,
        id: &str,
        paths: Vec<PathBuf>,
    ) -> Result<Vec<String>, DaemonError> {
        let peer = parse_id(id)?;
        if !self.hub.desktop().is_confirmed(&peer) {
            return Err(DaemonError::Failed("not a confirmed phone".into()));
        }
        if self.hub.refuses(&peer, capabilities::FILES) {
            return Err(DaemonError::Failed("the phone doesn't take files".into()));
        }
        let engine = self
            .engine(peer)
            .ok_or_else(|| DaemonError::Failed("file drop isn't running".into()))?;
        let files = tokio::task::spawn_blocking(move || files::gather(&paths))
            .await
            .map_err(|e| DaemonError::Failed(e.to_string()))?
            .map_err(|e| DaemonError::Failed(e.to_string()))?;
        let count = files.len();
        let ids = engine.send(files);
        self.log(format!("sending {count} file(s) to {}", peer.short()));
        Ok(ids.iter().map(hex_id).collect())
    }

    /// [`Self::send_files`], saying so in a notification: "Sending to", or that
    /// the phone isn't connected and they go when it is; later "Sent to". For
    /// sends started outside the window (file manager, tray), which would
    /// otherwise be silent.
    pub async fn send_files_noted(
        self: &Arc<Self>,
        id: &str,
        paths: Vec<PathBuf>,
    ) -> Result<Vec<String>, DaemonError> {
        let what = describe(&paths);
        let result = self.send_files(id, paths).await;
        let Some(notifier) = self.notifier.get() else {
            return result;
        };
        let peer = parse_id(id)?;
        let phone = self.phone_name(&peer);
        let tag = self.next_tag.fetch_add(1, Ordering::Relaxed);
        let (icon, summary, body) = match &result {
            Err(e) => (
                "dialog-error",
                format!("Couldn't send to {phone}"),
                e.to_string(),
            ),
            Ok(_) if self.connected.lock().expect("lock").contains(&peer) => {
                ("document-send", format!("Sending to {phone}"), what)
            }
            Ok(_) => (
                "network-offline",
                format!("{phone} isn't connected"),
                format!("{what} will go when {phone} connects."),
            ),
        };
        if let Ok(ids) = &result {
            let mut notes = self.send_notes.lock().expect("lock");
            if notes.len() >= 100 {
                notes.clear();
            }
            for id in ids {
                notes.insert(id.clone(), tag);
            }
        }
        notifier.show_local(tag, icon, summary, body, Vec::new());
        result
    }

    /// "<phone> disconnected" on the "Sending to" notifications of `peer`'s
    /// unfinished transfers.
    fn notify_waiting(&self, peer: DeviceId) {
        let Some(notifier) = self.notifier.get() else {
            return;
        };
        let device = peer.to_hex();
        let notes = self.send_notes.lock().expect("lock").clone();
        let mut shown = HashSet::new();
        let waiting: Vec<(u64, Transfer)> = self
            .transfer_list
            .lock()
            .expect("lock")
            .iter()
            .filter(|t| t.device == device && t.state == "active")
            .filter_map(|t| notes.get(&t.id).map(|tag| (*tag, t.clone())))
            .collect();
        let phone = self.phone_name(&peer);
        for (tag, t) in waiting {
            if !shown.insert(tag) {
                continue;
            }
            let what = match t.files {
                1 => t.name.clone(),
                n => format!("{} and {} more", t.name, n - 1),
            };
            notifier.show_local(
                tag,
                "network-offline",
                format!("{phone} disconnected"),
                format!("{what} will go when {phone} connects."),
                Vec::new(),
            );
        }
    }

    /// Turns a "Sending to" notification into how it ended.
    fn notify_sent(&self, peer: DeviceId, transfer: &Transfer) {
        let Some(tag) = self.send_notes.lock().expect("lock").remove(&transfer.id) else {
            return;
        };
        let Some(notifier) = self.notifier.get() else {
            return;
        };
        let phone = self.phone_name(&peer);
        let what = match transfer.files {
            1 => transfer.name.clone(),
            n => format!("{} and {} more", transfer.name, n - 1),
        };
        let (icon, summary, body) = if transfer.state == "done" {
            let mut body = what;
            if !transfer.detail.is_empty() {
                body = format!("{body}\n{}", transfer.detail);
            }
            ("document-send", format!("Sent to {phone}"), body)
        } else {
            (
                "dialog-warning",
                format!("Not sent to {phone}"),
                format!("{what}\n{}", transfer.detail),
            )
        };
        notifier.show_local(tag, icon, summary, body, Vec::new());
    }

    /// Lets the user pick files with the desktop's file chooser, then sends them.
    pub fn pick_and_send(self: &Arc<Self>, id: &str) -> Result<(), DaemonError> {
        let peer = parse_id(id)?;
        let bus = self.chooser_bus()?;
        let phone = self.phone_name(&peer);
        let daemon = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            match files::pick_files(bus.as_ref(), &format!("Send to {phone}")).await {
                Ok(paths) if paths.is_empty() => {}
                Ok(paths) => {
                    if let Err(e) = daemon.send_files_noted(&id, paths).await {
                        daemon.log(format!("send to {} failed: {e}", peer.short()));
                    }
                }
                Err(e) => daemon.log(format!("file chooser unavailable: {e}")),
            }
        });
        Ok(())
    }

    pub fn cancel_transfer(&self, id: &str) -> Result<(), DaemonError> {
        let (peer, transfer) = self.find_transfer(id)?;
        if let Some(engine) = self.engines.lock().expect("lock").get(&peer) {
            engine.cancel(transfer);
        }
        Ok(())
    }

    /// Shows what a transfer saved in the file manager.
    pub async fn show_transfer(&self, id: &str) -> Result<(), DaemonError> {
        let paths = self
            .saved
            .lock()
            .expect("lock")
            .get(id)
            .cloned()
            .unwrap_or_default();
        if paths.is_empty() {
            return Err(DaemonError::Failed(
                "nothing saved for that transfer".into(),
            ));
        }
        let bus = self.files.get().and_then(|f| f.bus.clone());
        files::show_in_folder(bus.as_ref(), &paths).await;
        Ok(())
    }

    fn find_transfer(&self, id: &str) -> Result<(DeviceId, TransferId), DaemonError> {
        let bad = || DaemonError::Failed("no such transfer".into());
        let transfer: TransferId = parse_transfer_id(id).ok_or_else(bad)?;
        let list = self.transfer_list.lock().expect("lock");
        let entry = list.iter().find(|t| t.id == id).ok_or_else(bad)?;
        Ok((parse_id(&entry.device)?, transfer))
    }

    fn phone_name(&self, peer: &DeviceId) -> String {
        self.hub
            .desktop()
            .trusted_peers()
            .into_iter()
            .find(|p| p.id == *peer)
            .map(|p| p.name)
            .unwrap_or_else(|| "phone".into())
    }

    /// The phone's transfer engine, made on first use; `None` until
    /// [`Self::serve_files`].
    fn engine(self: &Arc<Self>, peer: DeviceId) -> Option<Transfers> {
        let setup = self.files.get()?;
        let mut engines = self.engines.lock().expect("lock");
        if let Some(engine) = engines.get(&peer) {
            return Some(engine.clone());
        }
        let daemon = Arc::downgrade(self);
        let receive = ReceiveConfig {
            dir: self
                .settings()
                .files_dir
                .unwrap_or_else(|| setup.receive_dir.clone()),
            state: setup.state.join(format!("{}.json", peer.to_hex())),
            enabled: Arc::new(move || daemon.upgrade().is_some_and(|d| d.settings().files_receive)),
            free_space: Arc::new(files::free_space),
        };
        let wire = DesktopWire {
            hub: self.hub.clone(),
            peer,
        };
        let sending = sending_state(&setup.state, &peer);
        let (engine, mut events) = Transfers::spawn_keeping_sends(wire, receive, sending);
        let daemon = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(daemon) = daemon.upgrade() else {
                    return;
                };
                daemon.transfer_event(peer, event);
            }
        });
        engines.insert(peer, engine.clone());
        Some(engine)
    }

    fn transfer_event(self: &Arc<Self>, peer: DeviceId, event: TransferEvent) {
        let mut list = self.transfer_list.lock().expect("lock");
        match event {
            TransferEvent::Started {
                id,
                direction,
                files,
                total,
                first,
            } => {
                let incoming = direction == Direction::Incoming;
                self.log(format!(
                    "{} {} file(s), {total} bytes, {} {}",
                    if incoming { "receiving" } else { "sending" },
                    files,
                    if incoming { "from" } else { "to" },
                    peer.short()
                ));
                let away = !self.connected.lock().expect("lock").contains(&peer);
                list.retain(|t| t.id != hex_id(&id));
                list.insert(
                    0,
                    Transfer {
                        id: hex_id(&id),
                        device: peer.to_hex(),
                        incoming,
                        name: first,
                        files: files as u32,
                        done: 0,
                        total,
                        state: "active".into(),
                        detail: if away { WAITING.into() } else { String::new() },
                    },
                );
                let mut finished = 0;
                list.retain(|t| {
                    t.state == "active" || {
                        finished += 1;
                        finished <= KEEP_FINISHED
                    }
                });
            }
            TransferEvent::Progress { id, done, .. } => {
                if let Some(t) = list.iter_mut().find(|t| t.id == hex_id(&id)) {
                    t.done = done;
                }
            }
            TransferEvent::Saved { id, path, .. } => {
                let mut saved = self.saved.lock().expect("lock");
                let paths = saved.entry(hex_id(&id)).or_default();
                if paths.len() < 1000 {
                    paths.push(path);
                }
                return; // nothing to show yet
            }
            TransferEvent::Finished {
                id,
                failed,
                direction,
            } => {
                let Some(t) = list.iter_mut().find(|t| t.id == hex_id(&id)) else {
                    return;
                };
                t.state = "done".into();
                t.done = t.total;
                if failed > 0 {
                    t.detail = format!("{failed} file(s) arrived damaged and were skipped");
                }
                self.log(format!(
                    "{} {} file(s) {} {}",
                    if direction == Direction::Incoming {
                        "received"
                    } else {
                        "sent"
                    },
                    t.files as usize - failed,
                    if direction == Direction::Incoming {
                        "from"
                    } else {
                        "to"
                    },
                    peer.short()
                ));
                let t = t.clone();
                drop(list);
                if direction == Direction::Incoming {
                    self.notify_received(peer, &t);
                } else {
                    self.notify_sent(peer, &t);
                }
                self.transfer_changes.send_modify(|n| *n += 1);
                return;
            }
            TransferEvent::Stopped { id, reason, .. } => {
                let Some(t) = list.iter_mut().find(|t| t.id == hex_id(&id)) else {
                    return;
                };
                let (state, detail) = match reason {
                    StopReason::Refused(r) => ("refused", refusal_text(r)),
                    StopReason::CancelledHere => ("cancelled", "Cancelled"),
                    StopReason::CancelledThere => ("cancelled", "Cancelled on the phone"),
                    StopReason::GaveUp => ("failed", "Not finished within a day"),
                    StopReason::Unreadable => ("failed", "A file couldn't be read any more"),
                };
                t.state = state.into();
                t.detail = detail.into();
                self.log(format!("transfer with {} stopped: {detail}", peer.short()));
                let t = t.clone();
                drop(list);
                self.notify_sent(peer, &t);
                self.transfer_changes.send_modify(|n| *n += 1);
                return;
            }
        }
        drop(list);
        self.transfer_changes.send_modify(|n| *n += 1);
    }

    /// Says on `peer`'s active transfers that they wait for it, or that they
    /// no longer do. A "Sending to" notification for one now says the phone
    /// went away: it may have gone just before the send.
    fn mark_waiting(&self, peer: DeviceId, waiting: bool) {
        if waiting {
            self.notify_waiting(peer);
        }
        let device = peer.to_hex();
        let mut changed = false;
        for t in self.transfer_list.lock().expect("lock").iter_mut() {
            if t.device != device || t.state != "active" {
                continue;
            }
            if waiting && t.detail.is_empty() {
                t.detail = WAITING.into();
                changed = true;
            } else if !waiting && t.detail == WAITING {
                t.detail.clear();
                changed = true;
            }
        }
        if changed {
            self.transfer_changes.send_modify(|n| *n += 1);
        }
    }

    /// "Received photo.jpg from Pixel", with Open and Show in folder.
    fn notify_received(&self, peer: DeviceId, transfer: &Transfer) {
        let Some(notifier) = self.notifier.get() else {
            return;
        };
        let tag = self.next_tag.fetch_add(1, Ordering::Relaxed);
        {
            let mut notes = self.file_notes.lock().expect("lock");
            if notes.len() >= 100 {
                notes.clear();
            }
            notes.insert(tag, transfer.id.clone());
        }
        let what = match transfer.files {
            1 => transfer.name.clone(),
            n => format!("{} and {} more", transfer.name, n - 1),
        };
        let mut body = what;
        if !transfer.detail.is_empty() {
            body = format!("{body}\n{}", transfer.detail);
        }
        notifier.show_local(
            tag,
            "folder-download",
            format!("Received from {}", self.phone_name(&peer)),
            body,
            vec![
                ("default".into(), "Open".into()),
                ("open".into(), "Open".into()),
                ("show".into(), "Show in folder".into()),
            ],
        );
    }

    /// A button on a "Received" notification.
    fn file_note_action(self: &Arc<Self>, tag: u64, action: &str) {
        let Some(id) = self.file_notes.lock().expect("lock").get(&tag).cloned() else {
            return;
        };
        let paths = self
            .saved
            .lock()
            .expect("lock")
            .get(&id)
            .cloned()
            .unwrap_or_default();
        let Some(first) = paths.first() else {
            return;
        };
        match action {
            "default" | "open" if paths.len() == 1 && !files::might_run(first) => {
                files::open(first)
            }
            // Several files: their folder.
            "default" | "open" if paths.len() > 1 => files::open(first.parent().unwrap_or(first)),
            // A program or script is shown, not opened: one click shouldn't
            // run what a phone sent.
            "default" | "open" | "show" => {
                let daemon = self.clone();
                tokio::spawn(async move {
                    let _ = daemon.show_transfer(&id).await;
                });
            }
            _ => {}
        }
    }

    /// A phone sent a link: open it, ask first, or ignore it, as the user
    /// chose. Logged without the link itself.
    fn link_from(self: &Arc<Self>, peer: DeviceId, open: &v1::OpenUrl) {
        if !self.hub.desktop().is_confirmed(&peer) {
            return;
        }
        let Some(url) = links::for_desktop(&open.url) else {
            self.log(format!(
                "link from {} ignored (not http, https, mailto or geo)",
                peer.short()
            ));
            return;
        };
        let policy = self.settings().links;
        match links::action(policy, open.sent_at_ms, unix_ms()) {
            LinkAction::Ignore => self.log(format!("link from {} ignored (off)", peer.short())),
            LinkAction::Open => {
                self.log(format!("opening a link from {}", peer.short()));
                self.open_link(url.into());
            }
            LinkAction::Ask => {
                let Some(notifier) = self.notifier.get() else {
                    self.log(format!(
                        "link from {} not shown (no notification server)",
                        peer.short()
                    ));
                    return;
                };
                self.log(format!(
                    "asking before opening a link from {}",
                    peer.short()
                ));
                let tag = self.next_tag.fetch_add(1, Ordering::Relaxed);
                {
                    let mut notes = self.link_notes.lock().expect("lock");
                    if notes.len() >= 100 {
                        notes.clear();
                    }
                    notes.insert(tag, url.to_string());
                }
                // The host first, as the browser will show it, so a look-alike
                // name stands out; then the whole link.
                let mut shown = url.to_string();
                truncate(&mut shown, 300);
                notifier.show_local(
                    tag,
                    "web-browser",
                    format!("Link from {}", self.phone_name(&peer)),
                    format!("{}\n{shown}", links::label(&url)),
                    vec![
                        ("default".into(), "Open".into()),
                        ("open".into(), "Open".into()),
                    ],
                );
            }
        }
    }

    /// A button on a "Link from" notification.
    fn link_note_action(self: &Arc<Self>, url: &str, action: &str) {
        if matches!(action, "default" | "open") {
            self.log("opening a link (asked)");
            self.open_link(url.to_string());
        }
    }

    fn open_link(&self, url: String) {
        let bus = self.files.get().and_then(|f| f.bus.clone());
        tokio::spawn(async move { crate::links::open(bus.as_ref(), &url).await });
    }

    /// Tells a phone, or all that are connected, about this desktop's power.
    pub fn send_power_info(self: &Arc<Self>, peer: Option<DeviceId>) {
        let daemon = self.clone();
        tokio::spawn(async move {
            let macs = crate::power::mac_addresses().await;
            let body = Body::DesktopPowerInfo(v1::DesktopPowerInfo {
                allowed: daemon.settings().power_control,
                macs: power::clean_macs(macs.iter().map(String::as_str)),
            });
            let peers: Vec<DeviceId> = match peer {
                Some(peer) => vec![peer],
                None => daemon
                    .connected
                    .lock()
                    .expect("lock")
                    .iter()
                    .copied()
                    .collect(),
            };
            for peer in peers {
                if daemon.hub.desktop().is_confirmed(&peer) {
                    daemon.hub.send(&peer, body.clone());
                }
            }
        });
    }

    /// A phone asks to lock this desktop or put it to sleep.
    fn power_from(self: &Arc<Self>, peer: DeviceId, msg: &v1::DesktopPower) {
        if !self.hub.desktop().is_confirmed(&peer) || !self.settings().power_control {
            return;
        }
        let action = msg.action();
        let bus = self.files.get().and_then(|f| f.bus.clone());
        let daemon = self.clone();
        tokio::spawn(async move {
            let (what, done) = match action {
                v1::DesktopPowerAction::Lock => ("lock", crate::power::lock(bus.as_ref()).await),
                v1::DesktopPowerAction::Sleep => ("sleep", crate::power::sleep().await),
                v1::DesktopPowerAction::Unspecified => return,
            };
            daemon.log(format!(
                "{what} asked by {}: {}",
                peer.short(),
                if done { "done" } else { "failed" }
            ));
        });
    }

    /// Asks a connected phone to ring, or sets one of its controls.
    pub fn set_phone_control(
        &self,
        id: &str,
        control: &str,
        value: u32,
    ) -> Result<(), DaemonError> {
        let peer = parse_id(id)?;
        if !self.hub.desktop().is_confirmed(&peer) {
            return Err(DaemonError::Failed("no such phone".into()));
        }
        let command = Command::parse(control, value)
            .ok_or_else(|| DaemonError::Failed("not a phone control".into()))?;
        if !self.connected.lock().expect("lock").contains(&peer) {
            return Err(DaemonError::Failed("the phone isn't connected".into()));
        }
        let cap = match command {
            Command::Ring(_) => capabilities::PHONE_RING,
            Command::Ringer(_) => capabilities::PHONE_RINGER,
            Command::MediaVolume(_) => capabilities::PHONE_VOLUME,
            Command::Torch(_) => capabilities::PHONE_FLASHLIGHT,
            Command::Brightness(_) => capabilities::PHONE_BRIGHTNESS,
        };
        if self.hub.refuses(&peer, cap) {
            return Err(DaemonError::Failed(
                "the phone doesn't have that control".into(),
            ));
        }
        self.hub.send(&peer, command.message());
        Ok(())
    }

    /// A phone's battery changed: show it, and say so if it's low or full.
    fn battery_from(&self, peer: DeviceId, msg: &v1::BatteryStatus) {
        if !self.hub.desktop().is_confirmed(&peer) {
            return;
        }
        let Some(reading) = Battery::from_message(msg) else {
            return;
        };
        self.batteries.lock().expect("lock").insert(peer, reading);
        self.changed();
        let alert = self
            .battery_alerts
            .lock()
            .expect("lock")
            .entry(peer)
            .or_default()
            .update(reading);
        let (Some(alert), true) = (alert, self.settings().battery_alerts) else {
            return;
        };
        let phone = self.phone_name(&peer);
        let (icon, summary, body) = match alert {
            battery::Alert::Low => (
                "battery-low",
                format!("{phone}'s battery is low"),
                format!("{} % left.", reading.percent),
            ),
            battery::Alert::Full => (
                "battery-full-charged",
                format!("{phone} is charged"),
                "You can unplug it.".to_string(),
            ),
        };
        if let Some(notifier) = self.notifier.get() {
            let tag = self.next_tag.fetch_add(1, Ordering::Relaxed);
            notifier.show_local(tag, icon, summary, body, Vec::new());
        }
    }

    /// Sends a link or a number to call to a phone, which shows it to tap;
    /// if the phone is away it goes when it's back (within a day).
    pub fn send_link(&self, id: &str, url: &str) -> Result<(), DaemonError> {
        let peer = parse_id(id)?;
        if !self.hub.desktop().is_confirmed(&peer) {
            return Err(DaemonError::Failed("no such phone".into()));
        }
        let url = links::for_phone(url).ok_or_else(|| {
            DaemonError::Failed(
                "only web and email links, places, or a phone number can be sent".into(),
            )
        })?;
        let cap = if url.scheme() == "tel" {
            capabilities::PHONE_DIAL
        } else {
            capabilities::LINKS
        };
        if self.hub.refuses(&peer, cap) {
            return Err(DaemonError::Failed(
                if cap == capabilities::PHONE_DIAL {
                    "the phone doesn't take numbers to call"
                } else {
                    "the phone doesn't take links"
                }
                .into(),
            ));
        }
        let what = if url.scheme() == "tel" {
            "number to call"
        } else {
            "link"
        };
        let url = self.at_playing_position(url);
        let body = Body::OpenUrl(v1::OpenUrl {
            url: url.into(),
            sent_at_ms: unix_ms(),
        });
        self.hub
            .send_reliable(&peer, body)
            .map_err(|e| DaemonError::Failed(e.to_string()))?;
        self.log(format!("{what} sent to {}", peer.short()));
        Ok(())
    }

    /// A number clicked on this desktop (`tawam tel:NUMBER`, as the tel:
    /// handler): straight to the only phone, with a notification saying so,
    /// since the phone asks before dialing anyway. With several phones, or
    /// none, the call window asks (`tawam --call-number`).
    pub fn call(&self, number: &str) -> Result<(), DaemonError> {
        let notify = |icon, summary: String, body: String| {
            if let Some(notifier) = self.notifier.get() {
                let tag = self.next_tag.fetch_add(1, Ordering::Relaxed);
                notifier.show_local(tag, icon, summary, body, Vec::new());
            }
        };
        let Some(url) = links::call_link(number) else {
            self.log("clicked number not sent (not a number to call)");
            notify(
                "dialog-error",
                "Not a number to call".into(),
                "Only digits, with + and pauses, go to the phone.".into(),
            );
            return Err(DaemonError::Failed("not a phone number".into()));
        };
        let desktop = self.hub.desktop();
        let phones: Vec<DeviceId> = desktop
            .trusted_peers()
            .into_iter()
            .map(|p| p.id)
            .filter(|id| desktop.is_confirmed(id))
            .collect();
        let [peer] = phones[..] else {
            self.run_app(&["--call-number", url.as_str()], None);
            return Ok(());
        };
        self.send_link(&peer.to_hex(), url.as_str())?;
        let phone = self.phone_name(&peer);
        let number = url.path().to_string();
        if self.connected.lock().expect("lock").contains(&peer) {
            notify(
                "call-start",
                format!("Sent to {phone}"),
                format!("{number}\nTap Call on the phone to dial it."),
            );
        } else {
            notify(
                "call-start",
                format!("{phone} gets it when it connects"),
                number,
            );
        }
        Ok(())
    }

    /// Records an event (UTC time, IDs and kinds only, never contents).
    pub fn log(&self, event: impl AsRef<str>) {
        self.events.record(event);
    }

    /// The recent event log, oldest first, for a bug report.
    pub fn export_log(&self) -> String {
        self.events.export()
    }

    /// Closes every connection; the hub tells phones it's going away.
    pub fn shutdown(&self) {
        self.media_shutdown();
        self.hub.shutdown();
    }

    /// Closes the pairing window if it's still the one opened as `generation`
    /// (any window, for `None`).
    fn close_pairing(&self, generation: Option<u64>) {
        let mut pairing = self.pairing.lock().expect("lock");
        if pairing
            .as_ref()
            .is_some_and(|p| generation.is_none_or(|g| g == p.generation))
        {
            *pairing = None;
            drop(pairing);
            self.changed();
        }
    }

    async fn handle_events(self: Arc<Self>, mut events: mpsc::UnboundedReceiver<DesktopEvent>) {
        while let Some(event) = events.recv().await {
            match event {
                DesktopEvent::Paired(peer) => {
                    // The window is single-use: pairing consumed it.
                    *self.pairing.lock().expect("lock") = None;
                    let id = peer.id;
                    let device = device(peer, true, unix_now());
                    self.connected.lock().expect("lock").insert(id);
                    self.last_seen.lock().expect("lock").insert(id, unix_now());
                    self.log(format!("{} paired: {}", id.short(), device.name));
                    self.paired.send_replace(Some(device));
                }
                DesktopEvent::Connected { peer, .. } => {
                    let replaced = !self.connected.lock().expect("lock").insert(peer);
                    let away = self.dropped_at.lock().expect("lock").remove(&peer);
                    self.last_seen
                        .lock()
                        .expect("lock")
                        .insert(peer, unix_now());
                    match (replaced, away) {
                        // The old connection died silently and the phone was back
                        // before we noticed.
                        (true, _) => self.log(format!(
                            "{} reconnected (replaced a stale connection)",
                            peer.short()
                        )),
                        (false, Some(since)) => self.log(format!(
                            "{} reconnected after {:.1} s away",
                            peer.short(),
                            since.elapsed().as_secs_f64()
                        )),
                        (false, None) => self.log(format!("{} connected", peer.short())),
                    }
                    let unsent = self.clipboard_sync.lock().expect("lock").on_connect();
                    if let Some((clip, manual)) = unsent
                        && (manual || self.settings().clipboard_send)
                    {
                        self.send_clip(peer, clip, manual);
                    }
                    if self.hub.desktop().is_confirmed(&peer) {
                        let body = clipboard::settings_body(&self.settings());
                        self.hub.send(&peer, body);
                    }
                    if self.hub.desktop().is_confirmed(&peer)
                        && let Some(engine) = self.engine(peer)
                    {
                        engine.connected();
                    }
                    if self.settings().dnd_mirror
                        && self.hub.desktop().is_confirmed(&peer)
                        && let Some(body) = self.dnd_mirror.lock().expect("lock").connected()
                    {
                        self.hub.send(&peer, body);
                    }
                    if self.hub.desktop().is_confirmed(&peer) {
                        self.media_connected(peer);
                        self.send_power_info(Some(peer));
                    }
                    self.mark_waiting(peer, false);
                }
                DesktopEvent::Disconnected { peer } => {
                    self.connected.lock().expect("lock").remove(&peer);
                    self.batteries.lock().expect("lock").remove(&peer);
                    self.phone_controls.lock().expect("lock").remove(&peer);
                    self.last_seen
                        .lock()
                        .expect("lock")
                        .insert(peer, unix_now());
                    self.dropped_at
                        .lock()
                        .expect("lock")
                        .insert(peer, std::time::Instant::now());
                    self.log(format!("{} disconnected", peer.short()));
                    self.mirror_disconnected(peer);
                    self.media_disconnected(peer);
                    if let Some(engine) = self.engines.lock().expect("lock").get(&peer) {
                        engine.disconnected();
                    }
                    self.mark_waiting(peer, true);
                }
                DesktopEvent::Unpaired { peer } => {
                    if let Some(notifier) = self.notifier.get() {
                        notifier.close_all(peer);
                    }
                    self.connected.lock().expect("lock").remove(&peer);
                    self.dropped_at.lock().expect("lock").remove(&peer);
                    self.last_seen.lock().expect("lock").remove(&peer);
                    self.batteries.lock().expect("lock").remove(&peer);
                    self.battery_alerts.lock().expect("lock").remove(&peer);
                    self.phone_controls.lock().expect("lock").remove(&peer);
                    // Dropping the engine stops its transfers; they're not
                    // to come back after a restart either.
                    self.engines.lock().expect("lock").remove(&peer);
                    if let Some(setup) = self.files.get() {
                        let _ = std::fs::remove_file(sending_state(&setup.state, &peer));
                    }
                    let device = peer.to_hex();
                    for t in self.transfer_list.lock().expect("lock").iter_mut() {
                        if t.device == device && t.state == "active" {
                            t.state = "cancelled".into();
                            t.detail = "Unpaired".into();
                        }
                    }
                    self.transfer_changes.send_modify(|n| *n += 1);
                    self.mirror_unpaired(peer);
                    self.media_unpaired(peer);
                    self.log(format!("{} unpaired", peer.short()));
                }
                DesktopEvent::Message { peer, envelope } => {
                    match envelope.body {
                        Some(Body::ClipboardSet(set)) => {
                            let (clip, manual) = clipboard::from_set(set);
                            self.clipboard_from(peer, clip, manual);
                        }
                        Some(Body::ClipboardSettings(msg)) => {
                            self.clipboard_settings_from(peer, &msg);
                        }
                        Some(Body::OpenUrl(open)) => self.link_from(peer, &open),
                        Some(Body::DoNotDisturb(msg)) => self.dnd_from(peer, &msg),
                        Some(Body::BatteryStatus(msg)) => self.battery_from(peer, &msg),
                        Some(Body::DesktopPower(msg)) => self.power_from(peer, &msg),
                        Some(Body::PhoneControls(msg)) => {
                            if self.hub.desktop().is_confirmed(&peer) {
                                self.phone_controls
                                    .lock()
                                    .expect("lock")
                                    .insert(peer, phone_controls::checked(msg));
                                self.changed();
                            }
                        }
                        Some(
                            body @ (Body::MediaStop(_) | Body::MediaInfo(_) | Body::MediaHelper(_)),
                        ) => {
                            self.mirror_message(peer, &body);
                        }
                        Some(
                            body @ (Body::CallState(_)
                            | Body::MediaPlayers(_)
                            | Body::MediaCommand(_)),
                        ) => self.media_from(peer, body),
                        Some(body) if is_file_message(&body) => {
                            if let Some(engine) = self.engine(peer) {
                                engine.message(body);
                            }
                        }
                        Some(body) => self.notification_from(peer, &body),
                        None => {}
                    }
                    continue;
                }
                // A clipboard image or a file; without file drop running,
                // dropping a file's stream turns it down.
                DesktopEvent::Bulk { peer, stream } => {
                    let daemon = self.clone();
                    tokio::spawn(async move {
                        match clipboard::read_bulk(stream).await {
                            Some(Bulk::Image(image, manual)) => {
                                if !daemon.hub.refuses(&peer, capabilities::CLIPBOARD_IMAGE) {
                                    daemon.clipboard_from(peer, Clip::Image(image), manual);
                                }
                            }
                            Some(Bulk::File(header, stream)) => {
                                if !daemon.hub.refuses(&peer, capabilities::FILES)
                                    && let Some(engine) = daemon.engine(peer)
                                {
                                    engine.header(header, stream);
                                }
                            }
                            Some(Bulk::Media(header, stream)) => {
                                let cap = if header.kind() == v1::MediaKind::Camera {
                                    capabilities::WEBCAM
                                } else {
                                    capabilities::MIRROR
                                };
                                if !daemon.hub.refuses(&peer, cap) {
                                    daemon.mirror_stream(peer, header, stream);
                                }
                            }
                            None => {}
                        }
                    });
                    continue;
                }
                DesktopEvent::MediaHelper(helper) => {
                    self.mirror_helper(helper);
                    continue;
                }
                DesktopEvent::ConnectionFailed { reason } => {
                    self.log(format!("connection failed: {reason}"));
                    continue;
                }
                DesktopEvent::FailuresSuppressed { count } => {
                    self.log(format!("connection failed: {count} more suppressed"));
                    continue;
                }
            }
            self.changed();
        }
    }

    fn changed(&self) {
        self.changes.send_modify(|n| *n += 1);
    }
}

/// "photo.jpg", or "photo.jpg and 2 more", for what the user picked.
fn describe(paths: &[PathBuf]) -> String {
    let first = paths
        .first()
        .and_then(|p| p.file_name())
        .map_or_else(|| "Files".into(), |n| n.to_string_lossy().into_owned());
    match paths.len() {
        0 | 1 => first,
        n => format!("{first} and {} more", n - 1),
    }
}

/// Where `peer`'s unfinished outgoing transfers are kept.
fn sending_state(state: &std::path::Path, peer: &DeviceId) -> PathBuf {
    state.join(format!("{}-sending.json", peer.to_hex()))
}

fn device(peer: TrustedPeer, connected: bool, last_seen: u64) -> Device {
    Device {
        id: peer.id.to_hex(),
        short_id: peer.id.short(),
        name: peer.name,
        platform: format!("{:?}", peer.platform).to_lowercase(),
        confirmed: peer.confirmed,
        connected,
        last_seen,
        battery: -1,
        charging: false,
        controls: Default::default(),
    }
}

fn shown_controls(c: &v1::PhoneControls) -> crate::dbus::PhoneControls {
    crate::dbus::PhoneControls {
        available: c.allowed,
        ringer: match c.ringer() {
            v1::RingerMode::Vibrate => "vibrate",
            v1::RingerMode::Silent => "silent",
            _ => "normal",
        }
        .into(),
        media_volume: c.media_volume,
        torch_available: c.torch_available,
        torch: c.torch,
        brightness: c.brightness.map_or(-1, |b| b as i32),
        ringing: c.ringing,
    }
}

fn hex_id(id: &TransferId) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_transfer_id(hex: &str) -> Option<TransferId> {
    if hex.len() != 32 || !hex.is_ascii() {
        return None;
    }
    let mut id = [0u8; 16];
    for (i, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(id)
}

fn refusal_text(r: v1::FileRefusal) -> &'static str {
    match r {
        v1::FileRefusal::Off => "The phone has receiving files turned off",
        v1::FileRefusal::NoSpace => "Not enough space on the phone",
        v1::FileRefusal::Invalid => "The phone couldn't take these files",
        v1::FileRefusal::Cancelled => "Cancelled",
        v1::FileRefusal::Unspecified => "Refused",
    }
}

fn parse_id(id: &str) -> Result<DeviceId, DaemonError> {
    DeviceId::from_hex(id).map_err(|_| DaemonError::BadDeviceId)
}

pub fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// This machine's LAN addresses, best first: IPv4, then global IPv6; no
/// loopback, link-local or container bridges.
pub fn lan_addresses() -> Vec<IpAddr> {
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let virtual_iface = |name: &str| {
        [
            "docker",
            "br-",
            "veth",
            "virbr",
            "lxc",
            "tailscale",
            "tun",
            // Windows: Hyper-V and WSL switches.
            "vEthernet",
        ]
        .iter()
        .any(|p| name.starts_with(p))
    };
    let mut addrs: Vec<IpAddr> = interfaces
        .iter()
        .filter(|i| !i.is_loopback() && !virtual_iface(&i.name))
        .map(|i| i.ip())
        .filter(|ip| match ip {
            IpAddr::V4(v4) => !v4.is_link_local(),
            IpAddr::V6(v6) => !v6.is_unicast_link_local(),
        })
        .collect();
    addrs.sort_by_key(|ip| (ip.is_ipv6(), *ip));
    addrs.dedup();
    addrs
}
