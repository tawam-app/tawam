//! The desktop clipboard, read and written in the background (no window, no
//! focus), with whichever backend this session allows (docs/clipboard.md):
//!
//! - [`wayland`]: the data-control protocol, `ext_data_control_manager_v1` or
//!   the older `zwlr_data_control_manager_v1`. KDE Plasma, wlroots compositors
//!   (Sway, Hyprland…), COSMIC.
//! - [`x11`]: the X11 `CLIPBOARD` selection, watched with XFixes. X11
//!   sessions, and GNOME on Wayland through Xwayland (Mutter keeps the two
//!   clipboards in step).
//! - [`windows`]: the Windows clipboard, watched from a message-only window.
//! - [`macos`]: the macOS pasteboard, polled (`changeCount`).
//!
//! Text and images. Each new copy goes to `on_change` (text when a copy offers
//! both: an app copying table cells often adds a picture of them);
//! [`Clipboard::set`] makes us the owner until someone else copies.
//!
//! Echo prevention: what we set carries a private type ([`MARKER`]), so our
//! own selection is recognised without reading it, and a change whose contents
//! equal the last ones we set or saw is dropped (clipboard managers like Klipper
//! re-offer the same text when the owner goes away). Password managers mark
//! secrets with `x-kde-passwordManagerHint`; those are never read.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use tawam_core::clipboard::{Clip, IMAGE_MIMES, Image};

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(windows)]
pub mod windows;
#[cfg(target_os = "linux")]
pub mod x11;

/// Offered alongside our own selections so we can tell them apart.
pub const MARKER: &str = "application/x-tawam-origin";
/// Set (to "secret") by KeePassXC and other password managers.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
const SECRET_HINT: &str = "x-kde-passwordManagerHint";
/// Text types, most preferred first: MIME types and X11's own names.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
const TEXT_MIMES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];
/// Larger texts are ignored rather than truncated.
pub const MAX_TEXT: usize = 1 << 20;

/// No backend works here; says why for each.
#[derive(Debug)]
pub struct ClipboardError(String);

impl std::fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ClipboardError {}

type OnChange = Arc<dyn Fn(Clip) + Send + Sync>;

pub enum Clipboard {
    #[cfg(target_os = "linux")]
    Wayland(wayland::Clipboard),
    #[cfg(target_os = "linux")]
    X11(x11::Clipboard),
    #[cfg(windows)]
    Windows(windows::Clipboard),
    #[cfg(target_os = "macos")]
    Macos(macos::Clipboard),
}

impl Clipboard {
    /// Starts watching with the first backend that works: Wayland
    /// data-control, else X11. `TAWAM_CLIPBOARD=x11` or `=wayland` picks one.
    /// The clipboard's content at startup is remembered but not reported.
    #[cfg(target_os = "linux")]
    pub fn watch(on_change: impl Fn(Clip) + Send + Sync + 'static) -> Result<Self, ClipboardError> {
        let on_change: OnChange = Arc::new(on_change);
        let only = std::env::var("TAWAM_CLIPBOARD").unwrap_or_default();
        let mut why = Vec::new();
        if only != "x11" {
            match wayland::Clipboard::watch(on_change.clone()) {
                Ok(c) => return Ok(Self::Wayland(c)),
                Err(e) => why.push(e),
            }
        }
        if only != "wayland" {
            match x11::Clipboard::watch(on_change) {
                Ok(c) => return Ok(Self::X11(c)),
                Err(e) => why.push(e),
            }
        }
        Err(ClipboardError(why.join("; ")))
    }

    /// Starts watching the Windows clipboard. The content at startup is
    /// remembered but not reported.
    #[cfg(windows)]
    pub fn watch(on_change: impl Fn(Clip) + Send + Sync + 'static) -> Result<Self, ClipboardError> {
        windows::Clipboard::watch(Arc::new(on_change))
            .map(Self::Windows)
            .map_err(ClipboardError)
    }

