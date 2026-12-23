//! Tawam's icon in the Windows notification area, owned by `tawamd` so it
//! stays with the window closed. Click: open the window. Right-click: the
//! phones and what to do with them, as in the Linux tray (`src/tray.rs`).

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, HICON, HMENU,
    LR_DEFAULTCOLOR, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, PostMessageW,
    RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SetForegroundWindow,
    TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP, WM_CONTEXTMENU, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::daemon::{Daemon, unix_now};
use crate::dbus::{Device, State};

/// The icon's callback message.
const WM_TRAY: u32 = WM_APP + 1;
/// Posted when the tooltip should be read again.
const WM_REFRESH: u32 = WM_APP + 2;

/// How often "last seen" in the tooltip refreshes with nothing else changing.
const REFRESH: Duration = Duration::from_secs(60);

/// The small drawing, whose mark is big enough to read at the tray's 16 pixels.
const ICON: &[u8] = include_bytes!("../../../packaging/flatpak/icons/32x32/app.tawam.Desktop.png");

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

/// Keeps the icon up; it goes when `tawamd` exits.
pub struct Handle {
    window: isize,
}

impl Drop for Handle {
    fn drop(&mut self) {
        // Its thread takes the icon down.
        let window = HWND(self.window as *mut _);
        let _ = unsafe { PostMessageW(Some(window), WM_TRAY, WPARAM(0), LPARAM(-1)) };
    }
}

struct Tray {
    window: HWND,
    daemon: Arc<Daemon>,
    quit: Arc<Notify>,
    runtime: tokio::runtime::Handle,
    icon: HICON,
    /// Explorer says this when the taskbar comes back (it restarted).
    taskbar_created: u32,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// Shows the icon and keeps its tooltip current. `None` if it can't (logged).
pub async fn show(daemon: Arc<Daemon>, quit: Arc<Notify>) -> Option<Handle> {
    let runtime = tokio::runtime::Handle::current();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let thread_daemon = daemon.clone();
    let spawned = std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || {
            let window = match create_window() {
                Ok(window) => window,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let tray = Tray {
                window,
                daemon: thread_daemon,
                quit,
                runtime,
                icon: load_icon(),
                taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
            };
            tray.notify(NIM_ADD);
            TRAY.with(|t| *t.borrow_mut() = Some(tray));
            let _ = ready_tx.send(Ok(window.0 as isize));
            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                unsafe { DispatchMessageW(&msg) };
            }
        });
    if let Err(e) = spawned {
        daemon.log(format!("no tray icon: {e}"));
        return None;
    }
    let window = match ready_rx.recv() {
        Ok(Ok(window)) => window,
        Ok(Err(e)) => {
            daemon.log(format!("no tray icon: {e}"));
            return None;
        }
        Err(_) => return None,
    };
    let weak = Arc::downgrade(&daemon);
    tokio::spawn(async move {
        let Some(mut changes) = weak.upgrade().map(|d| d.subscribe()) else {
            return;
        };
        loop {
            tokio::select! {
                changed = changes.changed() => if changed.is_err() { break },
                _ = tokio::time::sleep(REFRESH) => {}
            }
            let window = HWND(window as *mut _);
            if unsafe { PostMessageW(Some(window), WM_REFRESH, WPARAM(0), LPARAM(0)) }.is_err() {
                break;
            }
        }
    });
    Some(Handle { window })
}

fn create_window() -> Result<HWND, String> {
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let class = w!("TawamTray");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        // A hidden top-level window: the menu needs one to belong to.
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("Tawam"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|e| e.to_string())
    }
}

fn load_icon() -> HICON {
    unsafe {
        let (cx, cy) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        CreateIconFromResourceEx(ICON, true, 0x0003_0000, cx, cy, LR_DEFAULTCOLOR)
            .unwrap_or_default()
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let handled = TRAY.with(|t| {
        let tray = t.borrow();
        let tray = tray.as_ref()?;
        match msg {
            WM_TRAY if lparam.0 == -1 => {
                tray.notify(NIM_DELETE);
                unsafe { windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0) };
            }
            WM_TRAY => match lparam.0 as u32 {
                WM_LBUTTONUP => tray.act(Action::Open),
                WM_RBUTTONUP | WM_CONTEXTMENU => tray.menu(),
                _ => {}
            },
            WM_REFRESH => tray.notify(NIM_MODIFY),
            m if m == tray.taskbar_created => tray.notify(NIM_ADD),
            _ => return None,
        }
        Some(LRESULT(0))
    });
    handled.unwrap_or_else(|| unsafe { DefWindowProcW(window, msg, wparam, lparam) })
}

