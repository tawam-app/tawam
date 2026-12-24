//! The menu bar icon, owned by `tawamd` so it stays while the window is
//! closed. Same menu as the Linux and Windows tray. Needs the embedded
//! agent's AppKit run loop.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, Sel};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSObjectProtocol, NSString};
use tokio::sync::Notify;

use crate::daemon::{Daemon, unix_now};
use crate::dbus::State;

use crate::macos::gui;

/// How often the tooltip's "last seen" times refresh with nothing else changing.
const REFRESH: Duration = Duration::from_secs(60);

/// One colour: macOS tints it to suit the menu bar, light or dark.
const ICON: &[u8] =
    include_bytes!("../../../packaging/flatpak/icons/symbolic/app.tawam.Desktop-symbolic.svg");

/// What the user picked in the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Open,
    Pair,
    SendFiles(String),
    SendClipboard(String),
    SendLink(String),
    Call(String),
    Mirror(String),
    Camera(String),
    Quit,
}

/// One row of the menu, for tests and for AppKit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Label(String),
    Separator,
    Action {
        label: String,
        action: Action,
        enabled: bool,
    },
    Phone {
        label: String,
        items: Vec<Item>,
    },
}

/// Placeholder kept so `tawamd` can hold the `Option` Linux and Windows use.
/// The status item itself stays on the main thread in [`STATUS`].
pub struct Handle;

static DAEMON: OnceLock<Arc<Daemon>> = OnceLock::new();
static QUIT: OnceLock<Arc<Notify>> = OnceLock::new();
static TARGET: OnceLock<dispatch2::MainThreadBound<Retained<MenuTarget>>> = OnceLock::new();
static STATUS: Mutex<Option<dispatch2::MainThreadBound<Retained<NSStatusItem>>>> = Mutex::new(None);

/// Shows the icon when the agent has a run loop; otherwise logs and returns
/// `None`. `--no-tray` is handled by the caller.
pub async fn show(daemon: Arc<Daemon>, quit: Arc<Notify>) -> Option<Handle> {
    if !gui::has_bundle() || !gui::running() {
        daemon.log("no menu bar icon: it needs the Tawam app");
        return None;
    }
    let _ = DAEMON.set(daemon.clone());
    let _ = QUIT.set(quit);
    let initial = daemon.state();
    gui::on_main(move |mtm| install(mtm, initial))?;
    let updates = daemon.clone();
    tokio::spawn(async move {
        let mut changes = updates.subscribe();
        loop {
            tokio::select! {
                changed = changes.changed() => if changed.is_err() { break },
                _ = tokio::time::sleep(REFRESH) => {}
            }
            let state = updates.state();
            gui::later(move |mtm| rebuild(mtm, &state));
        }
    });
    Some(Handle)
}

fn install(mtm: MainThreadMarker, state: State) {
    let bar = NSStatusBar::systemStatusBar();
    let item = bar.statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        let data = unsafe { NSData::dataWithBytes_length(ICON.as_ptr().cast(), ICON.len()) };
        if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
            image.setSize(objc2_foundation::NSSize {
                width: 18.0,
                height: 18.0,
            });
            image.setTemplate(true);
            button.setImage(Some(&image));
        }
        button.setToolTip(Some(&NSString::from_str("Tawam")));
    }
    let _ = TARGET.set(dispatch2::MainThreadBound::new(MenuTarget::new(), mtm));
    // Stored first: `rebuild` fills in the menu of the stored item.
    *STATUS.lock().expect("lock") = Some(dispatch2::MainThreadBound::new(item, mtm));
    rebuild(mtm, &state);
}

fn rebuild(mtm: MainThreadMarker, state: &State) {
    let status = STATUS.lock().expect("lock");
    let Some(item) = status.as_ref().map(|item| item.get(mtm)) else {
        return;
    };
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let target = TARGET.get().expect("target").get(mtm);
    for row in menu_items(state, unix_now()) {
        add_item(mtm, &menu, target, row);
    }
    item.setMenu(Some(&menu));
    if let Some(button) = item.button(mtm) {
        button.setToolTip(Some(&NSString::from_str(&tooltip(state, unix_now()))));
    }
}

fn add_item(mtm: MainThreadMarker, menu: &NSMenu, target: &MenuTarget, row: Item) {
    match row {
        Item::Separator => menu.addItem(&NSMenuItem::separatorItem(mtm)),
        Item::Label(label) => {
            let item = make_item(mtm, &label, None);
            item.setEnabled(false);
            menu.addItem(&item);
        }
        Item::Action {
            label,
            action,
            enabled,
        } => {
            let item = make_item(mtm, &label, Some(sel!(picked:)));
            item.setEnabled(enabled);
            unsafe { item.setTarget(Some(target)) };
            // `encode` keeps the action for `picked:`.
            item.setTag(encode(&action));
            menu.addItem(&item);
        }
        Item::Phone { label, items } => {
            let item = make_item(mtm, &label, None);
            let sub = NSMenu::new(mtm);
            sub.setAutoenablesItems(false);
            for child in items {
                add_item(mtm, &sub, target, child);
            }
            item.setSubmenu(Some(&sub));
            menu.addItem(&item);
        }
    }
}

