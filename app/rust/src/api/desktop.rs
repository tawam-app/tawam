//! The desktop's side, exposed to Dart: the window is a client of `tawamd`
//! over D-Bus (`app.tawam.Desktop.Daemon`), on the session bus on Linux,
//! over a private loopback connection on Windows, and on a private Unix
//! socket on macOS (`tawam_desktop::ipc`). Elsewhere there's no daemon, and
//! the state just says so.

// `#[frb(ignore)]` is only on the Linux/Windows/macOS daemon module.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
use flutter_rust_bridge::frb;

use crate::api::phone::ClipboardSettings;
use crate::frb_generated::StreamSink;

/// What the desktop window shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopState {
    /// False when `tawamd` isn't running (or this isn't a desktop).
    pub running: bool,
    /// This desktop's short ID, "ABCD-EFGH-IJKL-MNOP".
    pub short_id: String,
    pub name: String,
    pub port: u16,
    /// LAN addresses, best first, for typing into the phone.
    pub addresses: Vec<String>,
    pub phones: Vec<PairedPhone>,
    /// The open pairing window, if any.
    pub pairing: Option<PairingWindow>,
    /// Replies to ask for (Reply pressed on a phone's notification where the
    /// desktop can't reply inline), oldest first.
    pub replies: Vec<ReplyRequest>,
    /// Screen mirroring: the session running, or the last one.
    pub mirror: MirrorState,
    /// The phone as a webcam, the same way.
    pub camera: MirrorState,
}

/// Screen mirroring as the mirror window shows it, or the phone's camera as
/// the camera window does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MirrorState {
    /// Being saved to a file.
    pub recording: bool,
    /// The phone's device ID; empty if there's been no session.
    pub phone_id: String,
    /// "asking" (the phone asks its user), "running", "stopped", or empty.
    pub state: String,
    /// Why it stopped, in words.
    pub detail: String,
    pub width: u32,
    pub height: u32,
    /// Whether the phone takes input: "" it doesn't say, "off" turned off on
    /// the phone, "not-enabled" its Android accessibility service is off,
    /// "ready".
    pub control: String,
    /// The phone's backlight is at its lowest (`mirror_dim`).
    pub dimmed: bool,
    /// Whether the phone sends its sound: "" it doesn't say, "off" turned off
    /// on the phone, "not-allowed" its user didn't give Android's permission,
    /// "unsupported" too old an Android, "failed", "on".
    pub sound: String,
    /// The camera: "back" or "front" ("" until the phone says).
    pub facing: String,
    /// The camera: the phone has another one (`camera_facing`).
    pub can_switch: bool,
    /// The camera: degrees (0, 90, 180, 270) to turn the picture clockwise
    /// so it's upright.
    pub rotation: u32,
}

/// Reply pressed on a phone's notification: ask for the text, then
/// `send_desktop_reply` (or `cancel_desktop_reply`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyRequest {
    pub id: String,
    /// The phone's name.
    pub phone: String,
    /// The notification's app, title and text.
    pub app: String,
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairedPhone {
    /// Full device ID, hex: what `confirm_phone` and `unpair_phone` take.
    pub id: String,
    pub short_id: String,
    pub name: String,
    pub platform: String,
    /// False until the user confirms it; until then it gets no data.
    pub confirmed: bool,
    pub connected: bool,
    /// Unix time (ms) it was last connected (now, while connected); none if
    /// not since tawamd started.
    pub last_seen_ms: Option<i64>,
    /// Battery percent while connected; none if it hasn't said.
    pub battery: Option<u8>,
    pub charging: bool,
    /// Its controls; none while away, or if its user turned them off.
    pub controls: Option<PhoneControlsState>,
    /// Its screen can be shown here, and its camera used as a webcam: both it
    /// and this desktop do that.
    pub can_mirror: bool,
    pub can_webcam: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneControlsState {
    /// "normal", "vibrate" or "silent"; none if the phone gives no app its
    /// ringer (iPhones).
    pub ringer: Option<String>,
    /// Percent; none if the phone gives no app its volume (iPhones).
    pub media_volume: Option<u8>,
    pub torch_available: bool,
    pub torch: bool,
    /// Percent; none until Android lets Tawam set it.
    pub brightness: Option<u8>,
    /// Ringing to be found.
    pub ringing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingWindow {
    /// 6 digits, for typing on the phone.
    pub code: String,
    /// `tawam://pair?...`, for a QR code.
    pub link: String,
    /// Seconds until it closes, as of this state.
    pub seconds_left: u32,
}

impl DesktopState {
    fn not_running() -> Self {
        Self {
            running: false,
            short_id: String::new(),
            name: String::new(),
            port: 0,
            addresses: Vec::new(),
            phones: Vec::new(),
            pairing: None,
            replies: Vec::new(),
            mirror: MirrorState::default(),
            camera: MirrorState::default(),
        }
    }
}

/// The daemon's state, then every change. Starts the daemon if D-Bus
/// activation is set up; reports `running: false` while it's away.
pub async fn watch_desktop_state(sink: StreamSink<DesktopState>) {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    daemon::watch(sink).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    let _ = sink.add(DesktopState::not_running());
}

/// Opens a 2-minute window for a phone to pair.
pub async fn start_pairing() -> anyhow::Result<PairingWindow> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.start_pairing().await })
        .await
        .map(daemon::pairing_window);
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

