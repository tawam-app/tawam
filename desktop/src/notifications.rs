//! Shows phones' notifications on this desktop through the desktop's
//! notification server (`org.freedesktop.Notifications`), and reports back
//! what the user does with them: dismiss, a button, or an inline reply (KDE
//! Plasma's `inline-reply` extension; elsewhere a Reply button that asks the
//! Tawam window for the text).
//!
//! On Windows they're toasts instead (`src/windows/toasts.rs`), fed the same
//! requests and reporting the same [`Event`]s.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::StreamExt;
use tawam_core::identity::DeviceId;
use tawam_core::notifications::{clamp, valid_package};
use tawam_core::protocol::v1;
use tokio::sync::mpsc;
use zbus::zvariant::Value;
use zbus::{Connection, proxy};

/// Closed because the user dismissed it (the spec's reason 2). Expiry and our
/// own `CloseNotification` aren't dismissals.
const DISMISSED: u32 = 2;

/// The window's launcher (`data/app.tawam.Desktop.desktop`). KDE Plasma keeps
/// a notification in its history, with its buttons, only when this names an
/// installed launcher; it also files them under Tawam in its settings.
pub(crate) const DESKTOP_ENTRY: &str = "app.tawam.Desktop";

/// Its popup timed out (reason 1). It lives on in the desktop's history (KDE),
/// where its buttons and reply still work, so it stays tied to the phone's.
const EXPIRED: u32 = 1;

/// KDE's inline reply: an action with this key adds a text field, and the
/// text comes back in `NotificationReplied`.
const INLINE_REPLY: &str = "inline-reply";

/// The Reply button where there's no inline reply: the Tawam window asks for
/// the text ([`Event::ReplyWanted`]).
const REPLY_WINDOW: &str = "reply-window";

/// Prefix for the phone's own buttons, as action keys.
const BUTTON: &str = "button:";

/// Most phone notifications kept track of; past that the oldest are forgotten
/// (still on screen, just no longer tied to the phone's).
const MAX_SHOWN: usize = 300;

#[proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
pub trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    fn close_notification(&self, id: u32) -> zbus::Result<()>;

    fn get_capabilities(&self) -> zbus::Result<Vec<String>>;

    /// (name, vendor, version, spec version).
    fn get_server_information(&self) -> zbus::Result<(String, String, String, String)>;

    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification_replied(&self, id: u32, text: String) -> zbus::Result<()>;

    /// Sent just before `ActionInvoked`: a token that lets what the action
    /// opens take focus (Wayland's xdg-activation).
    #[zbus(signal)]
    fn activation_token(&self, id: u32, token: String) -> zbus::Result<()>;
}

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
    /// Reply pressed where there's no inline reply: ask for the text.
    ReplyWanted {
        peer: DeviceId,
        key: String,
        action_id: String,
        app: String,
        title: String,
        text: String,
        /// For the reply window to take focus, if the server gave one.
        token: Option<String>,
    },
    /// A button (or the body: `"default"`) on one of Tawam's own
    /// notifications ([`Notifier::show_local`]).
    Local {
        tag: u64,
        action: String,
    },
}

pub(crate) enum Request {
    Show {
        peer: DeviceId,
        phone: String,
        notification: Box<v1::NotificationPosted>,
    },
    Close {
        peer: DeviceId,
        key: String,
    },
    CloseAll {
        peer: DeviceId,
    },
    Local {
        tag: u64,
        icon: &'static str,
        summary: String,
        body: String,
        actions: Vec<(String, String)>,
    },
}

/// Handle to the task that talks to the notification server.
pub struct Notifier {
    requests: mpsc::UnboundedSender<Request>,
    inline_reply: bool,
}

