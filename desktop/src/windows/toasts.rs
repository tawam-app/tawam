//! Phones' notifications as Windows toasts, with their buttons and an inline
//! reply box; what the user does with them goes back as [`Event`]s, as from
//! the Linux notification server.
//!
//! Toasts need an app ID with a name and icon. An unpackaged app registers
//! one under `HKCU\Software\Classes\AppUserModelId`; the toasts then say
//! "Tawam" and file under it in the Action Center. Their events reach us while
//! `tawamd` runs; ones left in the Action Center from an earlier run are
//! cleared at start, since nothing ties them to the phone's any more.
//!
//! Closing a toast in the Action Center (not its banner) raises no event for
//! an unpackaged app, so `tawamd` looks at the Action Center's list every few
//! seconds: a phone's toast gone from it, untouched, was dismissed.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tawam_core::identity::DeviceId;
use tawam_core::notifications::clamp;
use tawam_core::protocol::v1;
use tokio::sync::mpsc;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::{IPropertyValue, TypedEventHandler};
use windows::UI::Notifications::{
    ToastActivatedEventArgs, ToastDismissalReason, ToastDismissedEventArgs, ToastNotification,
    ToastNotificationManager, ToastNotifier,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegSetValueExW,
};
use windows::core::{HSTRING, IInspectable, Interface, PCWSTR};

use crate::notifications::{Event, Request, app_icon};

/// Tawam's app ID, as on Linux (the desktop entry's name).
pub const APP_ID: &str = "app.tawam.Desktop";

/// The icon toasts show for Tawam, written next to the state. It's shaded:
/// Windows 10 inverts a flat two-colour icon to suit the theme, taking it for
/// a glyph (scripts/brand.py).
const ICON: &[u8] = include_bytes!("../../../app/windows/runner/resources/toast_icon.png");

/// Toasts of phones' notifications are in this group; Tawam's own in "local".
const PHONE_GROUP: &str = "phone";
const LOCAL_GROUP: &str = "local";

/// The reply box's input ID, and the argument of its Send button.
const REPLY: &str = "reply";
/// Prefix for the phone's own buttons, as arguments.
const BUTTON: &str = "button:";
/// Prefix for Tawam's own notifications' buttons.
const LOCAL: &str = "local:";

/// Most toasts kept track of, as on Linux.
const MAX_SHOWN: usize = 300;

/// How often the Action Center's list is checked for dismissals.
const HISTORY_EVERY: Duration = Duration::from_secs(3);
/// The Action Center keeps this many of an app's toasts and drops the oldest;
/// with it full, a toast that's gone may have been pushed out.
const HISTORY_ROOM: u32 = 20;
/// Windows lets a toast expire after three days; one gone after that wasn't
/// dismissed.
const EXPIRY: Duration = Duration::from_secs(3 * 24 * 60 * 60 - 60);

/// A phone notification on screen.
struct Shown {
    tag: String,
    peer: DeviceId,
    key: String,
    reply_action_id: String,
    /// A button was pressed or a reply sent: the phone updates or removes its
    /// own, and a close that follows here isn't a dismissal.
    acted: bool,
    at: Instant,
}

#[derive(Default)]
struct Toasts {
    /// Oldest first.
    shown: Vec<Shown>,
    /// Our own toasts: (toast tag, the daemon's tag).
    local: Vec<(String, u64)>,
    next: u64,
}

type OnEvent = Arc<dyn Fn(Event) + Send + Sync>;