pub async fn cancel_pairing() -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.cancel_pairing().await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

/// Lets a newly paired phone exchange data.
pub async fn confirm_phone(id: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.confirm(&id).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = id;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// tawamd's connection log (no message contents), for a bug report.
pub async fn desktop_log() -> anyhow::Result<String> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_log().await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

/// The desktop's clipboard switches, from tawamd.
pub async fn desktop_clipboard_settings() -> anyhow::Result<ClipboardSettings> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_settings().await })
        .await
        .map(|s| ClipboardSettings {
            send: s.clipboard_send,
            receive: s.clipboard_receive,
            available: s.clipboard_available,
        });
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

pub async fn set_desktop_clipboard_settings(settings: ClipboardSettings) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move {
        let s = tawam_desktop::dbus::Settings {
            clipboard_send: settings.send,
            clipboard_receive: settings.receive,
            ..p.get_settings().await?
        };
        p.set_settings(&s).await
    })
    .await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = settings;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Showing phones' notifications on this desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesktopNotificationSettings {
    pub enabled: bool,
    /// Whether there's a notification server to show them.
    pub available: bool,
    /// Whether it can take replies inline (KDE Plasma).
    pub reply: bool,
}

pub async fn desktop_notification_settings() -> anyhow::Result<DesktopNotificationSettings> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_settings().await })
        .await
        .map(|s| DesktopNotificationSettings {
            enabled: s.notifications,
            available: s.notifications_available,
            reply: s.notifications_reply,
        });
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

pub async fn set_desktop_notifications(enabled: bool) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move {
        let s = tawam_desktop::dbus::Settings {
            notifications: enabled,
            ..p.get_settings().await?
        };
        p.set_settings(&s).await
    })
    .await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = enabled;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Asks a connected phone to ring, or sets one of its controls: `control` as
/// in `tawam_core::phone_controls::Command::parse`.
pub async fn set_phone_control(id: String, control: String, value: u32) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.set_phone_control(&id, &control, value).await })
        .await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (id, control, value);
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Whether phones may lock this desktop and put it to sleep.
pub async fn desktop_power_control() -> anyhow::Result<bool> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_settings().await })
        .await
        .map(|s| s.power_control);
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

pub async fn set_desktop_power_control(enabled: bool) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move {
        let s = tawam_desktop::dbus::Settings {
            power_control: enabled,
            ..p.get_settings().await?
        };
        p.set_settings(&s).await
    })
    .await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = enabled;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Whether this desktop says when a phone's battery is low or full.
pub async fn desktop_battery_alerts() -> anyhow::Result<bool> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_settings().await })
        .await
        .map(|s| s.battery_alerts);
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

pub async fn set_desktop_battery_alerts(enabled: bool) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move {
        let s = tawam_desktop::dbus::Settings {
            battery_alerts: enabled,
            ..p.get_settings().await?
        };
        p.set_settings(&s).await
    })
    .await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = enabled;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Mirroring Do Not Disturb between this desktop and phones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesktopDndSettings {
    pub enabled: bool,
    /// Whether Tawam can reach this desktop's Do Not Disturb (KDE Plasma, GNOME).
    pub available: bool,
}

pub async fn desktop_dnd_settings() -> anyhow::Result<DesktopDndSettings> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_settings().await })
        .await
        .map(|s| DesktopDndSettings {
            enabled: s.dnd_mirror,
            available: s.dnd_available,
        });
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

pub async fn set_desktop_dnd_mirror(enabled: bool) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move {
        let s = tawam_desktop::dbus::Settings {
            dnd_mirror: enabled,
            ..p.get_settings().await?
        };
        p.set_settings(&s).await
    })
    .await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = enabled;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Media control on this desktop (docs/media.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesktopMediaSettings {
    /// Do something while a phone rings or is in a call: pause what's
    /// playing, or turn it down with `turn_down`.
    pub pause_for_calls: bool,
    /// Play it again after the call (pausing only).
    pub resume_after_call: bool,
    /// Turn what's playing down for calls instead of pausing it.
    pub turn_down: bool,
    /// How far, in percent of each stream's volume (5–90).
    pub call_volume: u8,
    /// Read-only: whether volumes can be set here; without it, turning down
    /// pauses.
    pub turn_down_available: bool,
    /// Show what this desktop plays on phones.
    pub share: bool,
}

pub async fn desktop_media_settings() -> anyhow::Result<DesktopMediaSettings> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_settings().await })
        .await
        .map(|s| DesktopMediaSettings {
            pause_for_calls: s.media_pause_calls,
            resume_after_call: s.media_resume,
            turn_down: s.media_call_lower,
            call_volume: s.media_call_volume,
            turn_down_available: s.media_call_lower_available,
            share: s.media_share,
        });
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