impl Notifier {
    /// Connects to the notification server on `bus`. App icons the phones
    /// send are kept in `icons`. Fails if there's no notification server.
    pub async fn start(
        bus: &Connection,
        icons: PathBuf,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> zbus::Result<Self> {
        let proxy = NotificationsProxy::new(bus).await?;
        let capabilities = proxy.get_capabilities().await?;
        let closed = proxy.receive_notification_closed().await?;
        let invoked = proxy.receive_action_invoked().await?;
        let replied = proxy.receive_notification_replied().await?;
        let tokens = proxy.receive_activation_token().await?;
        let inline_reply = capabilities.iter().any(|c| c == INLINE_REPLY);
        let app_named_by_entry = proxy
            .get_server_information()
            .await
            .is_ok_and(|(name, ..)| name == "gnome-shell");
        let (requests, rx) = mpsc::unbounded_channel();
        let server = Server {
            proxy,
            icons,
            inline_reply,
            markup: capabilities.iter().any(|c| c == "body-markup"),
            app_named_by_entry,
            shown: Vec::new(),
            local: Vec::new(),
            on_event: Arc::new(on_event),
        };
        tokio::spawn(server.run(rx, closed, invoked, replied, tokens));
        Ok(Self {
            requests,
            inline_reply,
        })
    }

    /// Shows notifications as Windows toasts, which take replies inline. App
    /// icons the phones send are kept in `icons`.
    #[cfg(windows)]
    pub fn start_toasts(
        icons: PathBuf,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let (requests, rx) = mpsc::unbounded_channel();
        crate::win::toasts::start(rx, icons, Arc::new(on_event))?;
        Ok(Self {
            requests,
            inline_reply: true,
        })
    }

    /// Whether this desktop can reply inline (KDE Plasma, Windows).
    pub fn inline_reply(&self) -> bool {
        self.inline_reply
    }

    /// Shows (or updates) a notification from `peer`, named `phone`.
    pub fn show(&self, peer: DeviceId, phone: String, notification: Box<v1::NotificationPosted>) {
        let _ = self.requests.send(Request::Show {
            peer,
            phone,
            notification,
        });
    }

    /// The phone removed it: take it off the screen.
    pub fn close(&self, peer: DeviceId, key: String) {
        let _ = self.requests.send(Request::Close { peer, key });
    }

    /// Shows one of Tawam's own notifications (e.g. "Received 3 files"),
    /// taking down the one with the same `tag` if it's still up.
    /// `actions` are (key, label); pressing one, or the body (`"default"`),
    /// comes back as [`Event::Local`] with `tag`.
    pub fn show_local(
        &self,
        tag: u64,
        icon: &'static str,
        summary: String,
        body: String,
        actions: Vec<(String, String)>,
    ) {
        let _ = self.requests.send(Request::Local {
            tag,
            icon,
            summary,
            body,
            actions,
        });
    }

    /// Takes every notification from `peer` off the screen (it was unpaired).
    pub fn close_all(&self, peer: DeviceId) {
        let _ = self.requests.send(Request::CloseAll { peer });
    }
}

/// A phone notification on screen.
struct Shown {
    id: u32,
    peer: DeviceId,
    key: String,
    reply_action_id: String,
    /// What the reply window shows: the app, title and text.
    app: String,
    title: String,
    text: String,
    /// A button was pressed or a reply sent: the phone updates or removes its
    /// own, and a close that follows here isn't a dismissal.
    acted: bool,
}

struct Server {
    proxy: NotificationsProxy<'static>,
    icons: PathBuf,
    inline_reply: bool,
    markup: bool,
    /// GNOME Shell names a notification after its `desktop-entry` app, so a
    /// phone's would all say "Tawam" rather than the phone app's name.
    app_named_by_entry: bool,
    /// Oldest first.
    shown: Vec<Shown>,
    /// Our own notifications on screen: (id, tag), oldest first.
    local: Vec<(u32, u64)>,
    on_event: Arc<dyn Fn(Event) + Send + Sync>,
}

impl Server {
    async fn run(
        mut self,
        mut requests: mpsc::UnboundedReceiver<Request>,
        mut closed: NotificationClosedStream,
        mut invoked: ActionInvokedStream,
        mut replied: NotificationRepliedStream,
        mut tokens: ActivationTokenStream,
    ) {
        // The last activation token, for the action that follows it.
        let mut token: Option<(u32, String)> = None;
        loop {
            tokio::select! {
                // Before the action it belongs to.
                biased;
                Some(signal) = tokens.next() => {
                    if let Ok(args) = signal.args() {
                        token = Some((args.id, args.token.to_string()));
                    }
                }
                request = requests.recv() => match request {
                    Some(Request::Show { peer, phone, notification }) => {
                        self.show(peer, &phone, *notification).await;
                    }
                    Some(Request::Close { peer, key }) => {
                        if let Some(i) = self.find(&peer, &key) {
                            let shown = self.shown.remove(i);
                            let _ = self.proxy.close_notification(shown.id).await;
                        }
                    }
                    Some(Request::CloseAll { peer }) => {
                        let (gone, kept) = std::mem::take(&mut self.shown)
                            .into_iter()
                            .partition(|s| s.peer == peer);
                        self.shown = kept;
                        for shown in gone {
                            let _ = self.proxy.close_notification(shown.id).await;
                        }
                    }
                    Some(Request::Local { tag, icon, summary, body, actions }) => {
                        self.show_local(tag, icon, &summary, &body, &actions).await;
                    }
                    None => return,
                },
                Some(signal) = closed.next() => {
                    let Ok(args) = signal.args() else { continue };
                    if args.reason == EXPIRED {
                        continue;
                    }
                    self.local.retain(|(id, _)| *id != args.id);
                    if let Some(i) = self.shown.iter().position(|s| s.id == args.id) {
                        let shown = self.shown.remove(i);
                        if args.reason == DISMISSED && !shown.acted {
                            (self.on_event)(Event::Dismissed { peer: shown.peer, key: shown.key });
                        }
                    }
                }
                Some(signal) = invoked.next() => {
                    let Ok(args) = signal.args() else { continue };
                    if let Some(i) = self.local.iter().position(|(id, _)| *id == args.id) {
                        let (id, tag) = self.local.remove(i);
                        (self.on_event)(Event::Local { tag, action: args.action_key.to_string() });
                        // Resident: done with it, so it goes.
                        let _ = self.proxy.close_notification(id).await;
                        continue;
                    }
                    if args.action_key == REPLY_WINDOW {
                        if let Some(shown) = self.shown.iter().find(|s| s.id == args.id) {
                            (self.on_event)(Event::ReplyWanted {
                                peer: shown.peer,
                                key: shown.key.clone(),
                                action_id: shown.reply_action_id.clone(),
                                app: shown.app.clone(),
                                title: shown.title.clone(),
                                text: shown.text.clone(),
                                token: token
                                    .take()
                                    .filter(|(id, _)| *id == args.id)
                                    .map(|(_, t)| t),
                            });
                        }
                        continue;
                    }
                    let Some(action_id) = args.action_key.strip_prefix(BUTTON) else { continue };
                    // Still tied to the phone's: it's resident, so it stays here
                    // until the phone updates or removes its own.
                    if let Some(shown) = self.shown.iter_mut().find(|s| s.id == args.id) {
                        shown.acted = true;
                        (self.on_event)(Event::Action {
                            peer: shown.peer,
                            key: shown.key.clone(),
                            action_id: action_id.to_string(),
                        });
                    }
                }
                Some(signal) = replied.next() => {
                    let Ok(args) = signal.args() else { continue };
                    if let Some(shown) = self.shown.iter_mut().find(|s| s.id == args.id) {
                        shown.acted = true;
                        if !shown.reply_action_id.is_empty() && !args.text.is_empty() {
                            (self.on_event)(Event::Replied {
                                peer: shown.peer,
                                key: shown.key.clone(),
                                action_id: shown.reply_action_id.clone(),
                                text: args.text.to_string(),
                            });
                        }
                    }
                }
            }
        }
    }