/// Registers the app ID and starts showing what `requests` asks for, on a
/// thread of its own.
pub(crate) fn start(
    requests: mpsc::UnboundedReceiver<Request>,
    icons: PathBuf,
    on_event: OnEvent,
) -> Result<(), String> {
    // What the user does comes back on WinRT's threads; the daemon spawns
    // tasks from there.
    let runtime = tokio::runtime::Handle::current();
    let on_event: OnEvent = Arc::new(move |event| {
        let _entered = runtime.enter();
        on_event(event);
    });
    let icon = icons.join("tawam.png");
    let _ = std::fs::create_dir_all(&icons);
    let _ = std::fs::write(&icon, ICON);
    register_app_id(&icon).map_err(|e| format!("registering the app ID: {e}"))?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
        .map_err(|e| format!("toasts: {e}"))?;
    if let Ok(history) = ToastNotificationManager::History() {
        let _ = history.ClearWithId(&HSTRING::from(APP_ID));
    }
    std::thread::Builder::new()
        .name("toasts".into())
        .spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            run(notifier, requests, icons, on_event);
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn run(
    notifier: ToastNotifier,
    mut requests: mpsc::UnboundedReceiver<Request>,
    icons: PathBuf,
    on_event: OnEvent,
) {
    let state = Arc::new(Mutex::new(Toasts::default()));
    {
        let state = state.clone();
        let on_event = on_event.clone();
        let _ = std::thread::Builder::new()
            .name("toast-history".into())
            .spawn(move || {
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                loop {
                    std::thread::sleep(HISTORY_EVERY);
                    find_dismissed(&state, &on_event);
                }
            });
    }
    while let Some(request) = requests.blocking_recv() {
        match request {
            Request::Show {
                peer,
                phone,
                notification,
            } => show(
                &notifier,
                &state,
                &on_event,
                &icons,
                peer,
                &phone,
                *notification,
            ),
            Request::Close { peer, key } => {
                let gone = {
                    let mut toasts = state.lock().unwrap();
                    let i = toasts
                        .shown
                        .iter()
                        .position(|s| s.peer == peer && s.key == key);
                    i.map(|i| toasts.shown.remove(i))
                };
                if let Some(shown) = gone {
                    remove(&shown.tag, PHONE_GROUP);
                }
            }
            Request::CloseAll { peer } => {
                let gone: Vec<Shown> = {
                    let mut toasts = state.lock().unwrap();
                    let (gone, kept) = std::mem::take(&mut toasts.shown)
                        .into_iter()
                        .partition(|s| s.peer == peer);
                    toasts.shown = kept;
                    gone
                };
                for shown in gone {
                    remove(&shown.tag, PHONE_GROUP);
                }
            }
            Request::Local {
                tag,
                icon: _,
                summary,
                body,
                actions,
            } => show_local(&notifier, &state, &on_event, tag, &summary, &body, &actions),
        }
    }
}

fn show(
    notifier: &ToastNotifier,
    state: &Arc<Mutex<Toasts>>,
    on_event: &OnEvent,
    icons: &Path,
    peer: DeviceId,
    phone: &str,
    mut n: v1::NotificationPosted,
) {
    if !clamp(&mut n) {
        return;
    }
    // An update reuses the toast's tag, which replaces it in place.
    let tag = {
        let mut toasts = state.lock().unwrap();
        match toasts
            .shown
            .iter()
            .find(|s| s.peer == peer && s.key == n.key)
        {
            Some(shown) => shown.tag.clone(),
            None => {
                toasts.next += 1;
                format!("n{}", toasts.next)
            }
        }
    };
    let (title, text) = if n.title.is_empty() {
        (n.app_name.as_str(), n.text.as_str())
    } else {
        (n.title.as_str(), n.text.as_str())
    };
    let mut xml = String::from("<toast><visual><binding template=\"ToastGeneric\">");
    xml += &format!("<text hint-maxLines=\"1\">{}</text>", escape(title));
    if !text.is_empty() {
        xml += &format!("<text>{}</text>", escape(text));
    }
    xml += &format!(
        "<text placement=\"attribution\">{} · {}</text>",
        escape(&n.app_name),
        escape(phone)
    );
    if let Some(icon) = app_icon(icons, &n) {
        xml += &format!(
            "<image placement=\"appLogoOverride\" src=\"{}\"/>",
            escape(&file_uri(&icon))
        );
    }
    xml += "</binding></visual><actions>";
    if !n.reply_action_id.is_empty() {
        xml += &format!(
            "<input id=\"{REPLY}\" type=\"text\" placeHolderContent=\"Reply\"/>\
             <action content=\"Send\" arguments=\"{REPLY}\" hint-inputId=\"{REPLY}\"/>"
        );
    }
    // Toasts take five buttons; Send is one when there's a reply box.
    let room = if n.reply_action_id.is_empty() { 5 } else { 4 };
    for a in n.actions.iter().take(room) {
        xml += &format!(
            "<action content=\"{}\" arguments=\"{}\"/>",
            escape(&a.title),
            escape(&format!("{BUTTON}{}", a.id))
        );
    }
    xml += "</actions>";
    if n.silent {
        xml += "<audio silent=\"true\"/>";
    }
    xml += "</toast>";

    let Some(toast) = toast(&xml, &tag, PHONE_GROUP, n.silent) else {
        return;
    };
    {
        let state = state.clone();
        let on_event = on_event.clone();
        let tag = tag.clone();
        let _ = toast.Activated(&TypedEventHandler::new(
            move |_, args: windows::core::Ref<IInspectable>| {
                let Some((arguments, reply)) = activation(args.as_ref()) else {
                    return Ok(());
                };
                let mut toasts = state.lock().unwrap();
                let Some(shown) = toasts.shown.iter_mut().find(|s| s.tag == tag) else {
                    return Ok(());
                };
                // Clicked, even on its body: Windows takes it away, and
                // that's no dismissal.
                shown.acted = true;
                if arguments == REPLY {
                    if !shown.reply_action_id.is_empty() && !reply.is_empty() {
                        on_event(Event::Replied {
                            peer: shown.peer,
                            key: shown.key.clone(),
                            action_id: shown.reply_action_id.clone(),
                            text: reply,
                        });
                    }
                } else if let Some(action_id) = arguments.strip_prefix(BUTTON) {
                    on_event(Event::Action {
                        peer: shown.peer,
                        key: shown.key.clone(),
                        action_id: action_id.to_string(),
                    });
                }
                Ok(())
            },
        ));
    }
    {
        let state = state.clone();
        let on_event = on_event.clone();
        let tag = tag.clone();
        let _ = toast.Dismissed(&TypedEventHandler::new(
            move |_, args: windows::core::Ref<ToastDismissedEventArgs>| {
                // Timed out: it lives on in the Action Center, still tied to
                // the phone's. Hidden: we took it down.
                let user = args
                    .as_ref()
                    .and_then(|a| a.Reason().ok())
                    .is_some_and(|r| r == ToastDismissalReason::UserCanceled);
                if !user {
                    return Ok(());
                }
                let mut toasts = state.lock().unwrap();
                if let Some(i) = toasts.shown.iter().position(|s| s.tag == tag) {
                    let shown = toasts.shown.remove(i);
                    if !shown.acted {
                        on_event(Event::Dismissed {
                            peer: shown.peer,
                            key: shown.key,
                        });
                    }
                }
                Ok(())
            },
        ));
    }
    if notifier.Show(&toast).is_err() {
        return;
    }
    let mut toasts = state.lock().unwrap();
    toasts.shown.retain(|s| s.tag != tag);
    if toasts.shown.len() >= MAX_SHOWN {
        toasts.shown.remove(0);
    }
    toasts.shown.push(Shown {
        tag,
        peer,
        key: n.key,
        reply_action_id: n.reply_action_id,
        acted: false,
        at: Instant::now(),
    });
}

/// Reports phones' toasts the user closed in the Action Center: gone from its
/// list, though we didn't take them down and they weren't acted on.
fn find_dismissed(state: &Mutex<Toasts>, on_event: &OnEvent) {
    let Ok(history) = ToastNotificationManager::History() else {
        return;
    };
    let Ok(list) = history.GetHistoryWithId(&HSTRING::from(APP_ID)) else {
        return;
    };
    let full = list.Size().unwrap_or(0) >= HISTORY_ROOM;
    let listed: Vec<String> = list
        .into_iter()
        .filter(|t| t.Group().is_ok_and(|g| g == PHONE_GROUP))
        .filter_map(|t| t.Tag().ok().map(|t| t.to_string()))
        .collect();
    let gone: Vec<Shown> = {
        let mut toasts = state.lock().unwrap();
        let (gone, kept) = std::mem::take(&mut toasts.shown)
            .into_iter()
            .partition(|s| !listed.contains(&s.tag));
        toasts.shown = kept;
        gone
    };
    for shown in gone {
        if !shown.acted && !full && shown.at.elapsed() < EXPIRY {
            on_event(Event::Dismissed {
                peer: shown.peer,
                key: shown.key,
            });
        }
    }
}

fn show_local(
    notifier: &ToastNotifier,
    state: &Arc<Mutex<Toasts>>,
    on_event: &OnEvent,
    local_tag: u64,
    summary: &str,
    body: &str,
    actions: &[(String, String)],
) {
    let tag = format!("l{local_tag}");
    let mut xml = format!(
        "<toast launch=\"{}\"><visual><binding template=\"ToastGeneric\"><text>{}</text>",
        escape(&format!("{LOCAL}default")),
        escape(summary)
    );
    for line in body.lines().filter(|l| !l.is_empty()).take(2) {
        xml += &format!("<text>{}</text>", escape(line));
    }
    xml += "</binding></visual><actions>";
    // "default" is clicking the toast itself (its `launch`), not a button.
    for (key, label) in actions.iter().filter(|(key, _)| key != "default").take(5) {
        xml += &format!(
            "<action content=\"{}\" arguments=\"{}\"/>",
            escape(label),
            escape(&format!("{LOCAL}{key}"))
        );
    }
    xml += "</actions></toast>";
    // Shown anew rather than updated, as on Linux.
    remove(&tag, LOCAL_GROUP);
    let Some(toast) = toast(&xml, &tag, LOCAL_GROUP, false) else {
        return;
    };
    {
        let state = state.clone();
        let on_event = on_event.clone();
        let tag = tag.clone();
        let _ = toast.Activated(&TypedEventHandler::new(
            move |_, args: windows::core::Ref<IInspectable>| {
                let Some((arguments, _)) = activation(args.as_ref()) else {
                    return Ok(());
                };
                let Some(action) = arguments.strip_prefix(LOCAL) else {
                    return Ok(());
                };
                let mut toasts = state.lock().unwrap();
                if let Some(i) = toasts.local.iter().position(|(t, _)| *t == tag) {
                    let (_, local_tag) = toasts.local.remove(i);
                    on_event(Event::Local {
                        tag: local_tag,
                        action: action.to_string(),
                    });
                }
                Ok(())
            },
        ));
    }
    if notifier.Show(&toast).is_ok() {
        let mut toasts = state.lock().unwrap();
        toasts.local.retain(|(t, _)| *t != tag);
        if toasts.local.len() >= MAX_SHOWN {
            toasts.local.remove(0);
        }
        toasts.local.push((tag, local_tag));
    }
}

/// A toast from `xml`, tagged so it can be replaced and removed.
fn toast(xml: &str, tag: &str, group: &str, silent: bool) -> Option<ToastNotification> {
    let doc = XmlDocument::new().ok()?;
    doc.LoadXml(&HSTRING::from(xml)).ok()?;
    let toast = ToastNotification::CreateToastNotification(&doc).ok()?;
    toast.SetTag(&HSTRING::from(tag)).ok()?;
    toast.SetGroup(&HSTRING::from(group)).ok()?;
    // Quiet ones go straight to the Action Center, like a low-urgency
    // notification on Linux.
    if silent {
        let _ = toast.SetSuppressPopup(true);
    }
    Some(toast)
}

/// Takes a toast off the screen and out of the Action Center.
fn remove(tag: &str, group: &str) {
    if let Ok(history) = ToastNotificationManager::History() {
        let _ = history.RemoveGroupedTagWithId(
            &HSTRING::from(tag),
            &HSTRING::from(group),
            &HSTRING::from(APP_ID),
        );
    }
}

/// A toast's activation: its arguments, and the reply box's text.
fn activation(args: Option<&IInspectable>) -> Option<(String, String)> {
    let args: ToastActivatedEventArgs = args?.cast().ok()?;
    let arguments = args.Arguments().ok()?.to_string();
    let reply = args
        .UserInput()
        .ok()
        .and_then(|input| input.Lookup(&HSTRING::from(REPLY)).ok())
        .and_then(|value| value.cast::<IPropertyValue>().ok())
        .and_then(|value| value.GetString().ok())
        .map(|s| s.to_string())
        .unwrap_or_default();
    Some((arguments, reply))
}

/// "Tawam" in the Start menu, opening the window and carrying the app ID: on
/// Windows 10 that's what makes toasts show as banners, not only in the
/// Action Center. Written when missing or pointing elsewhere (a moved
/// install).
pub(crate) fn start_menu_shortcut() -> Result<(), String> {
    let appdata = std::env::var_os("APPDATA").ok_or("no APPDATA")?;
    let file = PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Tawam.lnk");
    let window = crate::win::window_exe();
    let stamp = file.with_extension("target");
    if file.exists() && std::fs::read_to_string(&stamp).ok().as_deref() == window.to_str() {
        return Ok(());
    }
    let shortcut = crate::win::Shortcut {
        target: &window,
        args: "",
        description: "Your phone and desktop, twinned",
        app_id: Some(APP_ID),
    };
    crate::win::write_shortcut(&file, &shortcut).map_err(|e| e.to_string())?;
    let _ = std::fs::write(stamp, window.to_string_lossy().as_bytes());
    Ok(())
}

/// Names the app ID "Tawam", with its icon, for toasts.
fn register_app_id(icon: &Path) -> windows::core::Result<()> {
    let key = format!("Software\\Classes\\AppUserModelId\\{APP_ID}");
    unsafe {
        let mut hkey = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .ok()?;
        let set = |name: &str, value: &str| {
            let wide: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            RegSetValueExW(hkey, &HSTRING::from(name), None, REG_SZ, Some(bytes)).ok()
        };
        let result = set("DisplayName", "Tawam").and(set("IconUri", &icon.display().to_string()));
        let _ = RegCloseKey(hkey);
        result
    }
}

fn file_uri(path: &Path) -> String {
    url::Url::from_file_path(path).map_or_else(|_| String::new(), String::from)
}

/// Text for toast XML.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_is_escaped() {
        assert_eq!(
            escape("<a href=\"x\">&</a>"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&lt;/a&gt;"
        );
    }
}