pub async fn set_desktop_media_settings(settings: DesktopMediaSettings) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move {
        let s = tawam_desktop::dbus::Settings {
            media_pause_calls: settings.pause_for_calls,
            media_resume: settings.resume_after_call,
            media_call_lower: settings.turn_down,
            media_call_volume: settings.call_volume,
            media_share: settings.share,
            ..p.get_settings().await?
        };
        p.set_settings(&s).await
    })
    .await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = settings;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// A file transfer between this desktop and a phone, either way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopTransfer {
    /// For `cancel_desktop_transfer` and `show_desktop_transfer`.
    pub id: String,
    /// The phone's device ID.
    pub phone_id: String,
    pub incoming: bool,
    /// The first file's name.
    pub name: String,
    pub files: u32,
    /// Bytes, as i64 so Dart gets an int.
    pub done: i64,
    pub total: i64,
    /// "active", "done", "cancelled", "refused" or "failed".
    pub state: String,
    /// Why it stopped, or how many files were skipped; else empty.
    pub detail: String,
}

/// The transfer list, newest first, then again on every change.
pub async fn watch_desktop_transfers(sink: StreamSink<Vec<DesktopTransfer>>) {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    daemon::watch_transfers(sink).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    let _ = sink.add(Vec::new());
}

/// Lets the user pick files in the desktop's file chooser, then sends them
/// to the phone (`id`). Returns once the chooser is up.
pub async fn pick_and_send_files(id: String) -> anyhow::Result<()> {
    #[cfg(windows)]
    tawam_desktop::ipc::let_daemon_take_focus();
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.pick_and_send(&id).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = id;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Sends files or folders (absolute paths) to the phone (`id`).
pub async fn send_files_to_phone(id: String, paths: Vec<String>) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.send_files(&id, &paths).await.map(|_| ()) }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (id, paths);
        anyhow::bail!("no desktop daemon on this platform")
    }
}

pub async fn cancel_desktop_transfer(id: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.cancel_transfer(&id).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = id;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Sends the reply asked for by `ReplyRequest` `id`.
pub async fn send_desktop_reply(id: String, text: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.send_reply(&id, &text).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (id, text);
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// The user closed the reply without sending.
pub async fn cancel_desktop_reply(id: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.cancel_reply(&id).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = id;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Shows a received transfer's files in the file manager.
pub async fn show_desktop_transfer(id: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.show_transfer(&id).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = id;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Whether this desktop takes files phones send.
pub async fn desktop_files_receive() -> anyhow::Result<bool> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_settings().await })
        .await
        .map(|s| s.files_receive);
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

/// Where this desktop saves received files.
pub async fn desktop_files_dir() -> anyhow::Result<String> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_settings().await })
        .await
        .map(|s| s.files_dir);
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

/// Whether received files go to the default folder (not one the user chose).
pub async fn desktop_files_dir_is_default() -> anyhow::Result<bool> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_settings().await })
        .await
        .map(|s| s.files_dir_default);
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

/// Lets the user pick the folder for received files in the desktop's file
/// chooser. Returns once the chooser is up; the desktop state changes after
/// a choice.
pub async fn pick_desktop_files_dir() -> anyhow::Result<()> {
    #[cfg(windows)]
    tawam_desktop::ipc::let_daemon_take_focus();
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.pick_files_dir().await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

/// Received files go to the default folder again.
pub async fn reset_desktop_files_dir() -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.reset_files_dir().await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

/// Whether file managers offer "Send with Tawam" (tawamd writes the menus).
pub async fn desktop_file_menus() -> anyhow::Result<bool> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_settings().await })
        .await
        .map(|s| s.file_menus);
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

pub async fn set_desktop_file_menus(enabled: bool) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move {
        let s = tawam_desktop::dbus::Settings {
            file_menus: enabled,
            ..p.get_settings().await?
        };
        p.set_settings(&s).await
    })
    .await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = enabled;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

pub async fn set_desktop_files_receive(enabled: bool) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move {
        let s = tawam_desktop::dbus::Settings {
            files_receive: enabled,
            ..p.get_settings().await?
        };
        p.set_settings(&s).await
    })
    .await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = enabled;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// What this desktop does with links phones send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkChoice {
    /// A notification with Open (the default).
    Ask,
    /// Open in the browser right away.
    Open,
    Off,
}

pub async fn desktop_links() -> anyhow::Result<LinkChoice> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.get_settings().await })
        .await
        .map(|s| match s.links.as_str() {
            "open" => LinkChoice::Open,
            "off" => LinkChoice::Off,
            _ => LinkChoice::Ask,
        });
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

