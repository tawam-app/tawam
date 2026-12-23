//! The `app.tawam.Desktop.Daemon` D-Bus interface on the session bus: how the Flutter
//! window, and later file-manager and shell integrations, talk to `tawamd`.
//!
//! One method returns the whole [`State`]; `Changed` says it's worth reading
//! again. That keeps clients simple: no partial updates to reconcile.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tawam_core::links::LinkPolicy;
use tawam_core::protocol::v1;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::Type;
use zbus::{Connection, fdo, interface, proxy};

use crate::daemon::{Daemon, DaemonError};

pub const BUS_NAME: &str = "app.tawam.Desktop.Daemon";
pub const OBJECT_PATH: &str = "/app/tawam/Desktop/Daemon";

/// Everything a client shows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct State {
    /// This desktop's device ID, hex.
    pub id: String,
    /// "ABCD-EFGH-IJKL-MNOP", for the user to compare.
    pub short_id: String,
    pub name: String,
    /// UDP port phones connect to.
    pub port: u16,
    /// LAN addresses, best first, for typing into the phone.
    pub addresses: Vec<String>,
    pub devices: Vec<Device>,
    pub pairing: Pairing,
    /// Replies to ask the user for: Reply pressed on a phone's notification
    /// where the desktop has no inline reply. Answer with `SendReply` or
    /// `CancelReply`.
    pub replies: Vec<ReplyRequest>,
    /// Screen mirroring (`StartMirror`): the session running, or the last one.
    pub mirror: Mirror,
    /// The phone as a webcam (`StartCamera`), the same way.
    pub camera: Mirror,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Mirror {
    /// The phone's device ID; empty if there's been no session.
    pub device: String,
    /// "asking" (the phone asks its user), "running" or "stopped".
    pub state: String,
    /// Why it stopped, in words.
    pub detail: String,
    /// The picture's size when it started.
    pub width: u32,
    pub height: u32,
    /// Whether the phone takes input (`MirrorPointer` and the rest): "" it
    /// doesn't say, "off" turned off on the phone, "not-enabled" its Android
    /// accessibility service is off, "ready".
    pub control: String,
    /// The phone's backlight is at its lowest (`MirrorDim`).
    pub dimmed: bool,
    /// Screen sessions: whether the phone sends its sound (`MirrorSoundPipe`):
    /// "" it doesn't say, "off" turned off on the phone, "not-allowed" its
    /// user didn't give Android's permission, "unsupported" too old an
    /// Android, "failed", "on".
    pub sound: String,
    /// Screen sessions: being saved to a file (`StartMirrorRecording`).
    pub recording: bool,
    /// Camera sessions: the camera sending, "back" or "front" ("" until the
    /// phone says).
    pub facing: String,
    /// Camera sessions: the phone has another camera (`CameraFacing`).
    pub can_switch: bool,
    /// Camera sessions: degrees (0, 90, 180, 270) to turn the picture
    /// clockwise so it's upright.
    pub rotation: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ReplyRequest {
    pub id: String,
    /// The phone's name.
    pub phone: String,
    /// The notification's app, title and text.
    pub app: String,
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Device {
    pub id: String,
    pub short_id: String,
    pub name: String,
    /// "android", "linux", ...
    pub platform: String,
    /// False until the user confirms a newly paired phone; it gets no data until then.
    pub confirmed: bool,
    pub connected: bool,
    /// Unix time (seconds) it was last connected: now while connected, 0 if
    /// not seen since tawamd started.
    pub last_seen: u64,
    /// Battery percent while connected; -1 if it hasn't said.
    pub battery: i32,
    /// Whether the battery is charging.
    pub charging: bool,
    pub controls: PhoneControls,
}

/// A phone's controls (`SetPhoneControl`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PhoneControls {
    /// False while it's away, or if its user turned them off.
    pub available: bool,
    /// "normal", "vibrate" or "silent".
    pub ringer: String,
    /// Percent.
    pub media_volume: u32,
    pub torch_available: bool,
    pub torch: bool,
    /// Percent; -1 until Android lets Tawam set it.
    pub brightness: i32,
    /// Ringing to be found.
    pub ringing: bool,
}

/// Feature switches (`GetSettings`/`SetSettings`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Settings {
    /// Send what's copied on this desktop to phones.
    pub clipboard_send: bool,
    /// Put what's copied on a phone on this desktop's clipboard.
    pub clipboard_receive: bool,
    /// Read-only: whether tawamd can reach this desktop's clipboard (Wayland
    /// data-control or X11; ignored by `SetSettings`).
    pub clipboard_available: bool,
    /// Show phones' notifications here.
    pub notifications: bool,
    /// Read-only: whether there's a notification server to show them.
    pub notifications_available: bool,
    /// Read-only: whether it can take replies inline (KDE Plasma).
    pub notifications_reply: bool,
    /// Take files phones send (into `files_dir`).
    pub files_receive: bool,
    /// Read-only: where received files go (empty before files are served);
    /// changed with `PickFilesDir` and `ResetFilesDir`.
    pub files_dir: String,
    /// Read-only: whether `files_dir` is the default folder.
    pub files_dir_default: bool,
    /// "Send with Tawam" in file managers' right-click menus.
    pub file_menus: bool,
    /// Links phones send: "ask" (a notification with Open), "open" (right
    /// away) or "off".
    pub links: String,
    /// Turn Do Not Disturb on and off here when a phone does, and the other
    /// way round.
    pub dnd_mirror: bool,
    /// Read-only: whether Tawam can reach this desktop's Do Not Disturb (KDE
    /// Plasma, GNOME).
    pub dnd_available: bool,
    /// Show what this desktop plays on phones, to pause and skip from there.
    pub media_share: bool,
    /// Pause what's playing while a phone rings or is in a call (or turn it
    /// down, with `media_call_lower`).
    pub media_pause_calls: bool,
    /// Play again after the call what was paused for it.
    pub media_resume: bool,
    /// Turn what's playing down for calls instead of pausing it.
    pub media_call_lower: bool,
    /// How far, in percent of each stream's volume (5–90).
    pub media_call_volume: u8,
    /// Read-only: whether streams' volumes can be set here (`pactl` on
    /// Linux); without it, turning down falls back to pausing.
    pub media_call_lower_available: bool,
    /// Say when a phone's battery is low or full.
    pub battery_alerts: bool,
    /// Let phones lock this desktop and put it to sleep.
    pub power_control: bool,
}

