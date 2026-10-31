//! The desktop's media players on Windows (docs/media.md), what MPRIS is on
//! Linux (`src/mpris.rs`): Windows' media sessions, the ones its volume
//! flyout shows, are paused while a phone is in a call, read and watched to
//! show on the phone, and driven by the phone's buttons. Each phone's players
//! get a session of their own (a hidden window's media controls), so media
//! keys and the flyout reach them. `tawam_core::media_control` has the rules.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use tawam_core::media_control::{MAX_ART, MAX_PLAYERS, Player as RemotePlayer};
use tawam_core::protocol::v1;
use tokio::sync::{mpsc, oneshot};
use windows::ApplicationModel::AppInfo;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionMediaProperties as Properties,
    GlobalSystemMediaTransportControlsSessionPlaybackControls as Controls,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs,
    SystemMediaTransportControls, SystemMediaTransportControlsButton,
    SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, RandomAccessStreamReference};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::Win32::UI::Shell::{
    FOLDERID_AppsFolder, IShellItem, KF_FLAG_DEFAULT, SHCreateItemInKnownFolder,
    SIGDN_NORMALDISPLAY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, PostMessageW,
    PostQuitMessage, RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_DESTROY,
    WNDCLASSW,
};
use windows::core::{HSTRING, PWSTR, w};
use windows_future::IAsyncOperation;

use crate::win::files::take_string;

/// A session that doesn't answer in this long is left out.
const ANSWER_WITHIN: Duration = Duration::from_secs(2);
/// Sessions change in bursts (properties, then status): read them once settled.
const SETTLE: Duration = Duration::from_millis(300);
/// A position this far from where it should be by now is a seek.
const JUMP_MS: i64 = 2000;

/// Windows' media sessions, which the functions here take where Linux's take
/// the session bus.
#[derive(Clone)]
pub struct Players(Manager);

impl Players {
    pub async fn open() -> Result<Self, String> {
        blocking(|| Manager::RequestAsync()?.join())
            .await
            .map(Self)
            .map_err(|e| e.to_string())
    }
}

/// Runs `f` off the async threads (WinRT's `get` blocks), in the MTA.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> windows::core::Result<T> + Send + 'static,
) -> windows::core::Result<T> {
    let task = tokio::task::spawn_blocking(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        f()
    });
    match tokio::time::timeout(ANSWER_WITHIN, task).await {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => Err(windows::core::Error::new(E_FAIL, e.to_string())),
        Err(_) => Err(windows::core::Error::new(E_FAIL, "no answer")),
    }
}

/// The desktop's sessions: an ID (the app's, numbered if it has more than
/// one), the app's ID and the session. Tawam's own (phones' players) are left
/// out: a program's sessions are named after its file, whatever app ID it
/// sets.
fn sessions(manager: &Manager) -> Vec<(String, String, Session)> {
    let Ok(list) = manager.GetSessions() else {
        return Vec::new();
    };
    let own = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();
    for session in list {
        let Ok(app) = session.SourceAppUserModelId() else {
            continue;
        };
        let app = app.to_string();
        if app.eq_ignore_ascii_case(&own) {
            continue;
        }
        let n = seen.entry(app.clone()).or_default();
        *n += 1;
        let id = if *n == 1 {
            app.clone()
        } else {
            format!("{app}#{n}")
        };
        out.push((id, app, session));
    }
    out
}

fn find(manager: &Manager, id: &str) -> Option<Session> {
    sessions(manager)
        .into_iter()
        .find(|(i, _, _)| i == id)
        .map(|(_, _, s)| s)
}

fn status(session: &Session) -> Option<(Status, bool)> {
    let info = session.GetPlaybackInfo().ok()?;
    let can_pause = info
        .Controls()
        .and_then(|c| c.IsPauseEnabled())
        .unwrap_or(false);
    Some((info.PlaybackStatus().ok()?, can_pause))
}

/// Whether the session did it.
fn done(op: windows::core::Result<IAsyncOperation<bool>>) -> bool {
    op.and_then(|op| op.join()).unwrap_or(false)
}

