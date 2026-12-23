//! The status icon (StatusNotifierItem), owned by `tawamd` so it stays while
//! the window is closed. Plasma shows it out of the box; GNOME only with the
//! AppIndicator extension, so it's optional: everything it offers is also in
//! the window.
//!
//! The icon is the app icon (the mark on blue), drawn here at each size. While
//! no phone is connected, the second dot is a hollow ring, as in the app.

use std::sync::Arc;
use std::time::Duration;

use ksni::{
    Handle, Icon, MenuItem, Status, ToolTip, TrayMethods,
    menu::{StandardItem, SubMenu},
};
use tokio::sync::Notify;

use crate::daemon::{Daemon, unix_now};
use crate::dbus::State;

/// How often the tooltip's "last seen" times refresh with nothing else changing.
const REFRESH: Duration = Duration::from_secs(60);

/// Shows the icon and keeps it current. `open_app` is the command that opens
/// the window; Quit notifies `quit`. `None` if the session has no tray (GNOME
/// without the AppIndicator extension), which is logged.
pub async fn show(daemon: Arc<Daemon>, quit: Arc<Notify>) -> Option<Handle<Tray>> {
    let on_action = {
        let daemon = daemon.clone();
        Arc::new(move |action| match action {
            Action::Open => daemon.open_window(),
            Action::Pair => {
                if let Err(e) = daemon.start_pairing() {
                    daemon.log(format!("tray: can't open pairing: {e}"));
                }
                daemon.open_window();
            }
            Action::SendFiles(id) => {
                if let Err(e) = daemon.pick_and_send(&id) {
                    daemon.log(format!("tray: can't send files: {e}"));
                }
            }
            Action::SendClipboard(id) => daemon.send_clipboard_noted(&id),
            Action::SendLink(id) => {
                if let Err(e) = daemon.open_send_link(&id) {
                    daemon.log(format!("tray: can't open the link window: {e}"));
                }
            }
            Action::Call(id) => {
                if let Err(e) = daemon.open_call(&id) {
                    daemon.log(format!("tray: can't open the call window: {e}"));
                }
            }
            Action::Mirror(id) => {
                if let Err(e) = daemon.open_mirror(&id) {
                    daemon.log(format!("tray: can't show the screen: {e}"));
                }
            }
            Action::Camera(id) => {
                if let Err(e) = daemon.open_camera(&id) {
                    daemon.log(format!("tray: can't use the camera: {e}"));
                }
            }
            Action::Quit => quit.notify_one(),
        })
    };
    let tray = Tray {
        state: daemon.state(),
        now: unix_now(),
        on_action,
    };
    let handle = match tray.spawn().await {
        Ok(handle) => handle,
        Err(e) => {
            daemon.log(format!(
                "no tray icon ({e}); on GNOME it needs the AppIndicator extension"
            ));
            return None;
        }
    };
    let updates = handle.clone();
    tokio::spawn(async move {
        let mut changes = daemon.subscribe();
        loop {
            tokio::select! {
                changed = changes.changed() => if changed.is_err() { break },
                _ = tokio::time::sleep(REFRESH) => {}
            }
            let (state, now) = (daemon.state(), unix_now());
            if updates
                .update(move |t| (t.state, t.now) = (state, now))
                .await
                .is_none()
            {
                break;
            }
        }
    });
    Some(handle)
}

/// What the user picked in the tray.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Open the Tawam window.
    Open,
    /// Open a pairing window, then the Tawam window to show the code.
    Pair,
    /// Pick files and send them to this phone (device ID).
    SendFiles(String),
    /// Send what's on the clipboard to this phone now.
    SendClipboard(String),
    /// Open a small window to type a link for this phone.
    SendLink(String),
    /// Open a small window to send this phone a number to call.
    Call(String),
    /// Show this phone's screen in a window.
    Mirror(String),
    /// Use this phone's camera as a webcam.
    Camera(String),
    /// Stop `tawamd`.
    Quit,
}

pub struct Tray {
    pub state: State,
    /// Unix time, for "last seen 5 min ago".
    pub now: u64,
    pub on_action: Arc<dyn Fn(Action) + Send + Sync>,
}

impl Tray {
    fn connected(&self) -> bool {
        self.state
            .devices
            .iter()
            .any(|d| d.connected && d.confirmed)
    }

    fn waiting(&self) -> bool {
        self.state.devices.iter().any(|d| !d.confirmed)
    }