/// A file transfer, either way (`GetTransfers`), newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Transfer {
    /// Hex transfer ID, for `CancelTransfer` and `ShowTransfer`.
    pub id: String,
    /// The phone's device ID.
    pub device: String,
    /// From the phone (true) or to it.
    pub incoming: bool,
    /// The first file's name.
    pub name: String,
    pub files: u32,
    /// Bytes done so far, of `total`.
    pub done: u64,
    pub total: u64,
    /// "active", "done", "cancelled", "refused" or "failed".
    pub state: String,
    /// Why it stopped, or how many files were skipped, in words; else empty.
    pub detail: String,
}

/// The pairing window, if open. `code` is for typing on the phone; `link` is
/// the QR payload.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Pairing {
    pub open: bool,
    pub code: String,
    pub link: String,
    /// Unix time (seconds) when the window closes.
    pub expires_at: u64,
}

struct DaemonInterface {
    daemon: Arc<Daemon>,
}

#[interface(name = "app.tawam.Desktop.Daemon")]
impl DaemonInterface {
    async fn get_state(&self) -> State {
        self.daemon.state()
    }

    /// What a connected phone can do; empty while it's away. Apart from
    /// `GetState`, whose signature must stay: after an update the window can
    /// meet a tawamd from before it.
    async fn get_capabilities(&self, id: &str) -> fdo::Result<Vec<String>> {
        self.daemon.capabilities(id).map_err(to_fdo)
    }

    /// Opens a 2-minute window for one phone to pair.
    async fn start_pairing(&self) -> fdo::Result<Pairing> {
        self.daemon.start_pairing().map_err(to_fdo)
    }

    async fn cancel_pairing(&self) {
        self.daemon.cancel_pairing();
    }

    /// Lets a newly paired phone exchange data.
    async fn confirm(&self, id: &str) -> fdo::Result<()> {
        self.daemon.confirm(id).map_err(to_fdo)
    }

    /// Gives a phone the name the user chose.
    async fn rename(&self, id: &str, name: &str) -> fdo::Result<()> {
        self.daemon.rename(id, name).map_err(to_fdo)
    }