fn make_item(mtm: MainThreadMarker, label: &str, action: Option<Sel>) -> Retained<NSMenuItem> {
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(label),
            action,
            &NSString::from_str(""),
        )
    }
}

static ACTIONS: std::sync::LazyLock<Mutex<std::collections::HashMap<isize, Action>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
static NEXT_TAG: Mutex<isize> = Mutex::new(1);

fn encode(action: &Action) -> isize {
    let mut map = ACTIONS.lock().expect("lock");
    if let Some((tag, _)) = map.iter().find(|(_, a)| *a == action) {
        return *tag;
    }
    let mut next = NEXT_TAG.lock().expect("lock");
    let tag = *next;
    *next += 1;
    map.insert(tag, action.clone());
    tag
}

fn run_action(action: Action) {
    let Some(daemon) = DAEMON.get() else {
        return;
    };
    match action {
        Action::Open => daemon.open_window(),
        Action::Pair => {
            if let Err(e) = daemon.start_pairing() {
                daemon.log(format!("menu bar: can't open pairing: {e}"));
            }
            daemon.open_window();
        }
        Action::SendFiles(id) => {
            if let Err(e) = daemon.pick_and_send(&id) {
                daemon.log(format!("menu bar: can't send files: {e}"));
            }
        }
        Action::SendClipboard(id) => daemon.send_clipboard_noted(&id),
        Action::SendLink(id) => {
            if let Err(e) = daemon.open_send_link(&id) {
                daemon.log(format!("menu bar: can't open the link window: {e}"));
            }
        }
        Action::Call(id) => {
            if let Err(e) = daemon.open_call(&id) {
                daemon.log(format!("menu bar: can't open the call window: {e}"));
            }
        }
        Action::Mirror(id) => {
            if let Err(e) = daemon.open_mirror(&id) {
                daemon.log(format!("menu bar: can't show the screen: {e}"));
            }
        }
        Action::Camera(id) => {
            if let Err(e) = daemon.open_camera(&id) {
                daemon.log(format!("menu bar: can't use the camera: {e}"));
            }
        }
        Action::Quit => {
            if let Some(quit) = QUIT.get() {
                quit.notify_one();
            }
        }
    }
}

struct TargetIvars;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TawamMenuTarget"]
    #[ivars = TargetIvars]
    struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        #[unsafe(method(picked:))]
        fn picked(&self, sender: Option<&AnyObject>) {
            let tag = sender
                .and_then(|s| s.downcast_ref::<NSMenuItem>())
                .map(|i| i.tag())
                .unwrap_or(0);
            let action = ACTIONS.lock().expect("lock").get(&tag).cloned();
            if let Some(action) = action {
                gui::off_main(move || run_action(action));
            }
        }
    }
);

impl MenuTarget {
    fn new() -> Retained<Self> {
        let mtm = MainThreadMarker::new().expect("main thread");
        let this = Self::alloc(mtm).set_ivars(TargetIvars);
        unsafe { msg_send![super(this), init] }
    }
}

/// The menu for `state`, matching Linux and Windows.
pub fn menu_items(state: &State, now: u64) -> Vec<Item> {
    let mut items = Vec::new();
    for d in &state.devices {
        if d.confirmed {
            items.push(Item::Phone {
                label: describe(d, now),
                items: phone_menu(d),
            });
        } else {
            items.push(Item::Action {
                label: format!("{}…", describe(d, now)),
                action: Action::Open,
                enabled: true,
            });
        }
    }
    if state.devices.is_empty() {
        items.push(Item::Label("No phone paired yet".into()));
    }
    if state.pairing.open {
        items.push(Item::Label(format!(
            "Pairing code: {}",
            spaced(&state.pairing.code)
        )));
    }
    items.push(Item::Separator);
    items.push(Item::Action {
        label: "Open Tawam".into(),
        action: Action::Open,
        enabled: true,
    });
    if !state.pairing.open {
        items.push(Item::Action {
            label: "Pair a phone…".into(),
            action: Action::Pair,
            enabled: true,
        });
    }
    items.push(Item::Separator);
    items.push(Item::Action {
        label: "Quit Tawam".into(),
        action: Action::Quit,
        enabled: true,
    });
    items
}