impl Tray {
    /// Adds, updates or removes the icon, with the tooltip as of now.
    fn notify(&self, op: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE) {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        let tip: Vec<u16> = tooltip(&self.daemon.state(), unix_now())
            .encode_utf16()
            .take(data.szTip.len() - 1)
            .collect();
        data.szTip[..tip.len()].copy_from_slice(&tip);
        let _ = unsafe { Shell_NotifyIconW(op, &data) };
    }

    fn menu(&self) {
        let state = self.daemon.state();
        let mut actions: Vec<Action> = Vec::new();
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let mut add = |menu: HMENU, label: &str, action: Action, enabled: bool| {
                actions.push(action);
                let flags = if enabled {
                    MF_STRING
                } else {
                    MF_STRING | MF_GRAYED
                };
                let _ = AppendMenuW(menu, flags, actions.len(), &HSTRING::from(label));
            };
            for d in state.devices.iter().filter(|d| d.confirmed) {
                let Ok(sub) = CreatePopupMenu() else { continue };
                let id = d.id.clone();
                add(sub, "Send files…", Action::SendFiles(id.clone()), true);
                add(sub, "Send a link…", Action::SendLink(id.clone()), true);
                add(sub, "Call on phone…", Action::Call(id.clone()), true);
                add(
                    sub,
                    "Send clipboard",
                    Action::SendClipboard(id.clone()),
                    d.connected,
                );
                let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                // An iPhone sends its camera, not its screen.
                let screen = d.connected && d.platform != "ios";
                add(sub, "Show screen", Action::Mirror(id.clone()), screen);
                add(sub, "Use as webcam", Action::Camera(id), d.connected);
                let label = HSTRING::from(describe(d, unix_now()));
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, &label);
            }
            if !state.devices.is_empty() {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            }
            add(menu, "Pair a phone…", Action::Pair, true);
            add(menu, "Open Tawam", Action::Open, true);
            add(menu, "Quit Tawam", Action::Quit, true);

            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            // Without this the menu stays open when clicking elsewhere.
            let _ = SetForegroundWindow(self.window);
            let picked = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                at.x,
                at.y,
                None,
                self.window,
                None,
            );
            let _ = DestroyMenu(menu);
            if let Some(action) = (picked.0 as usize)
                .checked_sub(1)
                .and_then(|i| actions.get(i))
            {
                self.act(action.clone());
            }
        }
    }

    fn act(&self, action: Action) {
        let _entered = self.runtime.enter();
        let daemon = &self.daemon;
        match action {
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
            Action::Quit => self.quit.notify_one(),
        }
    }
}

/// "Tawam", then a line per phone; Windows cuts it at 127 characters.
fn tooltip(state: &State, now: u64) -> String {
    let mut lines = vec!["Tawam".to_string()];
    lines.extend(state.devices.iter().map(|d| describe(d, now)));
    if state.devices.is_empty() {
        lines.push("No phone paired yet".into());
    }
    lines.join("\n")
}

/// How a phone is doing, in words.
fn describe(d: &Device, now: u64) -> String {
    if !d.confirmed {
        format!("{} is waiting for you to allow it", d.name)
    } else if d.connected {
        format!("{}: connected", d.name)
    } else if d.last_seen > 0 {
        let secs = now.saturating_sub(d.last_seen);
        let ago = match secs {
            0..60 => "just now".to_string(),
            60..3600 => format!("{} min ago", secs / 60),
            3600..86400 => format!("{} h ago", secs / 3600),
            _ => format!("{} days ago", secs / 86400),
        };
        format!("{}: last seen {ago}", d.name)
    } else {
        format!("{}: not connected", d.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_names_each_phone() {
        let state = State {
            devices: vec![Device {
                name: "Pixel".into(),
                confirmed: true,
                connected: false,
                last_seen: 1000,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            tooltip(&state, 1000 + 300),
            "Tawam\nPixel: last seen 5 min ago"
        );
        assert_eq!(tooltip(&State::default(), 0), "Tawam\nNo phone paired yet");
    }
}
