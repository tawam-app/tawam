//! Media players on macOS (docs/media.md).
//!
//! The phone's players show in the Mac's Now Playing (Control Center, the
//! menu bar, the media keys) through `MPNowPlayingInfoCenter` and
//! `MPRemoteCommandCenter`, from the embedded agent, which has the run loop
//! they need. A process has one Now Playing entry, so with several players
//! it shows the one that started playing last, else the one heard from last.
//!
//! The Mac's own players can't go to the phone: macOS has no public way to
//! read or control another app's player (MediaRemote is private), so
//! [`watch`] reports none and pausing for calls pauses nothing. Turning the
//! Mac down for calls is `crate::volume`.

use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, Once};

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{AnyThread, class, msg_send};
use objc2_app_kit::NSImage;
use objc2_foundation::{NSSize, NSString};
use tawam_core::media_control::Player as RemotePlayer;
use tawam_core::protocol::v1;

use crate::daemon::unix_ms;
use crate::macos::gui;

/// The Mac's players: there's no public API to see them.
#[derive(Clone)]
pub struct Players;

impl Players {
    pub async fn open() -> Result<Self, String> {
        Ok(Self)
    }
}

pub async fn pause_playing(_players: &Players) -> Vec<String> {
    Vec::new()
}

pub async fn resume(_players: &Players, _ids: &[String]) -> usize {
    0
}

pub async fn command(_players: &Players, _id: &str, _action: v1::MediaAction, _position_ms: i64) {}

/// Never reports any: other apps' players aren't visible on a Mac.
pub async fn watch(_players: Players, _changed: impl Fn(Vec<v1::MediaPlayer>) + Send + 'static) {}

pub type Commands = Arc<dyn Fn(v1::MediaAction, i64) + Send + Sync>;

/// A phone's player, while it's served.
struct Entry {
    key: u64,
    /// "Spotify on Pixel".
    identity: String,
    player: RemotePlayer,
    art: Option<PathBuf>,
    commands: Commands,
    /// When it last started playing, and was last heard from ([`Now::tick`]).
    played: u64,
    heard: u64,
}

/// Every phone's players, and which one Now Playing shows.
struct Now {
    entries: Vec<Entry>,
    next_key: u64,
    tick: u64,
}

static NOW: Mutex<Now> = Mutex::new(Now {
    entries: Vec::new(),
    next_key: 1,
    tick: 0,
});

/// What Now Playing shows.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    title: String,
    artist: String,
    album: String,
    duration_ms: i64,
    position_ms: i64,
    playing: bool,
    can_play: bool,
    can_pause: bool,
    can_next: bool,
    can_previous: bool,
    can_seek: bool,
    art: Option<PathBuf>,
}

/// The entry to show: the one that started playing last, else the one heard
/// from last.
fn pick(entries: &[Entry]) -> Option<&Entry> {
    entries
        .iter()
        .filter(|e| e.player.info.playing)
        .max_by_key(|e| e.played)
        .or_else(|| entries.iter().max_by_key(|e| e.heard))
}

fn shown(entry: &Entry, now_ms: i64) -> Shown {
    let info = &entry.player.info;
    Shown {
        title: info.title.clone(),
        // Where it plays, as Windows' flyout says it.
        artist: if info.artist.is_empty() {
            entry.identity.clone()
        } else {
            format!("{} · {}", info.artist, entry.identity)
        },
        album: info.album.clone(),
        duration_ms: info.duration_ms.max(0),
        position_ms: entry.player.position_ms(now_ms).max(0),
        playing: info.playing,
        can_play: info.can_play,
        can_pause: info.can_pause,
        can_next: info.can_next,
        can_previous: info.can_previous,
        can_seek: info.can_seek && info.duration_ms > 0,
        art: entry.art.clone(),
    }
}

/// Serves one of a phone's players in Now Playing, until dropped.
pub struct Served {
    key: u64,
}