    /// Unpairs a phone, or rejects one waiting for confirmation.
    async fn unpair(&self, id: &str) -> fdo::Result<()> {
        self.daemon.unpair(id).map_err(to_fdo)
    }

    /// Recent connection events, one per line, for bug reports. IDs and event
    /// kinds only, never contents.
    async fn get_log(&self) -> String {
        self.daemon.export_log()
    }

    async fn get_settings(&self) -> Settings {
        let s = self.daemon.settings();
        let (notifications_available, notifications_reply) = self.daemon.notifications_available();
        Settings {
            clipboard_send: s.clipboard_send,
            clipboard_receive: s.clipboard_receive,
            clipboard_available: self.daemon.clipboard_available(),
            notifications: s.notifications,
            notifications_available,
            notifications_reply,
            files_receive: s.files_receive,
            files_dir: self
                .daemon
                .receive_dir()
                .map(|d| d.display().to_string())
                .unwrap_or_default(),
            files_dir_default: s.files_dir.is_none(),
            file_menus: s.file_menus,
            links: s.links.as_str().into(),
            dnd_mirror: s.dnd_mirror,
            dnd_available: self.daemon.dnd_available(),
            media_share: s.media_share,
            media_pause_calls: s.media_pause_calls,
            media_resume: s.media_resume,
            media_call_lower: s.media_call_lower,
            media_call_volume: s.media_call_volume,
            media_call_lower_available: tokio::task::spawn_blocking(crate::volume::available)
                .await
                .unwrap_or(false),
            battery_alerts: s.battery_alerts,
            power_control: s.power_control,
        }
    }

    /// Saves the switches; `Changed` follows.
    async fn set_settings(&self, settings: Settings) -> fdo::Result<()> {
        let mut s = self.daemon.settings();
        let clipboard_changed = s.clipboard_send != settings.clipboard_send
            || s.clipboard_receive != settings.clipboard_receive;
        if clipboard_changed {
            s.clipboard_changed_ms = crate::daemon::unix_ms();
        }
        s.clipboard_send = settings.clipboard_send;
        s.clipboard_receive = settings.clipboard_receive;
        s.notifications = settings.notifications;
        s.files_receive = settings.files_receive;
        s.file_menus = settings.file_menus;
        s.dnd_mirror = settings.dnd_mirror;
        s.battery_alerts = settings.battery_alerts;
        s.power_control = settings.power_control;
        s.media_share = settings.media_share;
        s.media_pause_calls = settings.media_pause_calls;
        s.media_resume = settings.media_resume;
        s.media_call_lower = settings.media_call_lower;
        s.media_call_volume = settings.media_call_volume.clamp(
            tawam_core::media_control::MIN_CALL_VOLUME,
            tawam_core::media_control::MAX_CALL_VOLUME,
        );
        s.links = LinkPolicy::parse(&settings.links)
            .ok_or_else(|| fdo::Error::InvalidArgs("links is ask, open or off".into()))?;
        self.daemon.set_settings(s).map_err(to_fdo)?;
        self.daemon.send_power_info(None);
        if clipboard_changed {
            self.daemon.send_clipboard_settings(None);
        }
        Ok(())
    }

    /// Sends files and folders (absolute paths) to a phone. Returns the new
    /// transfers' IDs; if the phone is away they start when it's back.
    async fn send_files(&self, id: &str, paths: Vec<String>) -> fdo::Result<Vec<String>> {
        let paths = paths.into_iter().map(std::path::PathBuf::from).collect();
        self.daemon.send_files(id, paths).await.map_err(to_fdo)
    }

    /// `SendFiles`, saying so in a notification ("Sending to", or that the
    /// phone isn't connected; later "Sent to"). For senders with no window
    /// of their own, such as file managers' "Send with Tawam".
    async fn send_files_with_notice(
        &self,
        id: &str,
        paths: Vec<String>,
    ) -> fdo::Result<Vec<String>> {
        let paths = paths.into_iter().map(std::path::PathBuf::from).collect();
        self.daemon
            .send_files_noted(id, paths)
            .await
            .map_err(to_fdo)
    }

    /// Asks the user to pick files with the desktop's file chooser, then
    /// sends them to the phone. Returns at once.
    async fn pick_and_send(&self, id: &str) -> fdo::Result<()> {
        self.daemon.pick_and_send(id).map_err(to_fdo)
    }

