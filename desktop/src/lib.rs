//! Tawam on the desktop. `tawamd` (src/main.rs) owns the connection for the
//! whole login session and exposes it on D-Bus ([`dbus`]); the Flutter window
//! and other tools are its clients. On Linux that's the session bus; on
//! Windows, which has none, a private loopback connection per client
//! ([`ipc`]); on macOS, peer-to-peer D-Bus on a private Unix socket ([`ipc`]).
//!
//! The daemon itself ([`daemon`]) is the same on all three; what differs is
//! behind the platform modules: the clipboard, notifications, files, links,
//! the tray, the file managers' menus, the media players, Do Not Disturb and
//! where the device key is kept ([`keyring`]). Windows' own are in
//! `src/windows/`, macOS' in `src/macos/`.

pub mod clipboard;
pub mod daemon;
pub mod dbus;
#[cfg_attr(windows, path = "windows/dnd.rs")]
#[cfg_attr(target_os = "macos", path = "macos/dnd.rs")]
pub mod dnd;
#[cfg_attr(windows, path = "windows/filemenu.rs")]
#[cfg_attr(target_os = "macos", path = "macos/filemenu.rs")]
pub mod filemenu;
pub mod files;
#[cfg(windows)]
#[path = "windows/ipc.rs"]
pub mod ipc;
#[cfg(target_os = "macos")]
#[path = "macos/ipc.rs"]
pub mod ipc;
#[cfg_attr(windows, path = "windows/keyring.rs")]
#[cfg_attr(target_os = "macos", path = "macos/keyring.rs")]
pub mod keyring;
pub mod links;
#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod macos;
/// AppKit on `tawamd`'s main thread, when this process is the embedded agent.
#[cfg(target_os = "macos")]
pub use macos::gui as macos_gui;
#[cfg_attr(windows, path = "windows/media.rs")]
#[cfg_attr(target_os = "macos", path = "macos/media.rs")]
pub mod mpris;
#[cfg_attr(target_os = "macos", path = "macos/notifications.rs")]
pub mod notifications;
#[cfg(windows)]
#[path = "windows/pipe.rs"]
pub mod pipe;
pub mod power;
#[cfg_attr(windows, path = "windows/tray.rs")]
#[cfg_attr(target_os = "macos", path = "macos/tray.rs")]
pub mod tray;
#[cfg_attr(windows, path = "windows/volume.rs")]
#[cfg_attr(target_os = "macos", path = "macos/volume.rs")]
pub mod volume;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod win;

use std::path::PathBuf;

/// Where `tawamd` keeps its identity and paired devices:
/// `$XDG_DATA_HOME/tawam`, else `~/.local/share/tawam`.
#[cfg(target_os = "linux")]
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

/// Where `tawamd` keeps its identity and paired devices:
/// `~/Library/Application Support/Tawam`, which only this user can read.
/// `TAWAM_STATE` overrides it, so a test run never touches the real folder.
#[cfg(target_os = "macos")]
pub fn default_state_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("TAWAM_STATE").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(home).join("Library/Application Support/Tawam"))
}

/// `open -a Tawam.app --args` for the `Tawam.app` that holds `exe` (the
/// nested helper or the window's own executable); `None` outside a bundle.
#[cfg(target_os = "macos")]
pub fn macos_app_command(exe: &std::path::Path) -> Option<Vec<String>> {
    let app = exe.ancestors().find(|a| {
        a.extension().is_some_and(|e| e == "app") && a.file_name().is_some_and(|n| n == "Tawam.app")
    })?;
    Some(vec![
        "open".into(),
        "-a".into(),
        app.display().to_string(),
        "--args".into(),
    ])
}

/// Adds `--state` (and `--port` unless it's `default_port`) to an
/// `open … --args` command, so the window it opens talks to this tawamd.
/// Other commands (`--app`) are left as given.
#[cfg(target_os = "macos")]
pub fn macos_app_with_state(
    mut app: Vec<String>,
    state: &std::path::Path,
    port: u16,
    default_port: u16,
) -> Vec<String> {
    if app.first().map(String::as_str) != Some("open")
        || app.last().map(String::as_str) != Some("--args")
    {
        return app;
    }
    app.push("--state".into());
    app.push(state.display().to_string());
    if port != default_port {
        app.push("--port".into());
        app.push(port.to_string());
    }
    app
}

/// `open` brings a running app forward and drops new arguments, so a small
/// window (`--send-link ID` and the like) needs a new instance: `open -n`.
#[cfg(target_os = "macos")]
pub fn macos_with_extras(mut command: Vec<String>, extra: &[&str]) -> Vec<String> {
    if !extra.is_empty() && command.first().map(String::as_str) == Some("open") {
        command.insert(1, "-n".into());
    }
    command.extend(extra.iter().map(|s| (*s).to_string()));
    command
}

#[cfg(all(test, target_os = "macos"))]
mod macos_app_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn finds_the_bundle_from_the_nested_helper() {
        let exe = Path::new(
            "/Applications/Tawam.app/Contents/Helpers/TawamDaemon.app/Contents/MacOS/tawamd",
        );
        assert_eq!(
            macos_app_command(exe).unwrap(),
            ["open", "-a", "/Applications/Tawam.app", "--args"]
        );
        assert!(macos_app_command(Path::new("/usr/local/bin/tawamd")).is_none());
    }

    #[test]
    fn passes_state_and_a_port_other_than_the_default() {
        let open = vec![
            "open".into(),
            "-a".into(),
            "/A/Tawam.app".into(),
            "--args".into(),
        ];
        let state = Path::new("/tmp/state");
        assert_eq!(
            macos_app_with_state(open.clone(), state, 47120, 47120),
            [
                "open",
                "-a",
                "/A/Tawam.app",
                "--args",
                "--state",
                "/tmp/state"
            ]
        );
        assert_eq!(
            macos_app_with_state(open, state, 47321, 47120)[6..],
            ["--port", "47321"]
        );
        let custom = vec!["my-tawam".to_string()];
        assert_eq!(macos_app_with_state(custom.clone(), state, 1, 2), custom);
    }

    #[test]
    fn small_windows_open_a_new_instance() {
        let open: Vec<String> = vec!["open".into(), "-a".into(), "T.app".into(), "--args".into()];
        assert_eq!(macos_with_extras(open.clone(), &[]), open);
        assert_eq!(
            macos_with_extras(open, &["--send-link", "ID"]),
            ["open", "-n", "-a", "T.app", "--args", "--send-link", "ID"]
        );
        assert_eq!(
            macos_with_extras(vec!["tawam".into()], &["--call", "X"]),
            ["tawam", "--call", "X"]
        );
    }
}

/// The name phones show for this desktop: the pretty hostname if set
/// (`hostnamectl set-hostname --pretty`), else the hostname.
#[cfg(target_os = "linux")]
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

/// The name phones show for this desktop: the computer name from System
/// Settings, else the hostname.
#[cfg(target_os = "macos")]
pub fn device_name() -> String {
    macos::computer_name().unwrap_or_else(|| "Mac".into())
}