/// Pauses every session that's playing; returns the ones it paused.
pub async fn pause_playing(players: &Players) -> Vec<String> {
    let manager = players.0.clone();
    blocking(move || {
        Ok(sessions(&manager)
            .into_iter()
            .filter(|(_, _, s)| status(s) == Some((Status::Playing, true)))
            .filter(|(_, _, s)| done(s.TryPauseAsync()))
            .map(|(id, _, _)| id)
            .collect())
    })
    .await
    .unwrap_or_default()
}

/// Plays again each of `ids` that's still paused (not ones the user stopped,
/// played or closed meanwhile). Returns how many.
pub async fn resume(players: &Players, ids: &[String]) -> usize {
    let manager = players.0.clone();
    let ids = ids.to_vec();
    blocking(move || {
        Ok(ids
            .iter()
            .filter_map(|id| find(&manager, id))
            .filter(|s| status(s).is_some_and(|(s, _)| s == Status::Paused))
            .filter(|s| done(s.TryPlayAsync()))
            .count())
    })
    .await
    .unwrap_or(0)
}

/// Does `action` to the desktop's session `id` (a command from a phone).
pub async fn command(players: &Players, id: &str, action: v1::MediaAction, position_ms: i64) {
    let manager = players.0.clone();
    let id = id.to_string();
    let _ = blocking(move || {
        let Some(s) = find(&manager, &id) else {
            return Ok(());
        };
        let op = match action {
            v1::MediaAction::Play => s.TryPlayAsync(),
            v1::MediaAction::Pause => s.TryPauseAsync(),
            v1::MediaAction::PlayPause => s.TryTogglePlayPauseAsync(),
            v1::MediaAction::Next => s.TrySkipNextAsync(),
            v1::MediaAction::Previous => s.TrySkipPreviousAsync(),
            v1::MediaAction::Seek => {
                s.TryChangePlaybackPositionAsync(position_ms.max(0).saturating_mul(10_000))
            }
            v1::MediaAction::Unspecified => return Ok(()),
        };
        done(op);
        Ok(())
    })
    .await;
}

/// Covers read from sessions' thumbnails, by track (a session sends the same
/// one many times).
#[derive(Default)]
struct Covers(Mutex<HashMap<String, Option<Arc<Vec<u8>>>>>);

impl Covers {
    fn get(&self, track: String, props: &Properties) -> Option<Arc<Vec<u8>>> {
        if let Some(cached) = self.0.lock().expect("lock").get(&track) {
            return cached.clone();
        }
        let art = thumbnail(props).map(Arc::new);
        let mut cache = self.0.lock().expect("lock");
        if cache.len() > 64 {
            cache.clear();
        }
        cache.insert(track, art.clone());
        art
    }
}

fn thumbnail(props: &Properties) -> Option<Vec<u8>> {
    let stream = props.Thumbnail().ok()?.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > MAX_ART as u64 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream).ok()?;
    reader.LoadAsync(size as u32).ok()?.join().ok()?;
    let mut bytes = vec![0; size as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    image_kind(&bytes).map(|_| bytes)
}

/// "jpg" or "png", if `bytes` start like one.
fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else {
        None
    }
}

/// Apps' names, by app ID, once looked up.
static NAMES: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// The name people know an app by: Windows' for a Store app, the Start
/// menu's for one whose ID its shortcut carries (Firefox's is a number), what
/// the running program calls itself ("msedge.exe" is Microsoft Edge), else
/// the program's file ("Spotify.exe" is Spotify).
fn app_name(app: &str) -> String {
    if let Some(name) = NAMES.lock().expect("lock").get(app) {
        return name.clone();
    }
    let name = store_name(app)
        .or_else(|| listed_name(app))
        .or_else(|| description(app))
        .unwrap_or_else(|| program_name(app));
    NAMES
        .lock()
        .expect("lock")
        .insert(app.to_string(), name.clone());
    name
}

fn store_name(app: &str) -> Option<String> {
    let info = AppInfo::GetFromAppUserModelId(&HSTRING::from(app)).ok()?;
    Some(info.DisplayInfo().ok()?.DisplayName().ok()?.to_string())
}