impl Served {
    /// `_name` is for Linux, where it's the player's bus name.
    pub async fn start(
        _name: &str,
        identity: String,
        player: &RemotePlayer,
        art: Option<PathBuf>,
        commands: Commands,
    ) -> Result<Self, String> {
        if !gui::has_bundle() || !gui::running() {
            return Err("the phone's players need the Tawam app".into());
        }
        let key = {
            let mut now = NOW.lock().expect("lock");
            now.tick += 1;
            let key = now.next_key;
            now.next_key += 1;
            let tick = now.tick;
            now.entries.push(Entry {
                key,
                identity,
                player: player.clone(),
                art,
                commands,
                played: tick,
                heard: tick,
            });
            key
        };
        static COMMANDS: Once = Once::new();
        COMMANDS.call_once(|| gui::later(|_| install_commands()));
        refresh();
        Ok(Self { key })
    }

    pub async fn update(&self, player: &RemotePlayer, art: Option<PathBuf>) -> Result<(), String> {
        {
            let mut now = NOW.lock().expect("lock");
            now.tick += 1;
            let tick = now.tick;
            let Some(entry) = now.entries.iter_mut().find(|e| e.key == self.key) else {
                return Ok(());
            };
            if player.info.playing && !entry.player.info.playing {
                entry.played = tick;
            }
            entry.heard = tick;
            entry.player = player.clone();
            entry.art = art;
        }
        refresh();
        Ok(())
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        NOW.lock()
            .expect("lock")
            .entries
            .retain(|e| e.key != self.key);
        refresh();
    }
}

/// Shows the chosen player, on the main thread.
fn refresh() {
    gui::later(|_| {
        let shown = {
            let now = NOW.lock().expect("lock");
            pick(&now.entries).map(|e| shown(e, unix_ms()))
        };
        show(shown.as_ref());
    });
}

pub fn write_cover(dir: &Path, art_id: &str, art: &[u8]) -> Option<PathBuf> {
    let kind = image_kind(art)?;
    if art_id.is_empty() || !art_id.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let path = dir.join(format!("{art_id}.{kind}"));
    if !path.exists() {
        std::fs::create_dir_all(dir).ok()?;
        std::fs::write(&path, art).ok()?;
    }
    Some(path)
}

fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else {
        None
    }
}

/// There are no bus names on a Mac.
pub fn valid_name(_name: &str) -> bool {
    true
}

/// Loads MediaPlayer once. Not linked: this crate also ends up in the app's
/// static bridge library, whose link a `#[link]` here doesn't reach.
fn media_player() -> bool {
    static LOADED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOADED.get_or_init(|| {
        let path = c"/System/Library/Frameworks/MediaPlayer.framework/MediaPlayer";
        // SAFETY: a system framework, loaded and never unloaded.
        let loaded = !unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) }.is_null();
        if !loaded {
            eprintln!("now playing: can't load MediaPlayer");
        }
        loaded
    })
}

/// One of MediaPlayer's `NSString *const` keys.
fn key(name: &std::ffi::CStr) -> Option<&'static NSString> {
    if !media_player() {
        return None;
    }
    // SAFETY: the symbol, if there, is a constant pointer to an NSString that
    // lives as long as the framework, which stays loaded.
    unsafe {
        let symbol = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) as *const *const NSString;
        symbol.as_ref()?.as_ref()
    }
}

/// The keys of `nowPlayingInfo`.
struct Keys {
    title: &'static NSString,
    artist: &'static NSString,
    album: &'static NSString,
    duration: &'static NSString,
    artwork: &'static NSString,
    elapsed: &'static NSString,
    rate: &'static NSString,
}

impl Keys {
    fn load() -> Option<Keys> {
        Some(Keys {
            title: key(c"MPMediaItemPropertyTitle")?,
            artist: key(c"MPMediaItemPropertyArtist")?,
            album: key(c"MPMediaItemPropertyAlbumTitle")?,
            duration: key(c"MPMediaItemPropertyPlaybackDuration")?,
            artwork: key(c"MPMediaItemPropertyArtwork")?,
            elapsed: key(c"MPNowPlayingInfoPropertyElapsedPlaybackTime")?,
            rate: key(c"MPNowPlayingInfoPropertyPlaybackRate")?,
        })
    }
}

/// `MPNowPlayingPlaybackState`.
const PLAYING: usize = 1;
const PAUSED: usize = 2;
const STOPPED: usize = 3;

/// `MPRemoteCommandHandlerStatus`.
const SUCCESS: isize = 0;
const NO_SUCH_CONTENT: isize = 100;