    /// Asks the user to pick the folder received files go to, with the
    /// desktop's file chooser. Returns at once; `Changed` follows a choice.
    async fn pick_files_dir(&self) -> fdo::Result<()> {
        self.daemon.pick_files_dir().map_err(to_fdo)
    }

    /// Received files go to the default folder again.
    async fn reset_files_dir(&self) -> fdo::Result<()> {
        self.daemon.set_files_dir(None).map_err(to_fdo)
    }

    /// Sends a link (http, https or mailto) or a number to call (`tel:`, or
    /// the number as written) to a phone, which shows it to tap. If the
    /// phone is away it goes when it's back.
    async fn send_link(&self, id: &str, url: &str) -> fdo::Result<()> {
        self.daemon.send_link(id, url).map_err(to_fdo)
    }

    /// A number clicked on this desktop (the tel: handler, `tawam
    /// tel:NUMBER`): sent to the only phone with a notification, or the call
    /// window opens to ask which phone.
    async fn call(&self, number: &str) -> fdo::Result<()> {
        self.daemon.call(number).map_err(to_fdo)
    }

    /// Asks a connected phone to ring or sets one of its controls: `control`
    /// "ring", "ringer", "media-volume", "torch" or "brightness", and `value`
    /// a percent, 0 or 1 for off or on, or a `RingerMode`.
    async fn set_phone_control(&self, id: &str, control: &str, value: u32) -> fdo::Result<()> {
        self.daemon
            .set_phone_control(id, control, value)
            .map_err(to_fdo)
    }

    /// Sends what's on this desktop's clipboard to a connected phone now,
    /// even with sending copies turned off.
    async fn send_clipboard(&self, id: &str) -> fdo::Result<()> {
        self.daemon.send_clipboard(id).map_err(to_fdo)
    }

    /// Sends the text asked for by one of `State.replies`; empty text sends nothing.
    async fn send_reply(&self, id: &str, text: String) -> fdo::Result<()> {
        self.daemon.send_reply(id, text).map_err(to_fdo)
    }

    /// The user closed the reply without sending.
    async fn cancel_reply(&self, id: &str) -> fdo::Result<()> {
        self.daemon.cancel_reply(id).map_err(to_fdo)
    }

    /// Opens the mirror window for phone `id`.
    async fn open_mirror(&self, id: &str) -> fdo::Result<()> {
        self.daemon.open_mirror(id).map_err(to_fdo)
    }

    /// Asks phone `id` to show its screen (it asks its user). Returns a pipe
    /// with the video as an H.264 byte stream (Annex B); it ends when the
    /// session does. Follow `State.mirror` for how it goes.
    async fn start_mirror(&self, id: &str) -> fdo::Result<MediaPipe> {
        self.daemon.start_mirror(id).map(media_pipe).map_err(to_fdo)
    }

    /// A pipe with the running screen session's sound, as AAC with ADTS
    /// headers, from when the phone sends it; it ends when the session does.
    /// Asking again replaces it.
    async fn mirror_sound_pipe(&self) -> fdo::Result<MediaPipe> {
        self.daemon
            .mirror_sound_pipe()
            .map(media_pipe)
            .map_err(to_fdo)
    }

    /// Starts saving the running screen session to an MP4 in the folder for
    /// received files; `stamp` is the date and time for its name.
    async fn start_mirror_recording(&self, stamp: &str) -> fdo::Result<()> {
        self.daemon.start_mirror_recording(stamp).map_err(to_fdo)
    }

    /// How the screen's video arrives: frames and kilobits in the last second,
    /// and how many milliseconds later than the quickest frames the latest
    /// came. Zeros while none runs.
    async fn mirror_stats(&self) -> (u32, u32, u32) {
        let reading = self.daemon.mirror_stats();
        (reading.fps, reading.kbps, reading.late_ms)
    }

    /// Stops saving it; the file, or empty if nothing went in.
    async fn stop_mirror_recording(&self) -> fdo::Result<String> {
        self.daemon.stop_mirror_recording().map_err(to_fdo)
    }

    async fn stop_mirror(&self) {
        self.daemon.stop_mirror();
    }

    /// Opens the camera window for phone `id`.
    async fn open_camera(&self, id: &str) -> fdo::Result<()> {
        self.daemon.open_camera(id).map_err(to_fdo)
    }

