//! Phones' notifications on macOS. Showing them needs UserNotifications in a
//! signed app bundle, which this daemon slice doesn't have: nothing is shown,
//! and [`Notifier::start`] says so. The types match the Linux module so the
//! daemon compiles unchanged.

use std::path::PathBuf;

use tawam_core::identity::DeviceId;
use tawam_core::protocol::v1;
use zbus::Connection;

/// Unused on macOS; kept so other modules that name it still compile.
#[allow(dead_code)]
pub(crate) const DESKTOP_ENTRY: &str = "app.tawam.Desktop";

/// What the user did with a phone's notification on this desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Dismissed {
        peer: DeviceId,
        key: String,
    },
    Action {
        peer: DeviceId,
        key: String,
        action_id: String,
    },
    Replied {
        peer: DeviceId,
        key: String,
        action_id: String,
        text: String,
    },
    ReplyWanted {
        peer: DeviceId,
        key: String,
        action_id: String,
        app: String,
        title: String,
        text: String,
        token: Option<String>,
    },
    Local {
        tag: u64,
        action: String,
    },
}

/// Handle to a notifier that never shows anything.
pub struct Notifier;

impl Notifier {
    /// Always fails: notifications need the signed Tawam app.
    pub async fn start(
        _bus: &Connection,
        _icons: PathBuf,
        _on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> zbus::Result<Self> {
        Err(zbus::Error::Failure(
            "notifications need the signed Tawam app".into(),
        ))
    }

    pub fn inline_reply(&self) -> bool {
        false
    }

    pub fn show(
        &self,
        _peer: DeviceId,
        _phone: String,
        _notification: Box<v1::NotificationPosted>,
    ) {
    }

    pub fn close(&self, _peer: DeviceId, _key: String) {}

    pub fn show_local(
        &self,
        _tag: u64,
        _icon: &'static str,
        _summary: String,
        _body: String,
        _actions: Vec<(String, String)>,
    ) {
    }

    pub fn close_all(&self, _peer: DeviceId) {}
}

#[allow(dead_code)]
pub(crate) fn app_icon(_icons: &std::path::Path, _n: &v1::NotificationPosted) -> Option<PathBuf> {
    None
}