/// The Start menu's name for the app this ID is the shortcut's of.
fn listed_name(app: &str) -> Option<String> {
    let item: IShellItem = unsafe {
        SHCreateItemInKnownFolder(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, &HSTRING::from(app))
    }
    .ok()?;
    take_string(unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }.ok()?)
}

/// The description in the file of a running program named `file`.
fn description(file: &str) -> Option<String> {
    let path = running_path(file)?;
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()).ok()?;
        let mut value = std::ptr::null_mut();
        let mut len = 0u32;
        // The first language it has.
        if !VerQueryValueW(
            data.as_ptr().cast(),
            w!("\\VarFileInfo\\Translation"),
            &mut value,
            &mut len,
        )
        .as_bool()
            || len < 4
        {
            return None;
        }
        let [lang, page] = *(value as *const [u16; 2]);
        let key = HSTRING::from(format!(
            "\\StringFileInfo\\{lang:04x}{page:04x}\\FileDescription"
        ));
        if !VerQueryValueW(data.as_ptr().cast(), &key, &mut value, &mut len).as_bool() {
            return None;
        }
        let text = std::slice::from_raw_parts(value as *const u16, len as usize);
        let text = String::from_utf16_lossy(text);
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_string())
    }
}

/// Where a running program named `file` was started from.
fn running_path(file: &str) -> Option<HSTRING> {
    unsafe {
        let processes = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut path = None;
        let mut more = Process32FirstW(processes, &mut entry).is_ok();
        while more && path.is_none() {
            let end = entry.szExeFile.iter().position(|&c| c == 0);
            let name = String::from_utf16_lossy(&entry.szExeFile[..end.unwrap_or(0)]);
            if name.eq_ignore_ascii_case(file)
                && let Ok(process) = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    false,
                    entry.th32ProcessID,
                )
            {
                let mut buf = [0u16; 1024];
                let mut len = buf.len() as u32;
                if QueryFullProcessImageNameW(
                    process,
                    PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &mut len,
                )
                .is_ok()
                {
                    path = Some(HSTRING::from_wide(&buf[..len as usize]));
                }
                let _ = CloseHandle(process);
            }
            more = Process32NextW(processes, &mut entry).is_ok();
        }
        let _ = CloseHandle(processes);
        path
    }
}

/// "Spotify.exe" is Spotify.
fn program_name(app: &str) -> String {
    let file = app.rsplit(['\\', '/']).next().unwrap_or(app);
    file.strip_suffix(".exe")
        .or_else(|| file.strip_suffix(".EXE"))
        .unwrap_or(file)
        .to_string()
}

/// 100 ns ticks since 1601, as WinRT's `DateTime` counts.
fn ticks_now() -> i64 {
    const UNIX_EPOCH: i64 = 116_444_736_000_000_000;
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    UNIX_EPOCH + (since.as_nanos() / 100) as i64
}

/// The track's length and where it is now, in ms: a session says where it
/// was and when.
fn timeline(session: &Session, playing: bool) -> (i64, i64) {
    let Ok(t) = session.GetTimelineProperties() else {
        return (0, 0);
    };
    let ms = |span: windows::core::Result<TimeSpan>| span.map_or(0, |s| s.Duration / 10_000);
    let start = ms(t.StartTime());
    let duration = (ms(t.EndTime()) - start).max(0);
    if duration == 0 {
        return (0, 0);
    }
    let mut position = ms(t.Position()) - start;
    if playing
        && let Ok(at) = t.LastUpdatedTime()
        && at.UniversalTime > 0
    {
        position += ((ticks_now() - at.UniversalTime) / 10_000).max(0);
    }
    (duration, position.clamp(0, duration))
}

fn text(s: windows::core::Result<HSTRING>) -> String {
    s.map(|s| s.to_string()).unwrap_or_default()
}