fn phone_menu(d: &crate::dbus::Device) -> Vec<Item> {
    let id = d.id.clone();
    vec![
        Item::Action {
            label: "Send files…".into(),
            action: Action::SendFiles(id.clone()),
            enabled: true,
        },
        Item::Action {
            label: "Send a link…".into(),
            action: Action::SendLink(id.clone()),
            enabled: true,
        },
        Item::Action {
            label: "Call on phone…".into(),
            action: Action::Call(id.clone()),
            enabled: true,
        },
        Item::Action {
            label: "Send clipboard".into(),
            action: Action::SendClipboard(id.clone()),
            enabled: d.connected,
        },
        Item::Separator,
        Item::Action {
            label: "Show screen".into(),
            action: Action::Mirror(id.clone()),
            enabled: d.connected,
        },
        Item::Action {
            label: "Use as webcam".into(),
            action: Action::Camera(id),
            enabled: d.connected,
        },
    ]
}

fn describe(d: &crate::dbus::Device, now: u64) -> String {
    if !d.confirmed {
        format!("{} ({}) is waiting for you to allow it", d.name, d.short_id)
    } else if d.connected {
        format!("{}: connected", d.name)
    } else if d.last_seen > 0 {
        format!(
            "{}: last seen {}",
            d.name,
            ago(now.saturating_sub(d.last_seen))
        )
    } else {
        format!("{}: not connected", d.name)
    }
}

fn tooltip(state: &State, now: u64) -> String {
    let mut lines: Vec<String> = state.devices.iter().map(|d| describe(d, now)).collect();
    if lines.is_empty() {
        lines.push("No phone paired yet".into());
    }
    if state.pairing.open {
        lines.push(format!("Pairing code: {}", spaced(&state.pairing.code)));
    }
    lines.join("\n")
}

fn spaced(code: &str) -> String {
    if code.len() == 6 {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_string()
    }
}

fn ago(secs: u64) -> String {
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86400 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbus::{Device, Pairing};

    fn phone(name: &str, confirmed: bool, connected: bool, last_seen: u64) -> Device {
        Device {
            name: name.into(),
            short_id: "AB12".into(),
            id: name.into(),
            confirmed,
            connected,
            last_seen,
            ..Default::default()
        }
    }

    #[test]
    fn menu_matches_the_other_desktops() {
        let state = State {
            devices: vec![
                phone("Pixel", true, true, 10_000),
                phone("Galaxy", true, false, 10_000 - 300),
                phone("New", false, true, 10_000),
            ],
            pairing: Pairing::default(),
            ..Default::default()
        };
        let items = menu_items(&state, 10_000);
        match &items[0] {
            Item::Phone { label, items } => {
                assert_eq!(label, "Pixel: connected");
                assert!(items.iter().any(|i| matches!(
                    i,
                    Item::Action {
                        label,
                        enabled: true,
                        ..
                    } if label == "Send clipboard"
                )));
                assert!(items.iter().any(|i| matches!(
                    i,
                    Item::Action {
                        label,
                        enabled: true,
                        action: Action::Mirror(_),
                    } if label == "Show screen"
                )));
                assert!(items.iter().any(|i| matches!(
                    i,
                    Item::Action {
                        label,
                        enabled: true,
                        action: Action::Camera(_),
                    } if label == "Use as webcam"
                )));
            }
            other => panic!("{other:?}"),
        }
        match &items[1] {
            Item::Phone { items, .. } => assert!(items.iter().any(|i| matches!(
                i,
                Item::Action { label, enabled: false, .. } if label == "Show screen"
            ))),
            other => panic!("{other:?}"),
        }
        assert!(items.iter().any(|i| matches!(
            i,
            Item::Action { label, .. } if label == "New (AB12) is waiting for you to allow it…"
        )));
        assert!(items.iter().any(|i| matches!(
            i,
            Item::Action { label, .. } if label == "Open Tawam"
        )));
    }

    #[test]
    fn an_iphone_has_its_screen_and_camera_while_connected() {
        let mut iphone = phone("iPhone", true, true, 10_000);
        iphone.platform = "ios".into();
        let items = phone_menu(&iphone);
        for (label, works) in [("Show screen", true), ("Use as webcam", true)] {
            assert!(items.iter().any(|i| matches!(
                i,
                Item::Action { label: l, enabled, .. } if l == label && *enabled == works
            )));
        }
        iphone.connected = false;
        let items = phone_menu(&iphone);
        for (label, works) in [("Show screen", false), ("Use as webcam", false)] {
            assert!(items.iter().any(|i| matches!(
                i,
                Item::Action { label: l, enabled, .. } if l == label && *enabled == works
            )));
        }
    }
}