pub async fn set_desktop_links(choice: LinkChoice) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move {
        let links = match choice {
            LinkChoice::Ask => "ask",
            LinkChoice::Open => "open",
            LinkChoice::Off => "off",
        };
        let s = tawam_desktop::dbus::Settings {
            links: links.into(),
            ..p.get_settings().await?
        };
        p.set_settings(&s).await
    })
    .await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = choice;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Opens the mirror window for phone `id`.
pub async fn open_mirror(id: String) -> anyhow::Result<()> {
    #[cfg(windows)]
    tawam_desktop::ipc::let_daemon_take_focus();
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.open_mirror(&id).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = id;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Asks phone `id` to show its screen. Returns a file descriptor (now the
/// caller's) the video comes out of, as an H.264 byte stream; it ends with the
/// session. On Windows, a pipe handle the same way, which gives a frame per
/// read. `DesktopState.mirror` says how it goes.
pub async fn start_mirror(id: String) -> anyhow::Result<i32> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::fd::IntoRawFd;
        let fd = daemon::call(move |p| async move { p.start_mirror(&id).await }).await?;
        Ok(std::os::fd::OwnedFd::from(fd).into_raw_fd())
    }
    #[cfg(windows)]
    {
        let name = daemon::call(move |p| async move { p.start_mirror(&id).await }).await?;
        media_handle(&name)
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = id;
        anyhow::bail!("screen mirroring isn't on this platform")
    }
}

/// The running screen session's sound: a file descriptor (a handle on Windows)
/// as `start_mirror` returns, with AAC with ADTS headers coming out of it.
pub async fn start_mirror_sound() -> anyhow::Result<i32> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::fd::IntoRawFd;
        let fd = daemon::call(|p| async move { p.mirror_sound_pipe().await }).await?;
        Ok(std::os::fd::OwnedFd::from(fd).into_raw_fd())
    }
    #[cfg(windows)]
    {
        let name = daemon::call(|p| async move { p.mirror_sound_pipe().await }).await?;
        media_handle(&name)
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        anyhow::bail!("screen mirroring isn't on this platform")
    }
}

/// Opens the pipe `tawamd` named; its handle, now the caller's. Handles fit
/// in 32 bits on 64-bit Windows (it keeps them so for 32-bit processes).
#[cfg(windows)]
fn media_handle(name: &str) -> anyhow::Result<i32> {
    use std::os::windows::io::IntoRawHandle;
    let pipe = tawam_desktop::pipe::open(name)?;
    Ok(pipe.into_raw_handle() as isize as i32)
}

/// Ends screen mirroring.
/// Starts saving the running screen session to an MP4; `stamp` is the date and
/// time for its name.
pub async fn start_mirror_recording(stamp: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.start_mirror_recording(&stamp).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = stamp;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// How the mirrored screen's video arrives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirrorStats {
    /// Frames in the last second.
    pub fps: u32,
    /// Kilobits in the last second.
    pub kbps: u32,
    /// How much later than the quickest frames the latest came, in
    /// milliseconds.
    pub late_ms: u32,
}

pub async fn mirror_stats() -> anyhow::Result<MirrorStats> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.mirror_stats().await })
        .await
        .map(|(fps, kbps, late_ms)| MirrorStats { fps, kbps, late_ms });
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

/// Stops saving it; the file, or empty if nothing went in.
pub async fn stop_mirror_recording() -> anyhow::Result<String> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.stop_mirror_recording().await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

pub async fn stop_mirror() -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.stop_mirror().await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

/// Opens the camera window for phone `id`.
pub async fn open_camera(id: String) -> anyhow::Result<()> {
    #[cfg(windows)]
    tawam_desktop::ipc::let_daemon_take_focus();
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.open_camera(&id).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = id;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Asks phone `id` to send its camera, `facing` "back", "front" or "" (the
/// phone's choice). Returns a file descriptor (a handle on Windows) as `start_mirror` does.
/// `DesktopState.camera` says how it goes.
pub async fn start_camera(id: String, facing: String) -> anyhow::Result<i32> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::fd::IntoRawFd;
        let fd = daemon::call(move |p| async move { p.start_camera(&id, &facing).await }).await?;
        Ok(std::os::fd::OwnedFd::from(fd).into_raw_fd())
    }
    #[cfg(windows)]
    {
        let name = daemon::call(move |p| async move { p.start_camera(&id, &facing).await }).await?;
        media_handle(&name)
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (id, facing);
        anyhow::bail!("the phone's camera isn't on this platform")
    }
}

/// Ends the camera session.
pub async fn stop_camera() -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.stop_camera().await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("no desktop daemon on this platform")
}