fn class_named(name: &std::ffi::CStr) -> Option<&'static AnyClass> {
    if !media_player() {
        return None;
    }
    AnyClass::get(name)
}

fn number(value: f64) -> Retained<AnyObject> {
    // SAFETY: `numberWithDouble:` takes a double and returns an NSNumber.
    unsafe { msg_send![class!(NSNumber), numberWithDouble: value] }
}

/// Main thread only.
fn show(shown: Option<&Shown>) {
    let (Some(center_class), Some(keys)) = (class_named(c"MPNowPlayingInfoCenter"), Keys::load())
    else {
        return;
    };
    // SAFETY: the class's documented methods, with the argument types they
    // take; the dictionary's keys and values are NSStrings and NSNumbers.
    unsafe {
        let center: Retained<AnyObject> = msg_send![center_class, defaultCenter];
        let Some(shown) = shown else {
            let _: () = msg_send![&*center, setNowPlayingInfo: Option::<&AnyObject>::None];
            let _: () = msg_send![&*center, setPlaybackState: STOPPED];
            enable(None);
            return;
        };
        let info: Retained<AnyObject> = msg_send![class!(NSMutableDictionary), new];
        let set = |key: &NSString, value: &AnyObject| {
            let _: () = msg_send![&*info, setObject: value, forKey: key];
        };
        set(keys.title, &NSString::from_str(&shown.title));
        set(keys.artist, &NSString::from_str(&shown.artist));
        if !shown.album.is_empty() {
            set(keys.album, &NSString::from_str(&shown.album));
        }
        if shown.duration_ms > 0 {
            set(keys.duration, &number(shown.duration_ms as f64 / 1000.0));
        }
        set(keys.elapsed, &number(shown.position_ms as f64 / 1000.0));
        set(keys.rate, &number(if shown.playing { 1.0 } else { 0.0 }));
        if let Some(artwork) = shown.art.as_deref().and_then(artwork) {
            set(keys.artwork, &artwork);
        }
        let _: () = msg_send![&*center, setNowPlayingInfo: &*info];
        let state = if shown.playing { PLAYING } else { PAUSED };
        let _: () = msg_send![&*center, setPlaybackState: state];
    }
    enable(shown);
}

/// The cover, as Now Playing takes it.
fn artwork(path: &Path) -> Option<Retained<AnyObject>> {
    let class = class_named(c"MPMediaItemArtwork")?;
    let path = NSString::from_str(path.to_str()?);
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &path)?;
    let size: NSSize = image.size();
    let handler =
        RcBlock::new(move |_: NSSize| -> *mut NSImage { Retained::as_ptr(&image).cast_mut() });
    // SAFETY: `initWithBoundsSize:requestHandler:` (macOS 10.13.2) takes a
    // size and a block that returns an image; the block keeps the image.
    unsafe {
        let made: Allocated<AnyObject> = msg_send![class, alloc];
        msg_send![made, initWithBoundsSize: size, requestHandler: &*handler]
    }
}

/// What the media keys and Control Center can ask.
const COMMANDS: [v1::MediaAction; 6] = [
    v1::MediaAction::Play,
    v1::MediaAction::Pause,
    v1::MediaAction::PlayPause,
    v1::MediaAction::Next,
    v1::MediaAction::Previous,
    v1::MediaAction::Seek,
];

/// `MPRemoteCommandCenter`'s command for `action`.
fn command_object(action: v1::MediaAction) -> Option<Retained<AnyObject>> {
    let class = class_named(c"MPRemoteCommandCenter")?;
    // SAFETY: `sharedCommandCenter` and each command's getter take nothing
    // and return an object.
    unsafe {
        let center: Retained<AnyObject> = msg_send![class, sharedCommandCenter];
        let center = &*center;
        match action {
            v1::MediaAction::Play => msg_send![center, playCommand],
            v1::MediaAction::Pause => msg_send![center, pauseCommand],
            v1::MediaAction::PlayPause => msg_send![center, togglePlayPauseCommand],
            v1::MediaAction::Next => msg_send![center, nextTrackCommand],
            v1::MediaAction::Previous => msg_send![center, previousTrackCommand],
            v1::MediaAction::Seek => msg_send![center, changePlaybackPositionCommand],
            v1::MediaAction::Unspecified => None,
        }
    }
}