    /// Starts watching the macOS pasteboard. The content at startup is
    /// remembered but not reported.
    #[cfg(target_os = "macos")]
    pub fn watch(on_change: impl Fn(Clip) + Send + Sync + 'static) -> Result<Self, ClipboardError> {
        macos::Clipboard::watch(Arc::new(on_change))
            .map(Self::Macos)
            .map_err(ClipboardError)
    }

    /// Puts `clip` on the clipboard. We serve it until another app copies.
    pub fn set(&self, clip: Clip) {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.set(clip),
            #[cfg(target_os = "linux")]
            Self::X11(c) => c.set(clip),
            #[cfg(windows)]
            Self::Windows(c) => c.set(clip),
            #[cfg(target_os = "macos")]
            Self::Macos(c) => c.set(clip),
        }
    }

    /// What's on the clipboard now (text or an image), including what was
    /// there at startup; `None` when it holds something we don't read.
    pub fn current(&self) -> Option<Clip> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.current(),
            #[cfg(target_os = "linux")]
            Self::X11(c) => c.current(),
            #[cfg(windows)]
            Self::Windows(c) => c.current(),
            #[cfg(target_os = "macos")]
            Self::Macos(c) => c.current(),
        }
    }

    /// Whether copies are to go to `on_change`; off at first on macOS, where
    /// reading them for nothing may bother the user. The other backends always
    /// report, and the daemon drops what isn't wanted.
    #[cfg(target_os = "macos")]
    pub fn report(&self, on: bool) {
        let Self::Macos(c) = self;
        c.report(on);
    }

    /// Which backend, for the log: "ext data-control", "X11"…
    pub fn kind(&self) -> &'static str {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.kind(),
            #[cfg(target_os = "linux")]
            Self::X11(_) => "X11",
            #[cfg(windows)]
            Self::Windows(_) => "the Windows clipboard",
            #[cfg(target_os = "macos")]
            Self::Macos(_) => "the macOS pasteboard",
        }
    }
}

/// What a copy holds, as the bytes and the types to offer them as.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn offered(clip: Clip) -> (Arc<[u8]>, Vec<String>) {
    match clip {
        Clip::Text(text) => (
            text.into_bytes().into(),
            TEXT_MIMES.iter().map(|m| m.to_string()).collect(),
        ),
        Clip::Image(image) => (image.bytes, vec![image.mime]),
    }
}

/// The last contents we set or reported, by hash, to drop repeats; and
/// what's on the clipboard now, for sending it on request.
#[derive(Default)]
struct Recent {
    last: Mutex<Option<u64>>,
    current: Mutex<Option<Clip>>,
}

impl Recent {
    /// Remembers `bytes`; true if they differ from the last ones.
    fn note(&self, bytes: &[u8]) -> bool {
        let mut h = DefaultHasher::new();
        bytes.hash(&mut h);
        let hash = h.finish();
        self.last.lock().unwrap().replace(hash) != Some(hash)
    }

    /// What's on the clipboard now; `None` for what we don't read (secrets,
    /// files, nothing).
    fn keep(&self, clip: Option<Clip>) {
        *self.current.lock().unwrap() = clip;
    }

    fn current(&self) -> Option<Clip> {
        self.current.lock().unwrap().clone()
    }
}

/// What to do with a new selection, given the types it offers.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
#[derive(Debug, PartialEq)]
enum Verdict<'a> {
    Text(&'a str),
    Image(&'a str),
    Ours,
    Secret,
    Neither,
}

#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn verdict(mimes: &[String]) -> Verdict<'_> {
    if mimes.iter().any(|m| m == MARKER) {
        return Verdict::Ours;
    }
    if mimes.iter().any(|m| m == SECRET_HINT) {
        return Verdict::Secret;
    }
    let best = |wanted: &[&str]| {
        wanted
            .iter()
            .find_map(|want| mimes.iter().find(|m| m.eq_ignore_ascii_case(want)))
    };
    if let Some(m) = best(&TEXT_MIMES) {
        return Verdict::Text(m);
    }
    best(&IMAGE_MIMES).map_or(Verdict::Neither, |m| Verdict::Image(m))
}