    /// How a phone is doing, in words.
    fn describe(&self, d: &crate::dbus::Device) -> String {
        if !d.confirmed {
            format!("{} ({}) is waiting for you to allow it", d.name, d.short_id)
        } else if d.connected {
            format!("{}: connected", d.name)
        } else if d.last_seen > 0 {
            format!(
                "{}: last seen {}",
                d.name,
                ago(self.now.saturating_sub(d.last_seen))
            )
        } else {
            format!("{}: not connected", d.name)
        }
    }

    /// One line per phone, then the pairing window if open.
    fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .state
            .devices
            .iter()
            .map(|d| self.describe(d))
            .collect();
        if lines.is_empty() {
            lines.push("No phone paired yet".into());
        }
        if self.state.pairing.open {
            lines.push(format!(
                "Pairing code: {}",
                spaced(&self.state.pairing.code)
            ));
        }
        lines
    }

    /// A paired phone's submenu: what can be done with it, the live ones
    /// only while it's connected.
    fn phone_menu(&self, d: &crate::dbus::Device) -> MenuItem<Self> {
        // An iPhone sends its camera, not its screen.
        let screen = d.connected && d.platform != "ios";
        let item = |label: &str, icon: &str, action: Action, enabled: bool| -> MenuItem<Self> {
            StandardItem {
                label: label.into(),
                icon_name: icon.into(),
                enabled,
                activate: Self::act(action),
                ..Default::default()
            }
            .into()
        };
        let id = d.id.clone();
        SubMenu {
            label: self.describe(d),
            icon_name: if d.connected {
                "phone".into()
            } else {
                "phone-disconnected".into()
            },
            submenu: vec![
                item(
                    "Send files…",
                    "document-send",
                    Action::SendFiles(id.clone()),
                    true,
                ),
                item(
                    "Send a link…",
                    "insert-link",
                    Action::SendLink(id.clone()),
                    true,
                ),
                item(
                    "Call on phone…",
                    "call-start",
                    Action::Call(id.clone()),
                    true,
                ),
                item(
                    "Send clipboard",
                    "edit-paste",
                    Action::SendClipboard(id.clone()),
                    d.connected,
                ),
                MenuItem::Separator,
                item(
                    "Show screen",
                    "video-display",
                    Action::Mirror(id.clone()),
                    screen,
                ),
                item(
                    "Use as webcam",
                    "camera-web",
                    Action::Camera(id),
                    d.connected,
                ),
            ],
            ..Default::default()
        }
        .into()
    }

    fn act(action: Action) -> Box<dyn Fn(&mut Self) + Send + Sync> {
        Box::new(move |tray: &mut Self| (tray.on_action)(action.clone()))
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "app.tawam.Desktop".into()
    }

    fn title(&self) -> String {
        "Tawam".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Communications
    }

    fn status(&self) -> Status {
        if self.waiting() {
            Status::NeedsAttention
        } else {
            Status::Active
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let connected = self.connected();
        [22, 32, 48, 64]
            .into_iter()
            .map(|size| icon(size, connected))
            .collect()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Tawam".into(),
            description: self.lines().join("\n"),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        (self.on_action)(Action::Open);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = Vec::new();
        let label = |label: String| -> MenuItem<Self> {
            StandardItem {
                label,
                enabled: false,
                ..Default::default()
            }
            .into()
        };
        for d in &self.state.devices {
            if d.confirmed {
                items.push(self.phone_menu(d));
            } else {
                // Allowing it takes the window, which shows its ID.
                items.push(
                    StandardItem {
                        label: format!("{}…", self.describe(d)),
                        icon_name: "dialog-warning".into(),
                        activate: Self::act(Action::Open),
                        ..Default::default()
                    }
                    .into(),
                );
            }
        }
        if self.state.devices.is_empty() {
            items.push(label("No phone paired yet".into()));
        }
        if self.state.pairing.open {
            items.push(label(format!(
                "Pairing code: {}",
                spaced(&self.state.pairing.code)
            )));
        }
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Open Tawam".into(),
                icon_name: "window-new".into(),
                activate: Self::act(Action::Open),
                ..Default::default()
            }
            .into(),
        );
        if !self.state.pairing.open {
            items.push(
                StandardItem {
                    label: "Pair a phone…".into(),
                    icon_name: "list-add".into(),
                    activate: Self::act(Action::Pair),
                    ..Default::default()
                }
                .into(),
            );
        }
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Quit Tawam".into(),
                icon_name: "application-exit".into(),
                activate: Self::act(Action::Quit),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