/// The desktop's sessions now, as they go to phones.
fn snapshot(manager: &Manager, covers: &Covers) -> Vec<v1::MediaPlayer> {
    let mut players = Vec::new();
    for (id, app, session) in sessions(manager) {
        let Ok(props) = session
            .TryGetMediaPropertiesAsync()
            .and_then(|op| op.join())
        else {
            continue;
        };
        let Ok(info) = session.GetPlaybackInfo() else {
            continue;
        };
        let title = text(props.Title());
        let status = info.PlaybackStatus().unwrap_or(Status::Closed);
        if title.is_empty() || !matches!(status, Status::Playing | Status::Paused) {
            continue;
        }
        let playing = status == Status::Playing;
        let controls = info.Controls().ok();
        let can = |f: fn(&Controls) -> windows::core::Result<bool>| {
            controls.as_ref().and_then(|c| f(c).ok()).unwrap_or(false)
        };
        let (artist, album) = (text(props.Artist()), text(props.AlbumTitle()));
        let art = covers
            .get(format!("{id}\n{title}\n{artist}\n{album}"), &props)
            .map(|a| a.to_vec())
            .unwrap_or_default();
        let (duration_ms, position_ms) = timeline(&session, playing);
        players.push(v1::MediaPlayer {
            id,
            app_name: app_name(&app),
            title,
            artist,
            album,
            duration_ms,
            position_ms,
            playing,
            can_play: can(Controls::IsPlayEnabled),
            can_pause: can(Controls::IsPauseEnabled),
            can_next: can(Controls::IsNextEnabled),
            can_previous: can(Controls::IsPreviousEnabled),
            can_seek: can(Controls::IsPlaybackPositionEnabled),
            art,
            ..Default::default()
        });
    }
    // The playing ones first, so they're kept when there are too many.
    players.sort_by_key(|p| !p.playing);
    players.truncate(MAX_PLAYERS);
    players
}

/// Whether `now` says nothing new since `before`, read `elapsed_ms` ago: a
/// playing track's position moves on by itself, and only a jump is news.
fn same(before: &[v1::MediaPlayer], now: &[v1::MediaPlayer], elapsed_ms: i64) -> bool {
    before.len() == now.len()
        && before.iter().zip(now).all(|(a, b)| {
            let expected = a.position_ms + if a.playing { elapsed_ms } else { 0 };
            let a = v1::MediaPlayer {
                position_ms: b.position_ms,
                ..a.clone()
            };
            a == *b && (b.position_ms - expected).abs() <= JUMP_MS
        })
}

/// Event handlers on one session, removed when it's dropped.
struct Watched {
    session: Session,
    tokens: [i64; 3],
}

impl Watched {
    fn new(session: Session, tx: &mpsc::UnboundedSender<bool>) -> windows::core::Result<Self> {
        // A closure per event: each takes its own kind of arguments.
        macro_rules! on_change {
            () => {{
                let tx = tx.clone();
                TypedEventHandler::new(move |_, _| {
                    let _ = tx.send(false);
                    Ok(())
                })
            }};
        }
        let tokens = [
            session.MediaPropertiesChanged(&on_change!())?,
            session.PlaybackInfoChanged(&on_change!())?,
            session.TimelinePropertiesChanged(&on_change!())?,
        ];
        Ok(Self { session, tokens })
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        let [media, playback, timeline] = self.tokens;
        let _ = self.session.RemoveMediaPropertiesChanged(media);
        let _ = self.session.RemovePlaybackInfoChanged(playback);
        let _ = self.session.RemoveTimelinePropertiesChanged(timeline);
    }
}

/// Watches the desktop's sessions, calling `changed` with all of them once
/// at the start and whenever one changes.
pub async fn watch(players: Players, changed: impl Fn(Vec<v1::MediaPlayer>) + Send + 'static) {
    // true: the sessions came or went, so watch the new ones.
    let (tx, mut rx) = mpsc::unbounded_channel::<bool>();
    let manager = players.0;
    let sessions_tx = tx.clone();
    let Ok(token) = manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
        let _ = sessions_tx.send(true);
        Ok(())
    })) else {
        return;
    };
    let covers = Arc::new(Covers::default());
    let mut watched: Arc<Vec<Watched>> = Arc::new(Vec::new());
    let mut last: Option<(Vec<v1::MediaPlayer>, Instant)> = None;
    let mut rewatch = true;
    loop {
        if rewatch {
            let (m, tx, old) = (manager.clone(), tx.clone(), std::mem::take(&mut watched));
            watched = blocking(move || {
                drop(old);
                Ok(Arc::new(
                    sessions(&m)
                        .into_iter()
                        .filter_map(|(_, _, s)| Watched::new(s, &tx).ok())
                        .collect(),
                ))
            })
            .await
            .unwrap_or_default();
        }
        let (m, c) = (manager.clone(), covers.clone());
        if let Ok(players) = blocking(move || Ok(snapshot(&m, &c))).await {
            let news = last.as_ref().is_none_or(|(before, at)| {
                !same(before, &players, at.elapsed().as_millis() as i64)
            });
            if news {
                last = Some((players.clone(), Instant::now()));
                changed(players);
            }
        }
        let Some(sessions) = rx.recv().await else {
            break;
        };
        rewatch = sessions;
        // Take in the rest of the burst.
        let _ = tokio::time::timeout(SETTLE, async {
            while let Some(sessions) = rx.recv().await {
                rewatch |= sessions;
            }
        })
        .await;
    }
    let _ = manager.RemoveSessionsChanged(token);
}

