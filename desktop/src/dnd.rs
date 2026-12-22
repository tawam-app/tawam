//! This desktop's Do Not Disturb: read, watched and set, so it can mirror the
//! phone's (`tawam_core::dnd` has the rules).
//!
//! - KDE Plasma: the notification server's `Inhibited` property says whether
//!   DND is on (the user's or an app's), and `Inhibit` turns it on until we
//!   `UnInhibit` (or quit). Tawam can't turn off DND the user turned on.
//! - GNOME: the `show-banners` setting of `org.gnome.desktop.notifications`
//!   (off is DND), through `gsettings`. Not inside Flatpak: there
//!   `gsettings` reads and writes the sandbox's own copy of the setting.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Mutex;

use futures_util::StreamExt;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use zbus::zvariant::{OwnedValue, Value};
use zbus::{Connection, proxy};

use crate::notifications::DESKTOP_ENTRY;

#[proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Inhibit {
    fn inhibit(
        &self,
        desktop_entry: &str,
        reason: &str,
        hints: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<u32>;

    fn un_inhibit(&self, cookie: u32) -> zbus::Result<()>;
}

/// What `Daemon::mirror_dnd` says when there's none.
pub const MISSING: &str = "not on KDE Plasma or GNOME";

/// What `Daemon::mirror_dnd` says when there's none, inside Flatpak.
pub const MISSING_SANDBOXED: &str =
    "not on KDE Plasma (GNOME's setting can't be reached from Flatpak)";

/// Why there's no DND here.
pub fn missing() -> &'static str {
    if crate::background::sandboxed() {
        MISSING_SANDBOXED
    } else {
        MISSING
    }
}

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const GNOME_SCHEMA: &str = "org.gnome.desktop.notifications";
const GNOME_KEY: &str = "show-banners";

pub struct DesktopDnd {
    backend: Backend,
}

enum Backend {
    Plasma {
        bus: Connection,
        inhibit: InhibitProxy<'static>,
        /// Our inhibition, while we hold one.
        cookie: Mutex<Option<u32>>,
    },
    Gnome,
}

impl DesktopDnd {
    /// The desktop's DND, if Tawam knows how to reach it here.
    pub async fn detect(bus: Option<&Connection>) -> Option<Self> {
        let bus = bus?;
        if plasma_inhibited(bus).await.is_ok() {
            let inhibit = InhibitProxy::new(bus).await.ok()?;
            return Some(Self {
                backend: Backend::Plasma {
                    bus: bus.clone(),
                    inhibit,
                    cookie: Mutex::new(None),
                },
            });
        }
        if !crate::background::sandboxed() && gnome_dnd().await.is_some() {
            return Some(Self {
                backend: Backend::Gnome,
            });
        }
        None
    }

