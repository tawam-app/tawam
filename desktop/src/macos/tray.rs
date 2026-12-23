//! The menu bar icon. It needs an AppKit run loop in a signed app bundle;
//! this daemon slice has none, so [`show`] reports that and returns `None`.
//! Everything the icon would offer is also on the D-Bus interface.

use std::sync::Arc;

use tokio::sync::Notify;

use crate::daemon::Daemon;

/// Placeholder kept so `tawamd` can hold the `Option` Linux and Windows use.
pub struct Handle;

/// Always `None`: the menu bar icon needs the signed Tawam app.
pub async fn show(daemon: Arc<Daemon>, _quit: Arc<Notify>) -> Option<Handle> {
    daemon.log("no menu bar icon: it needs the signed Tawam app");
    None
}
