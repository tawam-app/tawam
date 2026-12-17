//! The user's feature switches, one small JSON file per device (mode 0600).
//! Missing or unreadable means defaults; unknown fields are ignored, so an
//! older build reads a newer file.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::links::LinkPolicy;
use crate::notifications::sensitive_app;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Send what's copied on this device to the other one.
    pub clipboard_send: bool,
    /// Put what's copied on the other device on this one's clipboard.
    pub clipboard_receive: bool,
    /// Unix time (ms) the clipboard switches last changed, here or on the
    /// other device (`ClipboardSettings`); 0 never. The later change wins.
    pub clipboard_changed_ms: i64,
    /// Phone: send notifications to the desktop. Desktop: show the phone's.
    pub notifications: bool,
    /// Phone: apps whose notifications stay on the phone (package names).
    pub notification_blocked_apps: BTreeSet<String>,
    /// Phone: password managers, banks and the like
    /// ([`sensitive_app`]) the user turned on; the rest of those stay off.
    pub notification_allowed_apps: BTreeSet<String>,
    /// Phone: send notifications that look like one-time codes with their
    /// contents hidden.
    pub notification_hide_codes: bool,
    /// Turn Do Not Disturb on and off here when the other device does, and
    /// tell it when this one does.
    pub dnd_mirror: bool,
    /// Take files the other device sends (saved to the Tawam download folder).
    pub files_receive: bool,
    /// Desktop: "Send with Tawam" in file managers' right-click menus.
    pub file_menus: bool,
    /// Desktop: the folder the user chose for received files; `None` for
    /// the default (`Tawam` in the download folder).
    pub files_dir: Option<PathBuf>,
    /// What to do with links the other device sends. The phone only asks
    /// (a notification to tap) or ignores them.
    pub links: LinkPolicy,
    /// Phone: let the desktop ask to show this screen (the user still says
    /// yes each time).
    pub screen_mirror: bool,
    /// Phone: let the desktop's mirror window tap and type on this screen
    /// (also needs Android's accessibility service for it turned on).
    pub screen_control: bool,
    /// Phone: send what's playing along with the screen (Android 10+; Android
    /// asks for a permission the first time).
    pub screen_sound: bool,
    /// Phone: let the desktop ask to use this phone's camera as a webcam (the
    /// user still says yes each time).
    pub camera: bool,
    /// Show what's playing on this device on the other one, to be paused and
    /// skipped from there.
    pub media_share: bool,
    /// Desktop: pause what's playing while a phone rings or is in a call
    /// (or turn it down, with [`Self::media_call_lower`]).
    pub media_pause_calls: bool,
    /// Desktop: play again, after the call, what Tawam paused for it.
    pub media_resume: bool,
    /// Desktop: turn what's playing down for calls instead of pausing it.
    pub media_call_lower: bool,
    /// Desktop: how far, in percent of each stream's volume
    /// ([`crate::media_control::MIN_CALL_VOLUME`] to `MAX_CALL_VOLUME`).
    pub media_call_volume: u8,
    /// Desktop: say when a phone's battery is low or full.
    pub battery_alerts: bool,
    /// Phone: let the desktop ring this phone and set its ringer, media
    /// volume, flashlight and brightness.
    pub phone_controls: bool,
    /// Desktop: let phones lock this desktop and put it to sleep.
    pub power_control: bool,
    /// Phone: the paired desktop's network cards, to wake it.
    pub wake_macs: Vec<String>,
    /// Phone: the first-run steps (pair, permissions, battery) are done or
    /// were skipped.
    pub onboarded: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            clipboard_send: true,
            clipboard_receive: true,
            clipboard_changed_ms: 0,
            notifications: true,
            notification_blocked_apps: BTreeSet::new(),
            notification_allowed_apps: BTreeSet::new(),
            notification_hide_codes: true,
            dnd_mirror: true,
            files_receive: true,
            file_menus: true,
            files_dir: None,
            links: LinkPolicy::Ask,
            screen_mirror: true,
            screen_control: false,
            screen_sound: true,
            camera: true,
            media_share: true,
            media_pause_calls: true,
            media_resume: true,
            media_call_lower: false,
            media_call_volume: 20,
            battery_alerts: true,
            phone_controls: true,
            power_control: false,
            wake_macs: Vec::new(),
            onboarded: false,
        }
    }
}

impl Settings {
    /// Whether `package`'s notifications go to the desktop (the main switch
    /// aside): on unless turned off, and off for sensitive apps unless turned on.
    pub fn app_notifications(&self, package: &str) -> bool {
        if self.notification_blocked_apps.contains(package) {
            return false;
        }
        !sensitive_app(package) || self.notification_allowed_apps.contains(package)
    }

    pub fn set_app_notifications(&mut self, package: &str, enabled: bool) {
        if enabled {
            self.notification_blocked_apps.remove(package);
            if sensitive_app(package) {
                self.notification_allowed_apps.insert(package.to_string());
            }
        } else {
            self.notification_allowed_apps.remove(package);
            self.notification_blocked_apps.insert(package.to_string());
        }
    }
}

/// [`Settings`] kept in a file.
pub struct SettingsFile {
    path: PathBuf,
}

impl SettingsFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn load(&self) -> Settings {
        std::fs::read(&self.path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, settings: &Settings) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(settings).expect("settings serialize");
        fsutil::write_private(&self.path, &json)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_then_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile::new(dir.path().join("settings.json"));
        assert_eq!(file.load(), Settings::default());
        let off = Settings {
            clipboard_send: false,
            ..Settings::default()
        };
        file.save(&off).unwrap();
        assert_eq!(file.load(), off);
        let blocked = Settings {
            notification_blocked_apps: ["com.example.game".to_string()].into(),
            ..Settings::default()
        };
        file.save(&blocked).unwrap();
        assert_eq!(file.load(), blocked);
    }

    #[test]
    fn sensitive_apps_are_off_until_turned_on() {
        let mut s = Settings::default();
        assert!(s.app_notifications("com.example.chat"));
        assert!(!s.app_notifications("com.x8bit.bitwarden"));
        s.set_app_notifications("com.x8bit.bitwarden", true);
        s.set_app_notifications("com.example.chat", false);
        assert!(s.app_notifications("com.x8bit.bitwarden"));
        assert!(!s.app_notifications("com.example.chat"));
        s.set_app_notifications("com.x8bit.bitwarden", false);
        s.set_app_notifications("com.example.chat", true);
        assert!(!s.app_notifications("com.x8bit.bitwarden"));
        assert!(s.app_notifications("com.example.chat"));
    }

    #[test]
    fn damaged_or_partial_files_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, b"{\"clipboard_receive\": false, \"future\": 1}").unwrap();
        let settings = SettingsFile::new(&path).load();
        assert!(settings.clipboard_send && !settings.clipboard_receive);
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(SettingsFile::new(&path).load(), Settings::default());
    }
}
