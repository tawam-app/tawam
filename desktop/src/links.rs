//! Opening links from phones with the desktop's default browser or mail app:
//! through the OpenURI portal (the way that also works inside Flatpak), else
//! `xdg-open`; on Windows, the shell; on macOS, NSWorkspace. Which links may
//! be opened, and when, is `tawam_core::links`.

#[cfg(target_os = "linux")]
use std::collections::HashMap;

use zbus::Connection;
#[cfg(target_os = "linux")]
use zbus::proxy;
#[cfg(target_os = "linux")]
use zbus::zvariant::{OwnedObjectPath, Value};

#[cfg(target_os = "linux")]
#[proxy(
    interface = "org.freedesktop.portal.OpenURI",
    default_service = "org.freedesktop.portal.Desktop",
    default_path = "/org/freedesktop/portal/desktop"
)]
trait OpenUri {
    #[zbus(name = "OpenURI")]
    fn open_uri(
        &self,
        parent_window: &str,
        uri: &str,
        options: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;
}

/// Opens `url` (already checked by `tawam_core::links::check`).
#[cfg(windows)]
pub async fn open(_bus: Option<&Connection>, url: &str) {
    crate::win::files::shell_open(url);
}

/// Opens `url` (already checked by `tawam_core::links::check`).
#[cfg(target_os = "macos")]
pub async fn open(_bus: Option<&Connection>, url: &str) {
    crate::macos::files::open_url(url);
}

/// Opens `url` (already checked by `tawam_core::links::check`).
#[cfg(target_os = "linux")]
pub async fn open(bus: Option<&Connection>, url: &str) {
    if let Some(bus) = bus
        && let Ok(portal) = OpenUriProxy::new(bus).await
        && portal.open_uri("", url, HashMap::new()).await.is_ok()
    {
        return;
    }
    if let Ok(mut child) = std::process::Command::new("xdg-open").arg(url).spawn() {
        // Reap it, so it doesn't linger as a zombie.
        std::thread::spawn(move || child.wait());
    }
}
