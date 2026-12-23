//! Locking and sleeping this desktop for a phone, and which network cards a
//! magic packet could wake it through (`tawam_core::power` has the rules).

#[cfg(not(target_os = "macos"))]
use std::process::{Command, Stdio};

use zbus::Connection;

/// Runs a program quietly; whether it worked.
#[cfg(not(target_os = "macos"))]
async fn run(program: &'static str, args: &'static [&'static str]) -> bool {
    tokio::task::spawn_blocking(move || {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command.status().is_ok_and(|s| s.success())
    })
    .await
    .unwrap_or(false)
}

/// Locks the screen; whether that worked.
#[cfg(windows)]
pub async fn lock(_bus: Option<&Connection>) -> bool {
    run("rundll32.exe", &["user32.dll,LockWorkStation"]).await
}

/// Locks the screen; whether that worked.
#[cfg(target_os = "macos")]
pub async fn lock(_bus: Option<&Connection>) -> bool {
    tokio::task::spawn_blocking(crate::macos::power::lock)
        .await
        .unwrap_or(false)
}

/// Locks the screen; whether that worked. The desktop's own screen saver
/// first: `loginctl` can't tell which session a systemd user unit is in.
#[cfg(target_os = "linux")]
pub async fn lock(bus: Option<&Connection>) -> bool {
    if let Some(bus) = bus {
        for (service, path) in [
            ("org.freedesktop.ScreenSaver", "/ScreenSaver"),
            ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
        ] {
            let called = bus
                .call_method(Some(service), path, Some(service), "Lock", &())
                .await;
            if called.is_ok() {
                return true;
            }
        }
    }
    run("loginctl", &["lock-session"]).await
}

/// Puts the desktop to sleep; whether that worked. Asleep, not hibernating:
/// .NET's call says which, where `rundll32 powrprof.dll` hibernates if it can.
#[cfg(windows)]
pub async fn sleep() -> bool {
    run(
        "powershell.exe",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; \
             if (-not [System.Windows.Forms.Application]::SetSuspendState('Suspend', $false, $false)) { exit 1 }",
        ],
    )
    .await
}

/// Puts the desktop to sleep; whether that worked.
#[cfg(target_os = "macos")]
pub async fn sleep() -> bool {
    tokio::task::spawn_blocking(crate::macos::power::sleep)
        .await
        .unwrap_or(false)
}

/// Puts the desktop to sleep; whether that worked.
#[cfg(target_os = "linux")]
pub async fn sleep() -> bool {
    run("systemctl", &["suspend"]).await
}

/// This desktop's network cards' addresses.
#[cfg(windows)]
pub async fn mac_addresses() -> Vec<String> {
    tokio::task::spawn_blocking(|| {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        Command::new("getmac.exe")
            .args(["/fo", "csv", "/nh"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|out| macs_from_getmac(&String::from_utf8_lossy(&out.stdout)))
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

/// This desktop's network cards' addresses.
#[cfg(target_os = "macos")]
pub async fn mac_addresses() -> Vec<String> {
    tokio::task::spawn_blocking(crate::macos::power::mac_addresses)
        .await
        .unwrap_or_default()
}

/// This desktop's network cards' addresses: those with a device behind them,
/// which leaves out loopback, bridges, VPNs and containers.
#[cfg(target_os = "linux")]
pub async fn mac_addresses() -> Vec<String> {
    tokio::task::spawn_blocking(|| {
        let Ok(cards) = std::fs::read_dir("/sys/class/net") else {
            return Vec::new();
        };
        cards
            .flatten()
            .filter(|card| card.path().join("device").exists())
            .filter_map(|card| std::fs::read_to_string(card.path().join("address")).ok())
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// `getmac /fo csv /nh`: `"AA-BB-CC-DD-EE-FF","\Device\Tcpip_{...}"`, a line
/// each.
#[cfg_attr(not(windows), allow(dead_code))]
fn macs_from_getmac(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| line.split(',').next())
        .map(|field| field.trim().trim_matches('"').to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_getmac() {
        let output = "\"AA-BB-CC-DD-EE-FF\",\"\\Device\\Tcpip_{1}\"\r\n\
                      \"02-00-00-00-00-01\",\"Media disconnected\"\r\n";
        assert_eq!(
            macs_from_getmac(output),
            ["AA-BB-CC-DD-EE-FF", "02-00-00-00-00-01"]
        );
    }
}