    async fn show(&mut self, peer: DeviceId, phone: &str, mut n: v1::NotificationPosted) {
        if !clamp(&mut n) {
            return;
        }
        let icon = self.icon(&n);
        let replaces = self.find(&peer, &n.key).map_or(0, |i| self.shown[i].id);
        let reply = !n.reply_action_id.is_empty();
        let mut actions: Vec<String> = Vec::new();
        for a in &n.actions {
            actions.push(format!("{BUTTON}{}", a.id));
            actions.push(a.title.clone());
        }
        if reply {
            actions.push(
                if self.inline_reply {
                    INLINE_REPLY
                } else {
                    REPLY_WINDOW
                }
                .into(),
            );
            actions.push("Reply".into());
        }
        let actions: Vec<&str> = actions.iter().map(String::as_str).collect();
        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("urgency", Value::U8(if n.silent { 0 } else { 1 }));
        if n.silent {
            hints.insert("suppress-sound", Value::Bool(true));
        }
        if !self.app_named_by_entry {
            hints.insert("desktop-entry", Value::from(DESKTOP_ENTRY));
        }
        // Keeps its buttons in KDE's history after the popup times out (not the
        // reply field), and on screen after one is pressed: the phone's update
        // or removal replaces or closes it.
        hints.insert("resident", Value::Bool(true));
        // KDE shows "… on <phone>" with this.
        hints.insert("x-kde-origin-name", Value::from(phone));
        if reply && self.inline_reply {
            hints.insert("x-kde-reply-placeholder-text", Value::from("Reply…"));
        }
        let (summary, body) = if n.title.is_empty() {
            (n.app_name.as_str(), n.text.as_str())
        } else {
            (n.title.as_str(), n.text.as_str())
        };
        let body = if self.markup {
            escape_markup(body)
        } else {
            body.to_string()
        };
        let result = self
            .proxy
            .notify(
                &n.app_name,
                replaces,
                &icon,
                summary,
                &body,
                &actions,
                hints,
                -1,
            )
            .await;
        let Ok(id) = result else { return };
        if let Some(i) = self.find(&peer, &n.key) {
            self.shown.remove(i);
        }
        if self.shown.len() >= MAX_SHOWN {
            self.shown.remove(0);
        }
        self.shown.push(Shown {
            id,
            peer,
            key: n.key,
            reply_action_id: n.reply_action_id,
            app: n.app_name,
            title: n.title,
            text: n.text,
            acted: false,
        });
    }