    /// For the log: which kind of DND this is.
    pub fn kind(&self) -> &'static str {
        match self.backend {
            Backend::Plasma { .. } => "KDE Plasma",
            Backend::Gnome => "GNOME",
        }
    }

    /// Whether DND is on now.
    pub async fn get(&self) -> Option<bool> {
        match &self.backend {
            Backend::Plasma { bus, .. } => plasma_inhibited(bus).await.ok(),
            Backend::Gnome => gnome_dnd().await,
        }
    }

    /// Calls `on_change` with each new reading until the desktop session ends.
    pub fn watch(&self, on_change: impl Fn(bool) + Send + 'static) {
        match &self.backend {
            Backend::Plasma { bus, .. } => {
                let bus = bus.clone();
                tokio::spawn(async move {
                    let Ok(props) = zbus::fdo::PropertiesProxy::builder(&bus)
                        .destination(NOTIFICATIONS)
                        .and_then(|b| b.path("/org/freedesktop/Notifications"))
                        .map(|b| b.cache_properties(zbus::proxy::CacheProperties::No))
                    else {
                        return;
                    };
                    let Ok(props) = props.build().await else {
                        return;
                    };
                    let Ok(mut changes) = props.receive_properties_changed().await else {
                        return;
                    };
                    while let Some(change) = changes.next().await {
                        let Ok(args) = change.args() else {
                            continue;
                        };
                        if args.interface_name() != NOTIFICATIONS {
                            continue;
                        }
                        let on = match args.changed_properties().get("Inhibited") {
                            Some(value) => bool::try_from(value).ok(),
                            // Announced without its value: ask.
                            None if args.invalidated_properties().contains(&"Inhibited") => {
                                plasma_inhibited(&bus).await.ok()
                            }
                            None => None,
                        };
                        if let Some(on) = on {
                            on_change(on);
                        }
                    }
                });
            }
            Backend::Gnome => {
                tokio::spawn(async move {
                    let Ok(mut monitor) = Command::new("gsettings")
                        .args(["monitor", GNOME_SCHEMA, GNOME_KEY])
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null())
                        .kill_on_drop(true)
                        .spawn()
                    else {
                        return;
                    };
                    let Some(stdout) = monitor.stdout.take() else {
                        return;
                    };
                    // "show-banners: false"
                    let mut lines = BufReader::new(stdout).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Some(banners) = line.rsplit(':').next().and_then(parse_bool) {
                            on_change(!banners);
                        }
                    }
                });
            }
        }
    }

    /// Turns DND on or off; `reason` is what Plasma shows for it ("Pixel is
    /// on Do Not Disturb").
    pub async fn set(&self, on: bool, reason: &str) -> Result<(), String> {
        match &self.backend {
            Backend::Plasma {
                inhibit, cookie, ..
            } => {
                let held = *cookie.lock().expect("lock");
                match (on, held) {
                    (true, None) => {
                        let new = inhibit
                            .inhibit(DESKTOP_ENTRY, reason, HashMap::new())
                            .await
                            .map_err(|e| e.to_string())?;
                        *cookie.lock().expect("lock") = Some(new);
                    }
                    (false, Some(old)) => {
                        cookie.lock().expect("lock").take();
                        inhibit.un_inhibit(old).await.map_err(|e| e.to_string())?;
                    }
                    _ => {}
                }
                Ok(())
            }
            Backend::Gnome => {
                let status = Command::new("gsettings")
                    .args([
                        "set",
                        GNOME_SCHEMA,
                        GNOME_KEY,
                        if on { "false" } else { "true" },
                    ])
                    .stderr(Stdio::null())
                    .status()
                    .await
                    .map_err(|e| format!("gsettings: {e}"))?;
                if status.success() {
                    Ok(())
                } else {
                    Err(format!("gsettings: {status}"))
                }
            }
        }
    }

    /// Drops the DND Tawam turned on, if it holds it (Plasma); for when the
    /// user stops mirroring. GNOME's switch is the user's as much as ours,
    /// so it stays as it is.
    pub fn release(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let held = match &self.backend {
            Backend::Plasma {
                inhibit, cookie, ..
            } => cookie
                .lock()
                .expect("lock")
                .take()
                .map(|c| (inhibit.clone(), c)),
            Backend::Gnome => None,
        };
        async move {
            if let Some((inhibit, cookie)) = held {
                let _ = inhibit.un_inhibit(cookie).await;
            }
        }
    }
}

async fn plasma_inhibited(bus: &Connection) -> zbus::Result<bool> {
    let props = zbus::fdo::PropertiesProxy::builder(bus)
        .destination(NOTIFICATIONS)?
        .path("/org/freedesktop/Notifications")?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await?;
    let value: OwnedValue = props
        .get(
            NOTIFICATIONS.try_into().expect("valid interface"),
            "Inhibited",
        )
        .await?;
    bool::try_from(value).map_err(zbus::Error::from)
}

/// GNOME's DND, if this is GNOME (or has its notification settings at least).
async fn gnome_dnd() -> Option<bool> {
    let output = Command::new("gsettings")
        .args(["get", GNOME_SCHEMA, GNOME_KEY])
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    if !output.status.success() || !gnome_session() {
        return None;
    }
    parse_bool(&String::from_utf8_lossy(&output.stdout)).map(|banners| !banners)
}

/// GNOME (or a desktop built on its shell): only there does `show-banners`
/// mean anything; elsewhere the schema may be installed but unused.
fn gnome_session() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| {
        d.split(':')
            .any(|d| matches!(d, "GNOME" | "GNOME-Classic" | "ubuntu" | "Unity" | "Pop"))
    })
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gsettings_output() {
        assert_eq!(parse_bool("false\n"), Some(false));
        assert_eq!(parse_bool(" true"), Some(true));
        assert_eq!(parse_bool("'x'"), None);
        let line = "show-banners: false";
        assert_eq!(line.rsplit(':').next().and_then(parse_bool), Some(false));
    }
}