    /// Asks phone `id` to send its camera, `facing` "back", "front" or ""
    /// (the phone's choice); it asks its user. Returns a pipe with the video
    /// as for `StartMirror`. Follow `State.camera` for how it goes.
    async fn start_camera(&self, id: &str, facing: &str) -> fdo::Result<MediaPipe> {
        let facing = crate::daemon::parse_facing(facing).map_err(to_fdo)?;
        self.daemon
            .start_camera(id, facing)
            .map(media_pipe)
            .map_err(to_fdo)
    }

    async fn stop_camera(&self) {
        self.daemon.stop_camera();
    }

    /// Switches the running camera session to camera `facing`, "back" or
    /// "front". `State.camera.facing` follows.
    async fn camera_facing(&self, facing: &str) -> fdo::Result<()> {
        let facing = crate::daemon::parse_facing(facing).map_err(to_fdo)?;
        self.daemon.camera_facing(facing);
        Ok(())
    }

    /// A finger on the mirrored screen: `action` "down", "move", "up" or
    /// "cancel" at (`x`, `y`), fractions (0..1) of the picture. Ignored unless
    /// `State.mirror.control` is "ready"; so are the other inputs.
    async fn mirror_pointer(&self, action: &str, x: f64, y: f64) -> fdo::Result<()> {
        let action = match action {
            "down" => v1::PointerAction::Down,
            "move" => v1::PointerAction::Move,
            "up" => v1::PointerAction::Up,
            "cancel" => v1::PointerAction::Cancel,
            _ => {
                return Err(fdo::Error::InvalidArgs(format!(
                    "no pointer action {action}"
                )));
            }
        };
        let mut pointer = v1::PointerEvent {
            x: x as f32,
            y: y as f32,
            ..Default::default()
        };
        pointer.set_action(action);
        self.daemon
            .mirror_input(v1::media_input::Event::Pointer(pointer));
        Ok(())
    }

    /// The mouse wheel at (`x`, `y`): `dx`, `dy` in notches, positive = right, down.
    async fn mirror_scroll(&self, x: f64, y: f64, dx: f64, dy: f64) {
        self.daemon
            .mirror_input(v1::media_input::Event::Scroll(v1::ScrollEvent {
                x: x as f32,
                y: y as f32,
                dx: dx as f32,
                dy: dy as f32,
            }));
    }

    /// One of the phone's buttons: "back", "home", "recents", "notifications"
    /// or "quick-settings".
    async fn mirror_button(&self, name: &str) -> fdo::Result<()> {
        let button = match name {
            "back" => v1::InputButton::Back,
            "home" => v1::InputButton::Home,
            "recents" => v1::InputButton::Recents,
            "notifications" => v1::InputButton::Notifications,
            "quick-settings" => v1::InputButton::QuickSettings,
            _ => return Err(fdo::Error::InvalidArgs(format!("no button {name}"))),
        };
        self.daemon
            .mirror_input(v1::media_input::Event::Button(button as i32));
        Ok(())
    }

    /// Text typed into the phone's focused field.
    async fn mirror_text(&self, text: &str) {
        self.daemon
            .mirror_input(v1::media_input::Event::Text(text.into()));
    }

    /// Turns the phone's backlight to its lowest, or back; what's mirrored
    /// doesn't change. `State.mirror.dimmed` follows.
    async fn mirror_dim(&self, on: bool) {
        self.daemon.mirror_input(v1::media_input::Event::Dim(on));
    }

    /// An editing key: "enter", "backspace", "delete", "left" or "right".
    async fn mirror_key(&self, name: &str) -> fdo::Result<()> {
        let key = match name {
            "enter" => v1::InputKey::Enter,
            "backspace" => v1::InputKey::Backspace,
            "delete" => v1::InputKey::Delete,
            "left" => v1::InputKey::Left,
            "right" => v1::InputKey::Right,
            _ => return Err(fdo::Error::InvalidArgs(format!("no key {name}"))),
        };
        self.daemon
            .mirror_input(v1::media_input::Event::Key(key as i32));
        Ok(())
    }

    async fn get_transfers(&self) -> Vec<Transfer> {
        self.daemon.transfers()
    }

