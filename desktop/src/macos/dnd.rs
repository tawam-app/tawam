//! Do Not Disturb on macOS. Reading and setting Focus has no public API, so
//! [`DesktopDnd::detect`] finds none and mirroring stays off.

use zbus::Connection;

/// What `Daemon::mirror_dnd` says when there's none.
pub const MISSING: &str = "Do Not Disturb isn't available on macOS yet";

pub struct DesktopDnd;

impl DesktopDnd {
    /// Always `None`: Focus has no public API.
    pub async fn detect(_bus: Option<&Connection>) -> Option<Self> {
        None
    }

    pub fn kind(&self) -> &'static str {
        "macOS"
    }

    pub async fn get(&self) -> Option<bool> {
        None
    }

    pub fn watch(&self, _on_change: impl Fn(bool) + Send + 'static) {}

    pub async fn set(&self, _on: bool, _reason: &str) -> Result<(), String> {
        Err(MISSING.into())
    }

    // Same signature as Linux and Windows: the daemon `tokio::spawn`s it.
    #[allow(clippy::manual_async_fn)]
    pub fn release(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        async {}
    }
}
