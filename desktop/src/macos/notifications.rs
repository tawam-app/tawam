//! Phones' notifications on macOS through UserNotifications. They need a
//! bundle identifier, so they run in `tawamd` inside the embedded agent
//! (`TawamDaemon.app`). The window can close: this process owns them, as
//! `tawamd` owns toasts on Windows.
//!
//! Hosting them here, rather than in a second helper, keeps one IPC client
//! and one process that already outlives the window. A helper would need
//! its own launch, reconnect and signing for no extra lifetime.
//!
//! A plain `tawamd` without a bundle can't post: [`Notifier::start`] says so.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, ProtocolObject};
use objc2::{AnyThread, define_class, msg_send};
use objc2_foundation::{NSArray, NSError, NSObjectProtocol, NSSet, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationAction,
    UNNotificationActionOptions, UNNotificationCategory, UNNotificationCategoryOptions,
    UNNotificationDefaultActionIdentifier, UNNotificationDismissActionIdentifier,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSound, UNTextInputNotificationAction, UNTextInputNotificationResponse,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use tawam_core::identity::DeviceId;
use tawam_core::notifications::clamp;
use tawam_core::protocol::v1;
use zbus::Connection;

use crate::macos::gui;

/// Unused on macOS; kept so other modules that name it still compile.
#[allow(dead_code)]
pub(crate) const DESKTOP_ENTRY: &str = "app.tawam.Desktop";

const REPLY: &str = "reply";
const BUTTON: &str = "button:";
const LOCAL: &str = "local:";
const MAX_SHOWN: usize = 300;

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

enum Request {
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
        summary: String,
        body: String,
        actions: Vec<(String, String)>,
    },
}

/// A phone notification on screen.
struct Shown {
    id: String,
    peer: DeviceId,
    key: String,
    reply_action_id: String,
    acted: bool,
}

struct LocalShown {
    tag: u64,
}

#[derive(Default)]
struct Board {
    shown: Vec<Shown>,
    local: Vec<LocalShown>,
    next: u64,
}

/// Action buttons and whether a typed reply is offered, keyed by notification id.
type Category = (String, Vec<(String, String)>, bool);

type OnEvent = Arc<dyn Fn(Event) + Send + Sync>;

static BOARD: OnceLock<Arc<Mutex<Board>>> = OnceLock::new();
static ON_EVENT: OnceLock<OnEvent> = OnceLock::new();
/// tawamd's log: whether macOS lets Tawam post, and why a post failed. Never
/// a notification's contents.
static LOG: OnceLock<Arc<dyn Fn(String) + Send + Sync>> = OnceLock::new();
static DELEGATE: OnceLock<Retained<NotifyDelegate>> = OnceLock::new();
static CATEGORIES: Mutex<Vec<Category>> = Mutex::new(Vec::new());

/// Handle to the notifier.
pub struct Notifier {
    requests: std::sync::mpsc::Sender<Request>,
}