/// "123456" → "123 456", as the window shows it.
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

// The app icon (brand/icon-small.svg): a rounded blue square, the mark in a
// 100-unit box scaled by 8.2 inside a 1024-unit icon. Geometry from
// scripts/brand.py.
const BLUE: [u8; 3] = [0x1F, 0x66, 0xE5];
const WHITE: [u8; 3] = [0xFF, 0xFF, 0xFF];
const MINT: [u8; 3] = [0x8C, 0xE8, 0xC8];
const BOWL_HALF_WIDTH: f32 = 5.5;
const DOTS: [(f32, f32); 2] = [(39.0, 33.0), (61.0, 33.0)];
const DOT_R: f32 = 9.0;
/// The offline ring's inner radius.
const RING_INNER: f32 = 5.5;

/// The bowl, "M10 49 Q12 71 44 71 L62 71 Q88 71 90 33", as a polyline.
fn bowl() -> Vec<(f32, f32)> {
    let quad = |p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)| {
        (0..=16).map(move |i| {
            let t = i as f32 / 16.0;
            let u = 1.0 - t;
            (
                u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0,
                u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1,
            )
        })
    };
    quad((10.0, 49.0), (12.0, 71.0), (44.0, 71.0))
        .chain(quad((62.0, 71.0), (88.0, 71.0), (90.0, 33.0)))
        .collect()
}

fn segment_distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy).max(f32::EPSILON))
        .clamp(0.0, 1.0);
    ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dy).powi(2)).sqrt()
}

/// One icon, ARGB32 in network byte order, 4×4 supersampled.
fn icon(size: i32, connected: bool) -> Icon {
    const SS: i32 = 4;
    let bowl = bowl();
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (mut a, mut rgb) = (0.0f32, [0.0f32; 3]);
            for sy in 0..SS {
                for sx in 0..SS {
                    // Position in the 1024-unit icon, then in the mark's 100-unit box.
                    let ix = (x as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32 * 1024.0;
                    let iy = (y as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32 * 1024.0;
                    if !in_rounded_square(ix, iy) {
                        continue;
                    }
                    let p = ((ix - 102.0) / 8.2, (iy - 102.0) / 8.2);
                    let d2 = ((p.0 - DOTS[1].0).powi(2) + (p.1 - DOTS[1].1).powi(2)).sqrt();
                    let color = if bowl
                        .windows(2)
                        .any(|s| segment_distance(p, s[0], s[1]) <= BOWL_HALF_WIDTH)
                        || ((p.0 - DOTS[0].0).powi(2) + (p.1 - DOTS[0].1).powi(2)).sqrt() <= DOT_R
                    {
                        WHITE
                    } else if d2 <= DOT_R && (connected || d2 >= RING_INNER) {
                        if connected { MINT } else { WHITE }
                    } else {
                        BLUE
                    };
                    a += 1.0;
                    for (c, v) in rgb.iter_mut().zip(color) {
                        *c += v as f32;
                    }
                }
            }
            let n = (SS * SS) as f32;
            let alpha = a / n;
            let channel = |c: f32| if a > 0.0 { (c / a).round() as u8 } else { 0 };
            data.extend([
                (alpha * 255.0).round() as u8,
                channel(rgb[0]),
                channel(rgb[1]),
                channel(rgb[2]),
            ]);
        }
    }
    Icon {
        width: size,
        height: size,
        data,
    }
}

