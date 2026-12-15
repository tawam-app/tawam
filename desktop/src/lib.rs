//! Tawam on the desktop. `tawamd` (src/main.rs) owns the connection for the
//! whole login session and exposes it on D-Bus ([`dbus`]); the Flutter window
//! and other tools are its clients. On Linux that's the session bus; on
//! Windows, which has none, a private loopback connection per client
//! ([`ipc`]).
//!
//! The daemon itself ([`daemon`]) is the same on both; what differs is behind
//! the platform modules: the clipboard, notifications, files, links, the tray,
//! the file managers' menus, the media players, Do Not Disturb and where the
//! device key is kept ([`keyring`]). Windows' own are in `src/windows/`.

#[cfg(not(windows))]
pub mod background;
pub mod clipboard;
pub mod daemon;
pub mod dbus;
#[cfg_attr(windows, path = "windows/dnd.rs")]
pub mod dnd;
#[cfg_attr(windows, path = "windows/filemenu.rs")]
pub mod filemenu;
pub mod files;
#[cfg(windows)]
#[path = "windows/ipc.rs"]
pub mod ipc;
#[cfg_attr(windows, path = "windows/keyring.rs")]
pub mod keyring;
pub mod links;
#[cfg_attr(windows, path = "windows/media.rs")]
pub mod mpris;
pub mod notifications;
#[cfg(windows)]
#[path = "windows/pipe.rs"]
pub mod pipe;
pub mod power;
#[cfg_attr(windows, path = "windows/tray.rs")]
pub mod tray;
#[cfg_attr(windows, path = "windows/volume.rs")]
pub mod volume;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod win;

use std::path::PathBuf;

/// Where `tawamd` keeps its identity and paired devices:
/// `$XDG_DATA_HOME/tawam`, else `~/.local/share/tawam`.
#[cfg(not(windows))]
pub fn default_state_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("tawam"))
}

/// Where `tawamd` keeps its identity and paired devices: `%LOCALAPPDATA%\Tawam`,
/// which only this user can read.
#[cfg(windows)]
pub fn default_state_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(base).join("Tawam"))
}

/// The name phones show for this desktop: the pretty hostname if set
/// (`hostnamectl set-hostname --pretty`), else the hostname.
#[cfg(not(windows))]
pub fn device_name() -> String {
    let pretty = std::fs::read_to_string("/etc/machine-info")
        .ok()
        .and_then(|info| {
            info.lines()
                .find_map(|l| l.strip_prefix("PRETTY_HOSTNAME="))
                .map(|v| v.trim().trim_matches('"').to_string())
        })
        .filter(|v| !v.is_empty());
    pretty
        .or_else(|| {
            std::fs::read_to_string("/proc/sys/kernel/hostname")
                .ok()
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty())
        })
        .unwrap_or_else(|| "Linux desktop".into())
}

/// The name phones show for this desktop: the computer's name.
#[cfg(windows)]
pub fn device_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Windows PC".into())
}