impl Notifier {
    /// Always fails: kept for the signature Linux uses.
    pub async fn start(
        _bus: &Connection,
        _icons: PathBuf,
        _on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> zbus::Result<Self> {
        Err(zbus::Error::Failure(
            "notifications need the signed Tawam app".into(),
        ))
    }

    /// Starts UserNotifications. Fails without a bundle identifier.
    pub fn start_macos(
        _icons: PathBuf,
        on_event: impl Fn(Event) + Send + Sync + 'static,
        log: impl Fn(String) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        if !gui::has_bundle() {
            return Err("notifications need the Tawam app bundle".into());
        }
        if !gui::running() {
            return Err("notifications need the Tawam app's run loop".into());
        }
        let board = BOARD.get_or_init(|| Arc::new(Mutex::new(Board::default())));
        let _ = ON_EVENT.set(Arc::new(on_event));
        let _ = LOG.set(Arc::new(log));
        gui::on_main(|_| setup_center()).ok_or("can't reach the main thread")?;
        let (tx, rx) = std::sync::mpsc::channel();
        let board = board.clone();
        std::thread::Builder::new()
            .name("notifications".into())
            .spawn(move || {
                while let Ok(request) = rx.recv() {
                    handle(request, &board);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { requests: tx })
    }

    pub fn inline_reply(&self) -> bool {
        true
    }

    pub fn show(&self, peer: DeviceId, phone: String, notification: Box<v1::NotificationPosted>) {
        let _ = self.requests.send(Request::Show {
            peer,
            phone,
            notification,
        });
    }

    pub fn close(&self, peer: DeviceId, key: String) {
        let _ = self.requests.send(Request::Close { peer, key });
    }

    pub fn show_local(
        &self,
        tag: u64,
        icon: &'static str,
        summary: String,
        body: String,
        actions: Vec<(String, String)>,
    ) {
        let _ = icon;
        let _ = self.requests.send(Request::Local {
            tag,
            summary,
            body,
            actions,
        });
    }

    pub fn close_all(&self, peer: DeviceId) {
        let _ = self.requests.send(Request::CloseAll { peer });
    }
}

fn setup_center() {
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let delegate = DELEGATE.get_or_init(NotifyDelegate::new);
    center.setDelegate(Some(ProtocolObject::from_ref(&**delegate)));
    let options = UNAuthorizationOptions::Alert
        | UNAuthorizationOptions::Sound
        | UNAuthorizationOptions::Badge;
    // The first time, macOS asks the user; until they answer, posts are
    // dropped.
    let handler = RcBlock::new(|granted: Bool, error: *mut NSError| {
        // SAFETY: UserNotifications passes a valid NSError or null.
        let reason = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
        log(match (granted.as_bool(), reason) {
            (true, _) => "notifications: allowed by macOS".into(),
            (false, Some(reason)) => format!("notifications: not allowed by macOS ({reason})"),
            (false, None) => {
                "notifications: not allowed by macOS; System Settings > Notifications > Tawam"
                    .into()
            }
        });
    });
    center.requestAuthorizationWithOptions_completionHandler(options, &handler);
}

fn handle(request: Request, board: &Arc<Mutex<Board>>) {
    match request {
        Request::Show {
            peer,
            phone,
            notification,
        } => show_phone(board, peer, &phone, *notification),
        Request::Close { peer, key } => close_phone(board, peer, &key),
        Request::CloseAll { peer } => close_all(board, peer),
        Request::Local {
            tag,
            summary,
            body,
            actions,
        } => show_local(board, tag, &summary, &body, &actions),
    }
}

fn show_phone(
    board: &Arc<Mutex<Board>>,
    peer: DeviceId,
    phone: &str,
    mut n: v1::NotificationPosted,
) {
    if !clamp(&mut n) {
        return;
    }
    let id = {
        let mut board = board.lock().expect("lock");
        if let Some(shown) = board
            .shown
            .iter()
            .find(|s| s.peer == peer && s.key == n.key)
        {
            shown.id.clone()
        } else {
            board.next += 1;
            format!("n{}", board.next)
        }
    };
    let (title, text) = display_text(&n);
    let subtitle = format!("{} · {phone}", n.app_name);
    let reply = !n.reply_action_id.is_empty();
    let actions: Vec<(String, String)> = n
        .actions
        .iter()
        .map(|a| (format!("{BUTTON}{}", a.id), a.title.clone()))
        .collect();
    post(&id, &title, &subtitle, &text, &actions, reply, n.silent);
    let mut board = board.lock().expect("lock");
    board.shown.retain(|s| s.id != id);
    if board.shown.len() >= MAX_SHOWN {
        let old = board.shown.remove(0);
        remove_ids(&[old.id]);
    }
    board.shown.push(Shown {
        id,
        peer,
        key: n.key,
        reply_action_id: n.reply_action_id,
        acted: false,
    });
}

fn show_local(
    board: &Arc<Mutex<Board>>,
    tag: u64,
    summary: &str,
    body: &str,
    actions: &[(String, String)],
) {
    let id = format!("local-{tag}");
    let mapped: Vec<(String, String)> = actions
        .iter()
        .map(|(k, l)| (format!("{LOCAL}{k}"), l.clone()))
        .collect();
    post(&id, summary, "Tawam", body, &mapped, false, false);
    let mut board = board.lock().expect("lock");
    board.local.retain(|s| s.tag != tag);
    board.local.push(LocalShown { tag });
    let _ = id;
}

fn close_phone(board: &Arc<Mutex<Board>>, peer: DeviceId, key: &str) {
    let mut board = board.lock().expect("lock");
    if let Some(i) = board
        .shown
        .iter()
        .position(|s| s.peer == peer && s.key == key)
    {
        let shown = board.shown.remove(i);
        remove_ids(&[shown.id]);
    }
}

fn close_all(board: &Arc<Mutex<Board>>, peer: DeviceId) {
    let mut board = board.lock().expect("lock");
    let (gone, kept): (Vec<_>, Vec<_>) = board.shown.drain(..).partition(|s| s.peer == peer);
    board.shown = kept;
    let ids: Vec<String> = gone.into_iter().map(|s| s.id).collect();
    remove_ids(&ids);
}

/// Title and body as the other desktops show them. Codes the phone hid
/// arrive already replaced (`hide_contents`).
pub fn display_text(n: &v1::NotificationPosted) -> (String, String) {
    if n.title.is_empty() {
        (n.app_name.clone(), n.text.clone())
    } else {
        (n.title.clone(), n.text.clone())
    }
}

fn post(
    id: &str,
    title: &str,
    subtitle: &str,
    body: &str,
    actions: &[(String, String)],
    reply: bool,
    silent: bool,
) {
    remember_category(id.to_string(), actions.to_vec(), reply);
    let id = id.to_string();
    let title = title.to_string();
    let subtitle = subtitle.to_string();
    let body = body.to_string();
    gui::on_main(move |_| {
        apply_categories();
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&title));
        content.setSubtitle(&NSString::from_str(&subtitle));
        content.setBody(&NSString::from_str(&body));
        content.setCategoryIdentifier(&NSString::from_str(&id));
        if !silent {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&id),
            &content,
            None,
        );
        let done = RcBlock::new(|error: *mut NSError| {
            // SAFETY: as above.
            if let Some(error) = unsafe { error.as_ref() } {
                log(format!(
                    "can't post a notification: {}",
                    error.localizedDescription()
                ));
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, Some(&done));
    });
}

fn log(line: String) {
    if let Some(log) = LOG.get() {
        log(line);
    }
}

fn remember_category(id: String, actions: Vec<(String, String)>, reply: bool) {
    let mut last = CATEGORIES.lock().expect("lock");
    last.retain(|(i, _, _)| i != &id);
    last.push((id, actions, reply));
}

fn forget_category(id: &str) {
    CATEGORIES.lock().expect("lock").retain(|(i, _, _)| i != id);
}

fn apply_categories() {
    let actions = CATEGORIES.lock().expect("lock").clone();
    let mut categories = Vec::new();
    for (id, acts, reply) in actions {
        categories.push(category(&id, &acts, reply));
    }
    let array = NSArray::from_retained_slice(&categories);
    let set = NSSet::setWithArray(&array);
    UNUserNotificationCenter::currentNotificationCenter().setNotificationCategories(&set);
}

fn category(
    id: &str,
    actions: &[(String, String)],
    reply: bool,
) -> Retained<UNNotificationCategory> {
    let mut items: Vec<Retained<UNNotificationAction>> = Vec::new();
    for (ident, title) in actions {
        items.push(UNNotificationAction::actionWithIdentifier_title_options(
            &NSString::from_str(ident),
            &NSString::from_str(title),
            UNNotificationActionOptions::empty(),
        ));
    }
    if reply {
        let reply_action =
            UNTextInputNotificationAction::actionWithIdentifier_title_options_textInputButtonTitle_textInputPlaceholder(
                &NSString::from_str(REPLY),
                &NSString::from_str("Reply"),
                UNNotificationActionOptions::empty(),
                &NSString::from_str("Send"),
                &NSString::from_str("Reply"),
            );
        items.push(Retained::into_super(reply_action));
    }
    let array = NSArray::from_retained_slice(&items);
    let empty: Retained<NSArray<NSString>> = NSArray::from_retained_slice(&[]);
    UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
        &NSString::from_str(id),
        &array,
        &empty,
        UNNotificationCategoryOptions::CustomDismissAction,
    )
}

fn remove_ids(ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    let ids = ids.to_vec();
    gui::on_main(move |_| {
        let strings: Vec<Retained<NSString>> = ids.iter().map(|s| NSString::from_str(s)).collect();
        let array = NSArray::from_retained_slice(&strings);
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.removeDeliveredNotificationsWithIdentifiers(&array);
        center.removePendingNotificationRequestsWithIdentifiers(&array);
        for id in &ids {
            forget_category(id);
        }
        apply_categories();
    });
}

fn handle_response(response: &UNNotificationResponse) {
    let id = response.notification().request().identifier().to_string();
    let action = response.actionIdentifier().to_string();
    let Some(board) = BOARD.get() else {
        return;
    };
    let Some(on_event) = ON_EVENT.get() else {
        return;
    };
    if let Some(tag) = id.strip_prefix("local-").and_then(|s| s.parse().ok()) {
        let key = action.strip_prefix(LOCAL).unwrap_or("default");
        on_event(Event::Local {
            tag,
            action: key.to_string(),
        });
        return;
    }
    let mut board = board.lock().expect("lock");
    let Some(i) = board.shown.iter().position(|s| s.id == id) else {
        return;
    };
    if action == unsafe { UNNotificationDismissActionIdentifier }.to_string() {
        let shown = board.shown.remove(i);
        if !shown.acted {
            on_event(Event::Dismissed {
                peer: shown.peer,
                key: shown.key,
            });
        }
        return;
    }
    if action == unsafe { UNNotificationDefaultActionIdentifier }.to_string() {
        return;
    }
    if action == REPLY {
        let text = response
            .downcast_ref::<UNTextInputNotificationResponse>()
            .map(|r| r.userText().to_string())
            .unwrap_or_default();
        let shown = &mut board.shown[i];
        shown.acted = true;
        if !shown.reply_action_id.is_empty() && !text.is_empty() {
            on_event(Event::Replied {
                peer: shown.peer,
                key: shown.key.clone(),
                action_id: shown.reply_action_id.clone(),
                text,
            });
        }
        return;
    }
    if let Some(action_id) = action.strip_prefix(BUTTON) {
        let shown = &mut board.shown[i];
        shown.acted = true;
        on_event(Event::Action {
            peer: shown.peer,
            key: shown.key.clone(),
            action_id: action_id.to_string(),
        });
    }
}

struct DelegateIvars;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = AnyThread]
    #[name = "TawamNotifyDelegate"]
    #[ivars = DelegateIvars]
    struct NotifyDelegate;

    unsafe impl NSObjectProtocol for NotifyDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for NotifyDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            handler: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            handler.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            handler: &block2::DynBlock<dyn Fn()>,
        ) {
            handle_response(response);
            handler.call(());
        }
    }
);

impl NotifyDelegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(DelegateIvars);
        unsafe { msg_send![super(this), init] }
    }
}

#[allow(dead_code)]
pub(crate) fn app_icon(_icons: &std::path::Path, _n: &v1::NotificationPosted) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_falls_back_to_the_app_name() {
        let mut n = v1::NotificationPosted {
            app_name: "Messages".into(),
            text: "Hello".into(),
            ..Default::default()
        };
        assert_eq!(display_text(&n), ("Messages".into(), "Hello".into()));
        n.title = "Ada".into();
        assert_eq!(display_text(&n), ("Ada".into(), "Hello".into()));
    }

    #[test]
    fn hidden_code_text_is_what_the_phone_sent() {
        let mut n = v1::NotificationPosted {
            app_name: "Bank".into(),
            ..Default::default()
        };
        tawam_core::notifications::hide_contents(&mut n);
        let (title, text) = display_text(&n);
        assert_eq!(title, "Bank");
        assert_eq!(text, tawam_core::notifications::HIDDEN_TEXT);
    }
}