/// The icon's background: 1024 units, corner radius 230.
fn in_rounded_square(x: f32, y: f32) -> bool {
    const R: f32 = 230.0;
    if !(0.0..1024.0).contains(&x) || !(0.0..1024.0).contains(&y) {
        return false;
    }
    let cx = x.clamp(R, 1024.0 - R);
    let cy = y.clamp(R, 1024.0 - R);
    (x - cx).powi(2) + (y - cy).powi(2) <= R * R
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbus::{Device, Pairing};

    fn tray(devices: Vec<Device>, pairing: Pairing) -> Tray {
        Tray {
            state: State {
                devices,
                pairing,
                ..Default::default()
            },
            now: 10_000,
            on_action: Arc::new(|_| {}),
        }
    }

    fn phone(name: &str, confirmed: bool, connected: bool, last_seen: u64) -> Device {
        Device {
            name: name.into(),
            short_id: "AB12".into(),
            confirmed,
            connected,
            last_seen,
            ..Default::default()
        }
    }

    #[test]
    fn describes_each_phone() {
        let t = tray(
            vec![
                phone("Pixel", true, true, 10_000),
                phone("Galaxy", true, false, 10_000 - 300),
                phone("New", false, true, 10_000),
            ],
            Pairing::default(),
        );
        assert_eq!(
            t.lines(),
            [
                "Pixel: connected",
                "Galaxy: last seen 5 min ago",
                "New (AB12) is waiting for you to allow it"
            ]
        );
        assert!(t.connected());
        assert_eq!(ksni::Tray::status(&t), Status::NeedsAttention);
        let menu = ksni::Tray::menu(&t);
        let subs: Vec<(String, Vec<(String, bool)>)> = menu
            .iter()
            .filter_map(|item| match item {
                MenuItem::SubMenu(m) => Some((
                    m.label.clone(),
                    m.submenu
                        .iter()
                        .filter_map(|i| match i {
                            MenuItem::Standard(s) => Some((s.label.clone(), s.enabled)),
                            _ => None,
                        })
                        .collect(),
                )),
                _ => None,
            })
            .collect();
        let all = |enabled| {
            vec![
                ("Send files…".to_string(), true),
                ("Send a link…".to_string(), true),
                ("Call on phone…".to_string(), true),
                ("Send clipboard".to_string(), enabled),
                ("Show screen".to_string(), enabled),
                ("Use as webcam".to_string(), enabled),
            ]
        };
        assert_eq!(
            subs,
            [
                ("Pixel: connected".to_string(), all(true)),
                ("Galaxy: last seen 5 min ago".to_string(), all(false)),
            ],
            "a submenu per confirmed phone; screen and camera while connected"
        );
        assert!(
            menu.iter().any(|item| matches!(item, MenuItem::Standard(s)
                if s.label == "New (AB12) is waiting for you to allow it…" && s.enabled)),
            "the waiting phone opens the window"
        );
    }

    #[test]
    fn an_iphone_has_its_camera_but_not_its_screen() {
        let iphone = Device {
            platform: "ios".into(),
            ..phone("iPhone", true, true, 10_000)
        };
        let t = tray(vec![iphone], Pairing::default());
        let menu = ksni::Tray::menu(&t);
        let Some(MenuItem::SubMenu(sub)) = menu.first() else {
            panic!("a submenu for the iPhone");
        };
        let enabled = |label: &str| {
            sub.submenu
                .iter()
                .any(|i| matches!(i, MenuItem::Standard(s) if s.label == label && s.enabled))
        };
        assert!(!enabled("Show screen"));
        assert!(enabled("Use as webcam"));
    }

    #[test]
    fn nothing_paired_and_pairing_open() {
        let pairing = Pairing {
            open: true,
            code: "123456".into(),
            ..Default::default()
        };
        let t = tray(vec![], pairing);
        assert_eq!(t.lines(), ["No phone paired yet", "Pairing code: 123 456"]);
        assert!(!t.connected());
        assert_eq!(ksni::Tray::status(&t), Status::Active);
    }

    #[test]
    fn icon_shows_the_second_dot_only_when_connected() {
        let pixel = |icon: &Icon, x: f32, y: f32| {
            let size = icon.width as f32;
            // Mark coordinates → pixel.
            let px = ((102.0 + x * 8.2) / 1024.0 * size) as i32;
            let py = ((102.0 + y * 8.2) / 1024.0 * size) as i32;
            let i = ((py * icon.width + px) * 4) as usize;
            [
                icon.data[i],
                icon.data[i + 1],
                icon.data[i + 2],
                icon.data[i + 3],
            ]
        };
        let (on, off) = (icon(64, true), icon(64, false));
        assert_eq!(on.data.len(), 64 * 64 * 4);
        assert_eq!(pixel(&on, 61.0, 33.0), [255, 0x8C, 0xE8, 0xC8], "mint dot");
        assert_eq!(
            pixel(&off, 61.0, 33.0),
            [255, 0x1F, 0x66, 0xE5],
            "hollow ring"
        );
        assert_eq!(pixel(&on, 39.0, 33.0), [255, 255, 255, 255], "first dot");
        assert_eq!(pixel(&on, 50.0, 71.0), [255, 255, 255, 255], "bowl");
        assert_eq!(on.data[0], 0, "transparent corner");
    }
}