    async fn show_local(
        &mut self,
        tag: u64,
        icon: &str,
        summary: &str,
        body: &str,
        actions: &[(String, String)],
    ) {
        let mut keys: Vec<&str> = Vec::new();
        for (key, label) in actions {
            keys.push(key);
            keys.push(label);
        }
        let body = if self.markup {
            escape_markup(body)
        } else {
            body.to_string()
        };
        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("desktop-entry", Value::from(DESKTOP_ENTRY));
        // Its buttons (Open, Show in folder) still work from KDE's history.
        hints.insert("resident", Value::Bool(true));
        // Closed and shown anew rather than replaced: Plasma updates a replaced
        // notification quietly in its history once the popup has gone.
        if let Some(&(old, _)) = self.local.iter().find(|(_, t)| *t == tag) {
            let _ = self.proxy.close_notification(old).await;
        }
        let result = self
            .proxy
            .notify("Tawam", 0, icon, summary, &body, &keys, hints, -1)
            .await;
        if let Ok(id) = result {
            self.local.retain(|(_, t)| *t != tag);
            if self.local.len() >= MAX_SHOWN {
                self.local.remove(0);
            }
            self.local.push((id, tag));
        }
    }

    /// The app's icon file (saved when it comes with the notification), or
    /// Tawam's.
    fn icon(&self, n: &v1::NotificationPosted) -> String {
        app_icon(&self.icons, n).map_or_else(|| DESKTOP_ENTRY.into(), |p| p.display().to_string())
    }

    fn find(&self, peer: &DeviceId, key: &str) -> Option<usize> {
        self.shown
            .iter()
            .position(|s| s.peer == *peer && s.key == key)
    }
}

/// The app's icon file in `icons`, saved when it comes with the notification;
/// `None` if the phone never sent one.
pub(crate) fn app_icon(icons: &std::path::Path, n: &v1::NotificationPosted) -> Option<PathBuf> {
    if !valid_package(&n.app_package) {
        return None;
    }
    let path = icons.join(format!("{}.png", n.app_package));
    if n.app_icon.starts_with(b"\x89PNG\r\n\x1a\n") {
        let _ = std::fs::create_dir_all(icons);
        let _ = std::fs::write(&path, &n.app_icon);
    }
    path.exists().then_some(path)
}

/// Servers with `body-markup` read a small HTML subset; the phone's text is plain.
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_escaped() {
        assert_eq!(
            escape_markup("<b>1 & 2</b>"),
            "&lt;b&gt;1 &amp; 2&lt;/b&gt;"
        );
    }
}