/// What a phone's player sends back: `(action, position_ms)`.
pub type Commands = Arc<dyn Fn(v1::MediaAction, i64) + Send + Sync>;

/// One of a phone's players, served as a media session of its own: a hidden
/// window's media controls, on a thread of its own that pumps its messages.
pub struct Served {
    controls: SystemMediaTransportControls,
    /// The window's handle, to close it.
    window: isize,
    /// "Spotify on Pixel".
    identity: String,
}

impl Served {
    /// Serves `player`; `identity` is what the desktop calls it ("Spotify on
    /// Pixel"). `_name` is for Linux, where it's the player's bus name.
    pub async fn start(
        _name: &str,
        identity: String,
        player: &RemotePlayer,
        art: Option<PathBuf>,
        commands: Commands,
    ) -> Result<Self, String> {
        let (tx, rx) = oneshot::channel();
        std::thread::Builder::new()
            .name("media-player".into())
            .spawn(move || {
                let made = player_window();
                let ok = made.is_ok();
                let _ = tx.send(made);
                let mut msg = MSG::default();
                while ok && unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                    unsafe { DispatchMessageW(&msg) };
                }
            })
            .map_err(|e| e.to_string())?;
        let (window, controls) = rx
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let buttons = commands.clone();
        controls
            .ButtonPressed(&TypedEventHandler::new(
                move |_,
                      args: windows::core::Ref<
                    SystemMediaTransportControlsButtonPressedEventArgs,
                >| {
                    let action = match args.ok()?.Button()? {
                        SystemMediaTransportControlsButton::Play => v1::MediaAction::Play,
                        SystemMediaTransportControlsButton::Pause
                        | SystemMediaTransportControlsButton::Stop => v1::MediaAction::Pause,
                        SystemMediaTransportControlsButton::Next => v1::MediaAction::Next,
                        SystemMediaTransportControlsButton::Previous => v1::MediaAction::Previous,
                        _ => return Ok(()),
                    };
                    buttons(action, 0);
                    Ok(())
                },
            ))
            .map_err(|e| e.to_string())?;
        controls
            .PlaybackPositionChangeRequested(&TypedEventHandler::new(
                move |_, args: windows::core::Ref<PlaybackPositionChangeRequestedEventArgs>| {
                    let to = args.ok()?.RequestedPlaybackPosition()?.Duration / 10_000;
                    commands(v1::MediaAction::Seek, to.max(0));
                    Ok(())
                },
            ))
            .map_err(|e| e.to_string())?;
        let served = Self {
            controls,
            window,
            identity,
        };
        served.update(player, art).await?;
        Ok(served)
    }

    /// The phone says the player changed.
    pub async fn update(&self, player: &RemotePlayer, art: Option<PathBuf>) -> Result<(), String> {
        let controls = self.controls.clone();
        let player = player.clone();
        let identity = self.identity.clone();
        blocking(move || show(&controls, &player, &identity, art.as_deref()))
            .await
            .map_err(|e| e.to_string())
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.controls.SetIsEnabled(false);
        // Closing the window ends its thread (WM_DESTROY quits the loop).
        let window = HWND(self.window as *mut _);
        let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
}