/// Switches the running camera session to camera `facing`, "back" or "front".
pub async fn camera_facing(facing: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.camera_facing(&facing).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = facing;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// A finger on the mirrored screen: `action` "down", "move", "up" or "cancel"
/// at (`x`, `y`), fractions of the picture. Ignored unless
/// `MirrorState.control` is "ready"; so are the other inputs.
pub async fn mirror_pointer(action: String, x: f64, y: f64) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.mirror_pointer(&action, x, y).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (action, x, y);
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// The mouse wheel at (`x`, `y`): `dx`, `dy` in notches, positive = right, down.
pub async fn mirror_scroll(x: f64, y: f64, dx: f64, dy: f64) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.mirror_scroll(x, y, dx, dy).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (x, y, dx, dy);
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// One of the phone's buttons: "back", "home", "recents", "notifications" or
/// "quick-settings".
pub async fn mirror_button(name: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.mirror_button(&name).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = name;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Text typed into the phone's focused field.
pub async fn mirror_text(text: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.mirror_text(&text).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = text;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Turns the phone's backlight to its lowest, or back; the picture doesn't
/// change. `MirrorState.dimmed` follows.
pub async fn mirror_dim(dim: bool) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.mirror_dim(dim).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = dim;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// An editing key: "enter", "backspace", "delete", "left" or "right".
pub async fn mirror_key(name: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.mirror_key(&name).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = name;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Sends a link to phone `id`, which shows it to tap (when it's back, if away).
pub async fn send_link_to_phone(id: String, url: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.send_link(&id, &url).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (id, url);
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Sends this desktop's clipboard to phone `id` now (it must be connected).
pub async fn send_clipboard_to_phone(id: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.send_clipboard(&id).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = id;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Gives a phone the name the user chose.
pub async fn rename_phone(id: String, name: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(move |p| async move { p.rename(&id, &name).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (id, name);
        anyhow::bail!("no desktop daemon on this platform")
    }
}

/// Unpairs a phone, or rejects one waiting for confirmation.
pub async fn unpair_phone(id: String) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return daemon::call(|p| async move { p.unpair(&id).await }).await;
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = id;
        anyhow::bail!("no desktop daemon on this platform")
    }
}

#[frb(ignore)]
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod daemon {
    use std::future::Future;
    use std::sync::LazyLock;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use futures_util::StreamExt;
    use tawam_desktop::dbus::{Pairing, State, TawamProxy};
    use tokio::runtime::Runtime;
    use zbus::proxy::CacheProperties;
    use zbus::Connection;

    use super::{
        DesktopState, DesktopTransfer, MirrorState, PairedPhone, PairingWindow, ReplyRequest,
        StreamSink,
    };

    /// zbus needs tokio; FRB's executor isn't one. Calls run here.
    static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("tawam-dbus")
            .enable_all()
            .build()
            .expect("D-Bus runtime")
    });

    /// Retry interval while there's no session bus at all (on Windows, while
    /// tawamd can't be reached or started).
    const NO_BUS_RETRY: Duration = Duration::from_secs(5);

    async fn proxy() -> zbus::Result<TawamProxy<'static>> {
        let connection = connection().await?;
        TawamProxy::builder(&connection)
            .cache_properties(CacheProperties::No)
            .build()
            .await
    }

    /// The session bus; D-Bus activation starts tawamd when it's called.
    #[cfg(target_os = "linux")]
    async fn connection() -> zbus::Result<Connection> {
        static BUS: tokio::sync::OnceCell<Connection> = tokio::sync::OnceCell::const_new();
        BUS.get_or_try_init(Connection::session).await.cloned()
    }

    /// Our own connection to tawamd, made again after it restarted; tawamd
    /// is started first if it isn't running, as D-Bus activation does on
    /// Linux.
    #[cfg(windows)]
    async fn connection() -> zbus::Result<Connection> {
        static CONNECTION: tokio::sync::Mutex<Option<Connection>> =
            tokio::sync::Mutex::const_new(None);
        let mut held = CONNECTION.lock().await;
        if let Some(connection) = held.as_ref() {
            if windows::alive(connection).await {
                return Ok(connection.clone());
            }
        }
        *held = None;
        let connection = windows::connect().await?;
        *held = Some(connection.clone());
        Ok(connection)
    }

    /// Same as Windows: reconnect after tawamd restarted, and start it if
    /// the login agent isn't running (development, unsigned builds).
    #[cfg(target_os = "macos")]
    async fn connection() -> zbus::Result<Connection> {
        static CONNECTION: tokio::sync::Mutex<Option<Connection>> =
            tokio::sync::Mutex::const_new(None);
        let mut held = CONNECTION.lock().await;
        if let Some(connection) = held.as_ref() {
            if macos::alive(connection).await {
                return Ok(connection.clone());
            }
        }
        *held = None;
        let connection = macos::connect().await?;
        *held = Some(connection.clone());
        Ok(connection)
    }

    /// Ends when tawamd may have come or gone: on Linux, its bus name changed
    /// owner; on Windows and macOS, our connection to it stopped answering.
    #[cfg(target_os = "linux")]
    struct Presence(zbus::proxy::OwnerChangedStream<'static>);

    #[cfg(target_os = "linux")]
    impl Presence {
        async fn watch(proxy: &TawamProxy<'static>) -> zbus::Result<Self> {
            proxy.inner().receive_owner_changed().await.map(Self)
        }

        async fn changed(&mut self) -> Option<()> {
            self.0.next().await.map(|_| ())
        }
    }

    #[cfg(windows)]
    struct Presence(Connection);

    #[cfg(windows)]
    impl Presence {
        async fn watch(proxy: &TawamProxy<'static>) -> zbus::Result<Self> {
            Ok(Self(proxy.inner().connection().clone()))
        }

        /// Only ever ends: there's no telling tawamd's restarts apart from
        /// it going, and both mean connecting again.
        async fn changed(&mut self) -> Option<()> {
            loop {
                tokio::time::sleep(windows::HEARTBEAT).await;
                if !windows::alive(&self.0).await {
                    return None;
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    struct Presence(Connection);

    #[cfg(target_os = "macos")]
    impl Presence {
        async fn watch(proxy: &TawamProxy<'static>) -> zbus::Result<Self> {
            Ok(Self(proxy.inner().connection().clone()))
        }

        async fn changed(&mut self) -> Option<()> {
            loop {
                tokio::time::sleep(macos::HEARTBEAT).await;
                if !macos::alive(&self.0).await {
                    return None;
                }
            }
        }
    }

    #[cfg(windows)]
    mod windows {
        use std::os::windows::process::CommandExt;
        use std::time::Duration;

        use tawam_desktop::dbus::OBJECT_PATH;
        use zbus::Connection;

        /// How often an idle connection is checked.
        pub(super) const HEARTBEAT: Duration = Duration::from_secs(2);

        /// How long a tawamd we started gets to start listening.
        const STARTING: Duration = Duration::from_secs(5);

        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

        /// How long a ping may take before tawamd counts as gone.
        const PING_TIMEOUT: Duration = Duration::from_secs(3);

        /// Whether tawamd still answers on `connection` (an error reply is
        /// an answer).
        pub(super) async fn alive(connection: &Connection) -> bool {
            let ping = connection.call_method(
                None::<&str>,
                OBJECT_PATH,
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            );
            matches!(
                tokio::time::timeout(PING_TIMEOUT, ping).await,
                Ok(Ok(_) | Err(zbus::Error::MethodError(..)))
            )
        }

        /// Connects to tawamd, starting it if it isn't running.
        pub(super) async fn connect() -> zbus::Result<Connection> {
            let state = tawam_desktop::default_state_dir()
                .ok_or_else(|| zbus::Error::Failure("no LOCALAPPDATA".into()))?;
            if let Ok(connection) = tawam_desktop::ipc::connect(&state).await {
                return Ok(connection);
            }
            start_daemon()?;
            let deadline = tokio::time::Instant::now() + STARTING;
            loop {
                tokio::time::sleep(Duration::from_millis(200)).await;
                match tawam_desktop::ipc::connect(&state).await {
                    Ok(connection) => return Ok(connection),
                    Err(e) if tokio::time::Instant::now() >= deadline => return Err(e),
                    Err(_) => {}
                }
            }
        }

        /// Starts the `tawamd.exe` next to this executable, on its own: it
        /// outlives the window.
        fn start_daemon() -> zbus::Result<()> {
            let exe = std::env::current_exe()
                .map_err(|e| zbus::Error::Failure(e.to_string()))?
                .with_file_name("tawamd.exe");
            let spawn = |flags: u32| {
                std::process::Command::new(&exe)
                    .creation_flags(flags)
                    .spawn()
                    .map(|_| ())
            };
            let detached = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
            // Out of the window's job, if it's in one that allows it, so
            // closing whatever started the window doesn't end tawamd.
            spawn(detached | CREATE_BREAKAWAY_FROM_JOB)
                .or_else(|_| spawn(detached))
                .map_err(|e| zbus::Error::Failure(format!("can't start {}: {e}", exe.display())))
        }
    }

    #[cfg(target_os = "macos")]
    mod macos {
        use std::os::unix::process::CommandExt;
        use std::path::PathBuf;
        use std::process::{Command, Stdio};
        use std::time::Duration;

        use tawam_desktop::dbus::OBJECT_PATH;
        use zbus::Connection;

        /// How often an idle connection is checked.
        pub(super) const HEARTBEAT: Duration = Duration::from_secs(2);

        /// How long a tawamd we started gets to start listening.
        const STARTING: Duration = Duration::from_secs(5);

        /// How long a ping may take before tawamd counts as gone.
        const PING_TIMEOUT: Duration = Duration::from_secs(3);

        /// Whether tawamd still answers on `connection` (an error reply is
        /// an answer).
        pub(super) async fn alive(connection: &Connection) -> bool {
            let ping = connection.call_method(
                None::<&str>,
                OBJECT_PATH,
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            );
            matches!(
                tokio::time::timeout(PING_TIMEOUT, ping).await,
                Ok(Ok(_) | Err(zbus::Error::MethodError(..)))
            )
        }

        /// Connects to tawamd, starting it if it isn't running.
        pub(super) async fn connect() -> zbus::Result<Connection> {
            let state = tawam_desktop::default_state_dir()
                .ok_or_else(|| zbus::Error::Failure("no HOME".into()))?;
            if let Ok(connection) = tawam_desktop::ipc::connect(&state).await {
                return Ok(connection);
            }
            start_daemon(&state)?;
            let deadline = tokio::time::Instant::now() + STARTING;
            loop {
                tokio::time::sleep(Duration::from_millis(200)).await;
                match tawam_desktop::ipc::connect(&state).await {
                    Ok(connection) => return Ok(connection),
                    Err(e) if tokio::time::Instant::now() >= deadline => return Err(e),
                    Err(_) => {}
                }
            }
        }

        /// Starts the embedded helper, or `tawamd` next to this executable,
        /// on its own: it outlives the window.
        fn start_daemon(state: &std::path::Path) -> zbus::Result<()> {
            let exe = daemon_exe()?;
            let mut command = Command::new(&exe);
            command
                .arg("--state")
                .arg(state)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0);
            if let Ok(port) = std::env::var("TAWAM_PORT") {
                if !port.is_empty() {
                    command.arg("--port").arg(port);
                }
            }
            command
                .spawn()
                .map(|_| ())
                .map_err(|e| zbus::Error::Failure(format!("can't start {}: {e}", exe.display())))
        }

        fn daemon_exe() -> zbus::Result<PathBuf> {
            let exe = std::env::current_exe().map_err(|e| zbus::Error::Failure(e.to_string()))?;
            let macos = exe
                .parent()
                .ok_or_else(|| zbus::Error::Failure("no MacOS folder".into()))?;
            let contents = macos
                .parent()
                .ok_or_else(|| zbus::Error::Failure("no Contents folder".into()))?;
            let helper = contents.join("Helpers/TawamDaemon.app/Contents/MacOS/tawamd");
            if helper.is_file() {
                return Ok(helper);
            }
            let beside = macos.join("tawamd");
            if beside.is_file() {
                return Ok(beside);
            }
            Err(zbus::Error::Failure(format!(
                "can't find tawamd next to {}",
                exe.display()
            )))
        }
    }

    pub(super) async fn call<T, F, Fut>(f: F) -> anyhow::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(TawamProxy<'static>) -> Fut + Send + 'static,
        Fut: Future<Output = zbus::Result<T>> + Send,
    {
        RUNTIME
            .spawn(async move {
                let proxy = proxy().await.map_err(readable)?;
                f(proxy).await.map_err(readable)
            })
            .await?
    }

    pub(super) async fn watch(sink: StreamSink<DesktopState>) {
        let _ = RUNTIME.spawn(watch_loop(sink)).await;
    }

    async fn watch_loop(sink: StreamSink<DesktopState>) {
        loop {
            let proxy = match proxy().await {
                Ok(proxy) => proxy,
                Err(_) => {
                    if sink.add(DesktopState::not_running()).is_err() {
                        return;
                    }
                    tokio::time::sleep(NO_BUS_RETRY).await;
                    continue;
                }
            };
            let (Ok(mut changed), Ok(mut owner)) =
                (proxy.receive_changed().await, Presence::watch(&proxy).await)
            else {
                tokio::time::sleep(NO_BUS_RETRY).await;
                continue;
            };
            loop {
                let state = match proxy.get_state().await {
                    Ok(state) => {
                        let mut caps = Vec::new();
                        for d in &state.devices {
                            // None from a tawamd too old to say.
                            caps.push(proxy.get_capabilities(&d.id).await.unwrap_or_default());
                        }
                        desktop_state(state, &caps)
                    }
                    Err(_) => DesktopState::not_running(),
                };
                if sink.add(state).is_err() {
                    return;
                }
                // Changed: re-read. Owner changed: the daemon started or quit.
                tokio::select! {
                    signal = changed.next() => if signal.is_none() { break },
                    owner_change = owner.changed() => if owner_change.is_none() { break },
                }
            }
        }
    }

    pub(super) async fn watch_transfers(sink: StreamSink<Vec<DesktopTransfer>>) {
        let _ = RUNTIME.spawn(watch_transfers_loop(sink)).await;
    }

    async fn watch_transfers_loop(sink: StreamSink<Vec<DesktopTransfer>>) {
        loop {
            let Ok(proxy) = proxy().await else {
                if sink.add(Vec::new()).is_err() {
                    return;
                }
                tokio::time::sleep(NO_BUS_RETRY).await;
                continue;
            };
            let (Ok(mut changed), Ok(mut owner)) = (
                proxy.receive_transfers_changed().await,
                Presence::watch(&proxy).await,
            ) else {
                tokio::time::sleep(NO_BUS_RETRY).await;
                continue;
            };
            loop {
                let list = proxy.get_transfers().await.unwrap_or_default();
                let list = list
                    .into_iter()
                    .map(|t| DesktopTransfer {
                        id: t.id,
                        phone_id: t.device,
                        incoming: t.incoming,
                        name: t.name,
                        files: t.files,
                        done: t.done.min(i64::MAX as u64) as i64,
                        total: t.total.min(i64::MAX as u64) as i64,
                        state: t.state,
                        detail: t.detail,
                    })
                    .collect();
                if sink.add(list).is_err() {
                    return;
                }
                tokio::select! {
                    signal = changed.next() => if signal.is_none() { break },
                    owner_change = owner.changed() => if owner_change.is_none() { break },
                }
            }
        }
    }

    /// Whether a phone does `name`, going by its platform while it's away.
    fn phone_does(caps: &[String], platform: &str, name: &str) -> bool {
        if caps.is_empty() {
            platform != "ios"
        } else {
            caps.iter().any(|c| c == name)
        }
    }

    /// Whether a phone can show its screen: an iPhone's comes only over a
    /// helper connection.
    fn can_mirror(caps: &[String], platform: &str) -> bool {
        use tawam_core::capabilities::{MIRROR, MIRROR_HELPER};
        phone_does(caps, platform, MIRROR)
            && (platform != "ios" || phone_does(caps, platform, MIRROR_HELPER))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use tawam_core::{capabilities as cap, Platform};

        #[test]
        fn the_screen_is_offered_for_a_capable_iphone_only() {
            let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            assert!(can_mirror(&cap::ios(), "ios"));
            assert!(!can_mirror(&names(&[cap::MARKER, cap::MIRROR]), "ios"));
            assert!(!can_mirror(&names(&[cap::MARKER, cap::WEBCAM]), "ios"));
            // Away, an iPhone says nothing; older Androids said nothing ever.
            assert!(!can_mirror(&[], "ios"));
            assert!(can_mirror(&[], "android"));
            assert!(can_mirror(&cap::current(Platform::Android), "android"));
        }
    }

    /// `caps` are the devices' capabilities, in order.
    fn desktop_state(state: State, caps: &[Vec<String>]) -> DesktopState {
        use tawam_core::capabilities as cap;
        DesktopState {
            running: true,
            short_id: state.short_id,
            name: state.name,
            port: state.port,
            addresses: state.addresses,
            phones: state
                .devices
                .into_iter()
                .zip(caps)
                .map(|(d, caps)| PairedPhone {
                    can_mirror: can_mirror(caps, &d.platform),
                    can_webcam: phone_does(caps, &d.platform, cap::WEBCAM),
                    id: d.id,
                    short_id: d.short_id,
                    name: d.name,
                    confirmed: d.confirmed,
                    connected: d.connected,
                    last_seen_ms: (d.last_seen > 0).then(|| d.last_seen as i64 * 1000),
                    battery: u8::try_from(d.battery).ok(),
                    charging: d.charging,
                    controls: d.controls.available.then(|| {
                        crate::api::desktop::PhoneControlsState {
                            ringer: phone_does(caps, &d.platform, cap::PHONE_RINGER)
                                .then_some(d.controls.ringer),
                            media_volume: phone_does(caps, &d.platform, cap::PHONE_VOLUME)
                                .then_some(d.controls.media_volume.min(100) as u8),
                            torch_available: d.controls.torch_available,
                            torch: d.controls.torch,
                            brightness: u8::try_from(d.controls.brightness).ok(),
                            ringing: d.controls.ringing,
                        }
                    }),
                    platform: d.platform,
                })
                .collect(),
            pairing: state.pairing.open.then(|| pairing_window(state.pairing)),
            replies: state
                .replies
                .into_iter()
                .map(|r| ReplyRequest {
                    id: r.id,
                    phone: r.phone,
                    app: r.app,
                    title: r.title,
                    text: r.text,
                })
                .collect(),
            mirror: media_state(state.mirror),
            camera: media_state(state.camera),
        }
    }

    fn media_state(m: tawam_desktop::dbus::Mirror) -> MirrorState {
        MirrorState {
            recording: m.recording,
            phone_id: m.device,
            state: m.state,
            detail: m.detail,
            width: m.width,
            height: m.height,
            control: m.control,
            sound: m.sound,
            dimmed: m.dimmed,
            facing: m.facing,
            can_switch: m.can_switch,
            rotation: m.rotation,
        }
    }

    pub(super) fn pairing_window(pairing: Pairing) -> PairingWindow {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        PairingWindow {
            code: pairing.code,
            link: pairing.link,
            seconds_left: pairing.expires_at.saturating_sub(now).min(u32::MAX as u64) as u32,
        }
    }

    /// "The Tawam service isn't running" beats "org.freedesktop.DBus.Error.ServiceUnknown".
    fn readable(e: zbus::Error) -> anyhow::Error {
        match &e {
            zbus::Error::MethodError(name, message, _) => match name.as_str() {
                "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner" => {
                    anyhow::anyhow!("the Tawam service (tawamd) isn't running")
                }
                _ => anyhow::anyhow!(message.clone().unwrap_or_else(|| name.to_string())),
            },
            _ => e.into(),
        }
    }
}