/// Sends what the media keys and Control Center ask to the shown player's
/// phone. Main thread, once.
fn install_commands() {
    for action in COMMANDS {
        let Some(command) = command_object(action) else {
            continue;
        };
        let handler = RcBlock::new(move |event: NonNull<AnyObject>| -> isize {
            let position_ms = if action == v1::MediaAction::Seek {
                // SAFETY: this command's events are
                // MPChangePlaybackPositionCommandEvents.
                let seconds: f64 = unsafe { msg_send![event.as_ref(), positionTime] };
                (seconds.max(0.0) * 1000.0) as i64
            } else {
                0
            };
            let commands = {
                let now = NOW.lock().expect("lock");
                pick(&now.entries).map(|e| e.commands.clone())
            };
            let Some(commands) = commands else {
                return NO_SUCH_CONTENT;
            };
            gui::off_main(move || commands(action, position_ms));
            SUCCESS
        });
        // SAFETY: `addTargetWithHandler:` takes a block from the event to a
        // status; the command center keeps it.
        unsafe {
            let _: Retained<AnyObject> = msg_send![&*command, addTargetWithHandler: &*handler];
        }
    }
    enable(None);
}

/// Greys out in Control Center what the shown player can't do.
fn enable(shown: Option<&Shown>) {
    let can = |action: v1::MediaAction| {
        shown.is_some_and(|s| match action {
            v1::MediaAction::Play => s.can_play,
            v1::MediaAction::Pause => s.can_pause,
            v1::MediaAction::PlayPause => s.can_play || s.can_pause,
            v1::MediaAction::Next => s.can_next,
            v1::MediaAction::Previous => s.can_previous,
            v1::MediaAction::Seek => s.can_seek,
            v1::MediaAction::Unspecified => false,
        })
    };
    for action in COMMANDS {
        if let Some(command) = command_object(action) {
            // SAFETY: `setEnabled:` takes a BOOL.
            unsafe {
                let _: () = msg_send![&*command, setEnabled: can(action)];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: u64, playing: bool, played: u64, heard: u64) -> Entry {
        Entry {
            key,
            identity: "Spotify on Pixel".into(),
            player: RemotePlayer {
                info: v1::MediaPlayer {
                    title: format!("Song {key}"),
                    playing,
                    ..Default::default()
                },
                art: None,
                received_at_ms: 0,
            },
            art: None,
            commands: Arc::new(|_, _| {}),
            played,
            heard,
        }
    }

    #[test]
    fn shows_what_started_playing_last_else_what_was_heard_last() {
        assert!(pick(&[]).is_none());
        let entries = [
            entry(1, true, 5, 9),
            entry(2, true, 7, 7),
            entry(3, false, 8, 10),
        ];
        assert_eq!(pick(&entries).unwrap().key, 2);
        let paused = [entry(1, false, 5, 9), entry(3, false, 8, 10)];
        assert_eq!(pick(&paused).unwrap().key, 3);
    }

    #[test]
    fn says_where_it_plays() {
        let mut e = entry(1, true, 1, 1);
        assert_eq!(shown(&e, 0).artist, "Spotify on Pixel");
        e.player.info.artist = "Fairuz".into();
        assert_eq!(shown(&e, 0).artist, "Fairuz · Spotify on Pixel");
        // Seeking needs a length.
        e.player.info.can_seek = true;
        assert!(!shown(&e, 0).can_seek);
        e.player.info.duration_ms = 1000;
        assert!(shown(&e, 0).can_seek);
    }

    #[test]
    fn now_playing_is_found_without_linking() {
        let keys = Keys::load().expect("MediaPlayer's keys");
        assert_eq!(keys.title.to_string(), "title");
        for class in [
            c"MPNowPlayingInfoCenter",
            c"MPRemoteCommandCenter",
            c"MPMediaItemArtwork",
        ] {
            assert!(class_named(class).is_some(), "{class:?}");
        }
    }

    #[test]
    fn covers_are_only_named_images() {
        let dir = tempfile::tempdir().unwrap();
        let png = b"\x89PNG\r\n\x1a\nrest";
        assert!(write_cover(dir.path(), "ab12", png).is_some());
        assert!(write_cover(dir.path(), "../x", png).is_none());
        assert!(write_cover(dir.path(), "ab12", b"GIF89a").is_none());
    }
}