/// A hidden window and its media controls.
fn player_window() -> windows::core::Result<(isize, SystemMediaTransportControls)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let instance = GetModuleHandleW(None)?;
        let class = w!("TawamPlayer");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let window = CreateWindowExW(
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
        )?;
        let interop = windows::core::factory::<
            SystemMediaTransportControls,
            ISystemMediaTransportControlsInterop,
        >()?;
        let controls: SystemMediaTransportControls = interop.GetForWindow(window)?;
        Ok((window.0 as isize, controls))
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(window, msg, wparam, lparam) }
}

/// Puts `player` on its media controls.
fn show(
    controls: &SystemMediaTransportControls,
    player: &RemotePlayer,
    identity: &str,
    art: Option<&Path>,
) -> windows::core::Result<()> {
    let info = &player.info;
    controls.SetIsEnabled(true)?;
    controls.SetIsPlayEnabled(info.can_play)?;
    controls.SetIsPauseEnabled(info.can_pause)?;
    controls.SetIsNextEnabled(info.can_next)?;
    controls.SetIsPreviousEnabled(info.can_previous)?;
    controls.SetPlaybackStatus(if info.playing {
        MediaPlaybackStatus::Playing
    } else {
        MediaPlaybackStatus::Paused
    })?;
    let display = controls.DisplayUpdater()?;
    display.SetType(MediaPlaybackType::Music)?;
    let music = display.MusicProperties()?;
    music.SetTitle(&HSTRING::from(&info.title))?;
    // The flyout names the app (Tawam), so the line under the title says
    // whose player it is.
    let artist = if info.artist.is_empty() {
        identity.to_string()
    } else {
        format!("{} · {identity}", info.artist)
    };
    music.SetArtist(&HSTRING::from(artist))?;
    music.SetAlbumTitle(&HSTRING::from(&info.album))?;
    let thumbnail = art
        .and_then(|path| StorageFile::GetFileFromPathAsync(&HSTRING::from(path)).ok())
        .and_then(|op| op.join().ok())
        .and_then(|file| RandomAccessStreamReference::CreateFromFile(&file).ok());
    display.SetThumbnail(thumbnail.as_ref())?;
    display.Update()?;
    let span = |ms: i64| TimeSpan {
        Duration: ms.saturating_mul(10_000),
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let timeline = SystemMediaTransportControlsTimelineProperties::new()?;
    timeline.SetStartTime(span(0))?;
    timeline.SetEndTime(span(info.duration_ms))?;
    timeline.SetMinSeekTime(span(0))?;
    timeline.SetMaxSeekTime(span(if info.can_seek { info.duration_ms } else { 0 }))?;
    timeline.SetPosition(span(player.position_ms(now)))?;
    controls.UpdateTimelineProperties(&timeline)
}

/// Writes a phone's cover where the media controls can read it:
/// `dir/<id>.jpg` (or `.png`). Returns the file, or `None` if it isn't an
/// image.
pub fn write_cover(dir: &Path, art_id: &str, art: &[u8]) -> Option<PathBuf> {
    let kind = image_kind(art)?;
    if !art_id.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let path = dir.join(format!("{art_id}.{kind}"));
    if !path.exists() {
        std::fs::create_dir_all(dir).ok()?;
        std::fs::write(&path, art).ok()?;
    }
    Some(path)
}

/// Linux checks the bus names it makes for phones' players; Windows' players
/// have none.
pub fn valid_name(_name: &str) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(position_ms: i64, playing: bool) -> v1::MediaPlayer {
        v1::MediaPlayer {
            id: "Spotify.exe".into(),
            title: "Song".into(),
            position_ms,
            playing,
            ..Default::default()
        }
    }

    #[test]
    fn only_jumps_are_news() {
        let before = [player(10_000, true)];
        assert!(same(&before, &[player(13_000, true)], 3_000));
        assert!(!same(&before, &[player(30_000, true)], 3_000));
        assert!(!same(&before, &[player(10_000, false)], 0));
        let paused = [player(10_000, false)];
        assert!(!same(&paused, &[player(13_000, false)], 3_000));
    }

    #[test]
    fn apps_are_named() {
        assert_eq!(program_name("Spotify.exe"), "Spotify");
        assert_eq!(program_name(r"C:\Program Files\VLC\vlc.exe"), "vlc");
    }
}