    async fn cancel_transfer(&self, id: &str) -> fdo::Result<()> {
        self.daemon.cancel_transfer(id).map_err(to_fdo)
    }

    /// Shows a received transfer's files in the file manager.
    async fn show_transfer(&self, id: &str) -> fdo::Result<()> {
        self.daemon.show_transfer(id).await.map_err(to_fdo)
    }

    /// Transfers started, moved on or ended: call `GetTransfers`.
    #[zbus(signal)]
    async fn transfers_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// The state or settings changed: call `GetState` / `GetSettings`.
    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// A phone just paired and waits for confirmation (e.g. to show a notification).
    #[zbus(signal)]
    async fn device_paired(emitter: &SignalEmitter<'_>, device: &Device) -> zbus::Result<()>;
}

/// What `StartMirror` and `StartCamera` hand the window: the pipe's read end,
/// as a file descriptor; on Windows, whose connection can't pass one, the
/// name of a pipe to open ([`crate::pipe`]).
#[cfg(unix)]
pub type MediaPipe = zbus::zvariant::OwnedFd;
#[cfg(windows)]
pub type MediaPipe = String;

#[cfg(unix)]
fn media_pipe(pipe: crate::daemon::PipeEnd) -> MediaPipe {
    std::os::fd::OwnedFd::from(pipe).into()
}

#[cfg(windows)]
fn media_pipe(pipe: crate::daemon::PipeEnd) -> MediaPipe {
    pipe
}

fn to_fdo(e: DaemonError) -> fdo::Error {
    match e {
        DaemonError::BadDeviceId => fdo::Error::InvalidArgs(e.to_string()),
        DaemonError::Failed(_) => fdo::Error::Failed(e.to_string()),
    }
}

/// Client side of the interface.
#[proxy(
    interface = "app.tawam.Desktop.Daemon",
    default_service = "app.tawam.Desktop.Daemon",
    default_path = "/app/tawam/Desktop/Daemon"
)]
pub trait Tawam {
    fn get_state(&self) -> zbus::Result<State>;
    fn get_capabilities(&self, id: &str) -> zbus::Result<Vec<String>>;
    fn start_pairing(&self) -> zbus::Result<Pairing>;
    fn cancel_pairing(&self) -> zbus::Result<()>;
    fn confirm(&self, id: &str) -> zbus::Result<()>;
    fn rename(&self, id: &str, name: &str) -> zbus::Result<()>;
    fn unpair(&self, id: &str) -> zbus::Result<()>;
    fn get_log(&self) -> zbus::Result<String>;
    fn get_settings(&self) -> zbus::Result<Settings>;
    fn set_settings(&self, settings: &Settings) -> zbus::Result<()>;
    fn send_files(&self, id: &str, paths: &[String]) -> zbus::Result<Vec<String>>;
    fn send_files_with_notice(&self, id: &str, paths: &[String]) -> zbus::Result<Vec<String>>;
    fn pick_and_send(&self, id: &str) -> zbus::Result<()>;

    fn pick_files_dir(&self) -> zbus::Result<()>;

    fn reset_files_dir(&self) -> zbus::Result<()>;
    fn send_link(&self, id: &str, url: &str) -> zbus::Result<()>;
    fn send_clipboard(&self, id: &str) -> zbus::Result<()>;
    fn call(&self, number: &str) -> zbus::Result<()>;
    fn set_phone_control(&self, id: &str, control: &str, value: u32) -> zbus::Result<()>;
    fn get_transfers(&self) -> zbus::Result<Vec<Transfer>>;
    fn cancel_transfer(&self, id: &str) -> zbus::Result<()>;
    fn send_reply(&self, id: &str, text: &str) -> zbus::Result<()>;
    fn cancel_reply(&self, id: &str) -> zbus::Result<()>;
    fn show_transfer(&self, id: &str) -> zbus::Result<()>;
    fn open_mirror(&self, id: &str) -> zbus::Result<()>;
    fn start_mirror(&self, id: &str) -> zbus::Result<MediaPipe>;
    fn mirror_sound_pipe(&self) -> zbus::Result<MediaPipe>;
    fn stop_mirror(&self) -> zbus::Result<()>;
    fn start_mirror_recording(&self, stamp: &str) -> zbus::Result<()>;
    fn stop_mirror_recording(&self) -> zbus::Result<String>;
    fn mirror_stats(&self) -> zbus::Result<(u32, u32, u32)>;
    fn open_camera(&self, id: &str) -> zbus::Result<()>;
    fn start_camera(&self, id: &str, facing: &str) -> zbus::Result<MediaPipe>;
    fn stop_camera(&self) -> zbus::Result<()>;
    fn camera_facing(&self, facing: &str) -> zbus::Result<()>;
    fn mirror_pointer(&self, action: &str, x: f64, y: f64) -> zbus::Result<()>;
    fn mirror_scroll(&self, x: f64, y: f64, dx: f64, dy: f64) -> zbus::Result<()>;
    fn mirror_button(&self, name: &str) -> zbus::Result<()>;
    fn mirror_text(&self, text: &str) -> zbus::Result<()>;
    fn mirror_key(&self, name: &str) -> zbus::Result<()>;
    fn mirror_dim(&self, on: bool) -> zbus::Result<()>;

