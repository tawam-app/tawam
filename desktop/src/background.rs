//! Running inside Flatpak: whether we are, and starting `tawamd` at login
//! through the Background portal (`org.freedesktop.portal.Background`), since
//! a sandboxed app can't write the XDG autostart entry or enable a systemd
//! unit itself. The portal has no way to ask whether autostart is on, so the
//! user's choice is kept in the state folder (`autostart`, present when on)
//! and asked for again each time `tawamd` starts, which also tells the
//! desktop (GNOME's "Background Apps") that running without a window is
//! wanted.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use futures_util::StreamExt;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, proxy};

/// Whether this process runs in a Flatpak sandbox.
pub fn sandboxed() -> bool {
    Path::new("/.flatpak-info").exists()
}

/// The file in the state folder that says autostart is wanted.
const WANTED: &str = "autostart";

/// What the portal shows the user when it asks.
const REASON: &str = "Keeps your phone connected while the Tawam window is closed";

#[proxy(
    interface = "org.freedesktop.portal.Background",
    default_service = "org.freedesktop.portal.Desktop",
    default_path = "/org/freedesktop/portal/desktop"
)]
trait Background {
    fn request_background(
        &self,
        parent_window: &str,
        options: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(
    interface = "org.freedesktop.portal.Request",
    default_service = "org.freedesktop.portal.Desktop"
)]
trait Request {
    #[zbus(signal)]
    fn response(&self, response: u32, results: HashMap<String, OwnedValue>) -> zbus::Result<()>;
}

/// What the portal answered.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    /// May run with no window open.
    pub background: bool,
    /// Starts at login.
    pub autostart: bool,
}

/// Whether the user asked for `tawamd` to start at login.
pub fn wanted(state: &Path) -> bool {
    state.join(WANTED).exists()
}

/// Remembers the user's choice.
pub fn set_wanted(state: &Path, on: bool) -> std::io::Result<()> {
    let file = state.join(WANTED);
    if on {
        std::fs::create_dir_all(state)?;
        std::fs::write(file, "")
    } else {
        match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Asks the portal to let `tawamd` run in the background and, if
/// `autostart`, to start it at login (`tawamd` in this app's sandbox); with
/// `autostart` false the portal removes the login entry. Waits for the
/// answer, which may follow a question to the user.
pub async fn request(bus: &Connection, autostart: bool) -> Result<Answer, String> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let token = format!("tawambg{}", NEXT.fetch_add(1, Ordering::Relaxed));
    // Listen before asking: the answer can come before the call returns.
    let sender = bus
        .unique_name()
        .map(|n| n.trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let expected = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let err = |e: zbus::Error| format!("Background portal: {e}");
    let request = RequestProxy::builder(bus)
        .path(expected)
        .map_err(err)?
        .build()
        .await
        .map_err(err)?;
    let mut responses = request.receive_response().await.map_err(err)?;

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("reason", Value::from(REASON));
    options.insert("autostart", Value::Bool(autostart));
    options.insert("commandline", Value::from(vec!["tawamd"]));
    options.insert("dbus-activatable", Value::Bool(false));
    let portal = BackgroundProxy::new(bus).await.map_err(err)?;
    let path = portal.request_background("", options).await.map_err(err)?;
    if path.as_str() != request.inner().path().as_str() {
        // An old portal that ignores handle_token.
        let request = RequestProxy::builder(bus)
            .path(path)
            .map_err(err)?
            .build()
            .await
            .map_err(err)?;
        responses = request.receive_response().await.map_err(err)?;
    }
    let response = responses
        .next()
        .await
        .ok_or("Background portal: no answer")?;
    let args = response.args().map_err(err)?;
    if args.response != 0 {
        return Ok(Answer {
            background: false,
            autostart: false,
        });
    }
    let flag = |key: &str| {
        args.results
            .get(key)
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false)
    };
    Ok(Answer {
        background: flag("background"),
        autostart: flag("autostart"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_the_choice() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("tawam");
        assert!(!wanted(&state));
        set_wanted(&state, true).unwrap();
        assert!(wanted(&state));
        set_wanted(&state, false).unwrap();
        assert!(!wanted(&state));
        // Off twice is fine.
        set_wanted(&state, false).unwrap();
    }
}