/// The type to read from a selection offering `mimes`, whether it's an image,
/// and the most bytes to take; `None` to leave it alone (and then, unless it's
/// ours, nothing readable is on the clipboard).
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn wanted(mimes: &[String], recent: &Recent) -> Option<(String, bool, usize)> {
    let verdict = verdict(mimes);
    if matches!(verdict, Verdict::Secret | Verdict::Neither) {
        recent.keep(None);
    }
    match verdict {
        Verdict::Text(m) => Some((m.to_string(), false, MAX_TEXT)),
        Verdict::Image(m) => Some((
            m.to_ascii_lowercase(),
            true,
            tawam_core::clipboard::MAX_IMAGE,
        )),
        _ => None,
    }
}

/// A copy was read: report it unless it's a repeat (or what was there at startup).
fn deliver(
    on_change: &OnChange,
    recent: &Recent,
    mime: String,
    image: bool,
    bytes: Vec<u8>,
    initial: bool,
) {
    if bytes.is_empty() {
        recent.keep(None);
        return;
    }
    let new = recent.note(&bytes);
    let clip = if image {
        Clip::Image(Image {
            mime,
            bytes: bytes.into(),
        })
    } else {
        Clip::Text(String::from_utf8_lossy(&bytes).into_owned())
    };
    recent.keep(Some(clip.clone()));
    if new && !initial {
        on_change(clip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mimes(list: &[&str]) -> Vec<String> {
        list.iter().map(|m| m.to_string()).collect()
    }

    #[test]
    fn picks_the_best_type() {
        let offered = mimes(&[
            "image/png",
            "TEXT",
            "text/plain;charset=utf-8",
            "text/plain",
        ]);
        assert_eq!(verdict(&offered), Verdict::Text("text/plain;charset=utf-8"));
        assert_eq!(verdict(&mimes(&["STRING"])), Verdict::Text("STRING"));
        assert_eq!(
            verdict(&mimes(&["text/html", "image/jpeg", "image/png"])),
            Verdict::Image("image/png")
        );
        assert_eq!(
            verdict(&mimes(&["image/bmp", "text/html"])),
            Verdict::Neither
        );
    }

    #[test]
    fn skips_our_own_and_secrets() {
        assert_eq!(verdict(&mimes(&["text/plain", MARKER])), Verdict::Ours);
        assert_eq!(
            verdict(&mimes(&["text/plain", SECRET_HINT])),
            Verdict::Secret
        );
    }

    #[test]
    fn keeps_what_is_on_the_clipboard() {
        let recent = Recent::default();
        let reported = Arc::new(Mutex::new(Vec::new()));
        let on_change: OnChange = {
            let reported = reported.clone();
            Arc::new(move |clip| reported.lock().unwrap().push(clip))
        };
        let text = |s: &str| Some(Clip::Text(s.into()));
        // There at startup: kept, not reported.
        deliver(
            &on_change,
            &recent,
            "text/plain".into(),
            false,
            b"a".to_vec(),
            true,
        );
        assert_eq!(recent.current(), text("a"));
        assert!(reported.lock().unwrap().is_empty());
        deliver(
            &on_change,
            &recent,
            "text/plain".into(),
            false,
            b"b".to_vec(),
            false,
        );
        assert_eq!(recent.current(), text("b"));
        assert_eq!(reported.lock().unwrap().len(), 1);
        // A password: not read, and the old text isn't on the clipboard any more.
        assert_eq!(wanted(&mimes(&["text/plain", SECRET_HINT]), &recent), None);
        assert_eq!(recent.current(), None);
    }

    #[test]
    fn drops_repeats() {
        let recent = Recent::default();
        assert!(recent.note(b"a"));
        assert!(!recent.note(b"a"));
        assert!(recent.note(b"b"));
        assert!(recent.note(b"a"));
    }
}