    #[zbus(signal)]
    fn transfers_changed(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn changed(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn device_paired(&self, device: Device) -> zbus::Result<()>;
}

/// Exports the daemon at [`OBJECT_PATH`] and forwards its changes as signals.
/// Claiming [`BUS_NAME`] is the caller's job.
pub async fn serve(daemon: Arc<Daemon>, connection: &Connection) -> zbus::Result<()> {
    let server = connection.object_server();
    server
        .at(
            OBJECT_PATH,
            DaemonInterface {
                daemon: daemon.clone(),
            },
        )
        .await?;
    forward_signals(daemon, connection).await.map(drop)
}

/// Serves `daemon` on a connection still being built (Windows and macOS: one
/// per client), so a call that comes in as soon as it's up already finds the
/// object; zbus drops calls to objects not there yet, unanswered. Then
/// [`forward_signals`] once it's built.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn serve_on(
    builder: zbus::conn::Builder<'_>,
    daemon: Arc<Daemon>,
) -> zbus::Result<zbus::conn::Builder<'_>> {
    builder.serve_at(OBJECT_PATH, DaemonInterface { daemon })
}

/// Sends signals to one client (Windows and macOS) until it goes.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) async fn serve_client(daemon: Arc<Daemon>, connection: &Connection) -> zbus::Result<()> {
    use futures_util::StreamExt;

    let signals = forward_signals(daemon, connection).await?;
    // The stream ends when the client goes; until then it only watches.
    let mut messages = zbus::MessageStream::from(connection);
    while let Some(Ok(_)) = messages.next().await {}
    for task in signals {
        task.abort();
    }
    Ok(())
}

/// Sends `Changed`, `TransfersChanged` and `DevicePaired` on `connection`,
/// where the interface is served. Returns the tasks that do: each holds the
/// connection open until its next signal fails, so abort them once a client
/// goes.
async fn forward_signals(
    daemon: Arc<Daemon>,
    connection: &Connection,
) -> zbus::Result<[tokio::task::AbortHandle; 3]> {
    let server = connection.object_server();
    let iface = server.interface::<_, DaemonInterface>(OBJECT_PATH).await?;

    // Each ends when its connection does: on Windows and macOS there's one
    // per client (`ipc`), and clients come and go.
    let emitter = iface.signal_emitter().clone();
    let mut changes = daemon.subscribe();
    let state = tokio::spawn(async move {
        while changes.changed().await.is_ok() {
            if DaemonInterface::changed(&emitter).await.is_err() {
                break;
            }
        }
    });

    let emitter = iface.signal_emitter().clone();
    let mut transfers = daemon.subscribe_transfers();
    let transferring = tokio::spawn(async move {
        while transfers.changed().await.is_ok() {
            if DaemonInterface::transfers_changed(&emitter).await.is_err() {
                break;
            }
        }
    });

    let emitter = iface.signal_emitter().clone();
    let mut paired = daemon.subscribe_paired();
    let pairing = tokio::spawn(async move {
        while paired.changed().await.is_ok() {
            let device = paired.borrow_and_update().clone();
            if let Some(device) = device
                && DaemonInterface::device_paired(&emitter, &device)
                    .await
                    .is_err()
            {
                break;
            }
        }
    });
    Ok([
        state.abort_handle(),
        transferring.abort_handle(),
        pairing.abort_handle(),
    ])
}
