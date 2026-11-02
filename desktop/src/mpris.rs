//! The desktop's media players, over MPRIS (docs/media.md): paused while a
//! phone is in a call, read and watched to show on the phone, and driven by
//! the phone's buttons. Also serves each phone's players as MPRIS players of
//! their own, so media keys and the desktop's media controls reach them.
//! `tawam_core::media_control` has the rules.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use tawam_core::media_control::{MAX_ART, MAX_PLAYERS, Player as RemotePlayer};
use tawam_core::protocol::v1;
use zbus::fdo::{DBusProxy, PropertiesProxy};
use zbus::message::Type as MessageType;
use zbus::names::{BusName, InterfaceName};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::{Connection, MatchRule, MessageStream, interface, proxy};

use crate::notifications::DESKTOP_ENTRY;

const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// Tawam's own players (the phones'), which it never pauses or sends back.
const OWN_PREFIX: &str = "org.mpris.MediaPlayer2.tawam.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";
const ROOT_IFACE: &str = "org.mpris.MediaPlayer2";
/// A player that doesn't answer in this long is left out.
const ANSWER_WITHIN: Duration = Duration::from_secs(1);
/// Players change in bursts (metadata, then status): read them once settled.
const SETTLE: Duration = Duration::from_millis(300);

#[proxy(
    interface = "org.mpris.MediaPlayer2.Player",
    default_path = "/org/mpris/MediaPlayer2"
)]
trait MprisPlayer {
    fn play(&self) -> zbus::Result<()>;
    fn pause(&self) -> zbus::Result<()>;
    fn play_pause(&self) -> zbus::Result<()>;
    fn next(&self) -> zbus::Result<()>;
    fn previous(&self) -> zbus::Result<()>;
    fn set_position(&self, track_id: &ObjectPath<'_>, position: i64) -> zbus::Result<()>;
}

/// What the functions here reach the players through: the session bus.
pub type Players = Connection;

/// The desktop's players by bus name, Tawam's own left out.
async fn player_names(bus: &Connection) -> Vec<String> {
    let Ok(dbus) = DBusProxy::new(bus).await else {
        return Vec::new();
    };
    let mut names: Vec<String> = dbus
        .list_names()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|n| n.to_string())
        .filter(|n| n.starts_with(PREFIX) && !n.starts_with(OWN_PREFIX))
        .collect();
    names.sort();
    names
}

async fn properties(
    bus: &Connection,
    name: &str,
    iface: &'static str,
) -> Option<HashMap<String, OwnedValue>> {
    let proxy = PropertiesProxy::builder(bus)
        .destination(name.to_string())
        .ok()?
        .path(PATH)
        .ok()?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .ok()?;
    let iface = InterfaceName::from_static_str(iface).ok()?;
    tokio::time::timeout(ANSWER_WITHIN, proxy.get_all(iface))
        .await
        .ok()?
        .ok()
}

async fn player(bus: &Connection, name: &str) -> Option<MprisPlayerProxy<'static>> {
    MprisPlayerProxy::builder(bus)
        .destination(name.to_string())
        .ok()?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .ok()
}

fn unwrap<'a>(v: &'a Value<'a>) -> &'a Value<'a> {
    match v {
        Value::Value(inner) => unwrap(inner),
        v => v,
    }
}

fn text(v: Option<&OwnedValue>) -> Option<String> {
    match unwrap(v?) {
        Value::Str(s) => Some(s.to_string()),
        Value::ObjectPath(p) => Some(p.to_string()),
        Value::Array(a) => {
            let parts: Vec<String> = a
                .iter()
                .filter_map(|v| match unwrap(v) {
                    Value::Str(s) => Some(s.to_string()),
                    _ => None,
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        _ => None,
    }
}

fn number(v: Option<&OwnedValue>) -> Option<i64> {
    match unwrap(v?) {
        Value::I64(n) => Some(*n),
        Value::U64(n) => i64::try_from(*n).ok(),
        Value::I32(n) => Some(i64::from(*n)),
        Value::U32(n) => Some(i64::from(*n)),
        Value::F64(n) => Some(*n as i64),
        _ => None,
    }
}

fn flag(props: &HashMap<String, OwnedValue>, key: &str) -> bool {
    matches!(props.get(key).map(|v| unwrap(v)), Some(Value::Bool(true)))
}

fn metadata(props: &HashMap<String, OwnedValue>) -> HashMap<String, OwnedValue> {
    props
        .get("Metadata")
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| HashMap::<String, OwnedValue>::try_from(v).ok())
        .unwrap_or_default()
}

async fn status(bus: &Connection, name: &str) -> Option<(String, bool)> {
    let props = properties(bus, name, PLAYER_IFACE).await?;
    Some((text(props.get("PlaybackStatus"))?, flag(&props, "CanPause")))
}

/// Pauses every player that's playing; returns the ones it paused.
pub async fn pause_playing(bus: &Connection) -> Vec<String> {
    let mut paused = Vec::new();
    for name in player_names(bus).await {
        let Some((status, can_pause)) = status(bus, &name).await else {
            continue;
        };
        if status != "Playing" || !can_pause {
            continue;
        }
        if let Some(p) = player(bus, &name).await
            && tokio::time::timeout(ANSWER_WITHIN, p.pause())
                .await
                .is_ok_and(|r| r.is_ok())
        {
            paused.push(name);
        }
    }
    paused
}

/// Plays again each of `names` that's still paused (not ones the user
/// stopped, played or closed meanwhile). Returns how many.
pub async fn resume(bus: &Connection, names: &[String]) -> usize {
    let mut resumed = 0;
    for name in names {
        if status(bus, name).await.is_some_and(|(s, _)| s == "Paused")
            && let Some(p) = player(bus, name).await
            && tokio::time::timeout(ANSWER_WITHIN, p.play())
                .await
                .is_ok_and(|r| r.is_ok())
        {
            resumed += 1;
        }
    }
    resumed
}

/// Does `action` to the desktop's player `name` (a command from a phone).
pub async fn command(bus: &Connection, name: &str, action: v1::MediaAction, position_ms: i64) {
    if !name.starts_with(PREFIX) || name.starts_with(OWN_PREFIX) {
        return;
    }
    let Some(p) = player(bus, name).await else {
        return;
    };
    let call = async {
        match action {
            v1::MediaAction::Play => p.play().await,
            v1::MediaAction::Pause => p.pause().await,
            v1::MediaAction::PlayPause => p.play_pause().await,
            v1::MediaAction::Next => p.next().await,
            v1::MediaAction::Previous => p.previous().await,
            v1::MediaAction::Seek => {
                let meta = properties(bus, name, PLAYER_IFACE)
                    .await
                    .map(|props| metadata(&props))
                    .unwrap_or_default();
                let track = text(meta.get("mpris:trackid")).unwrap_or_default();
                let Ok(track) = ObjectPath::try_from(track.as_str()) else {
                    return Ok(());
                };
                p.set_position(&track, position_ms.max(0).saturating_mul(1000))
                    .await
            }
            v1::MediaAction::Unspecified => Ok(()),
        }
    };
    let _ = tokio::time::timeout(ANSWER_WITHIN, call).await;
}

/// Covers read from `file://` art URLs, by URL (a player sends the same one
/// many times).
#[derive(Default)]
struct Covers(Mutex<HashMap<String, Option<Arc<Vec<u8>>>>>);

impl Covers {
    fn get(&self, url: &str) -> Option<Arc<Vec<u8>>> {
        if let Some(cached) = self.0.lock().expect("lock").get(url) {
            return cached.clone();
        }
        // Only local files: tawamd doesn't fetch from the web.
        let art = url::Url::parse(url)
            .ok()
            .filter(|u| u.scheme() == "file")
            .and_then(|u| u.to_file_path().ok())
            .and_then(|path| {
                let size = std::fs::metadata(&path).ok()?.len();
                if size == 0 || size > MAX_ART as u64 {
                    return None;
                }
                std::fs::read(path).ok()
            })
            .filter(|bytes| image_kind(bytes).is_some())
            .map(Arc::new);
        let mut cache = self.0.lock().expect("lock");
        if cache.len() > 64 {
            cache.clear();
        }
        cache.insert(url.to_string(), art.clone());
        art
    }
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

/// The desktop's players now, as they go to phones.
async fn snapshot(bus: &Connection, covers: &Covers) -> Vec<v1::MediaPlayer> {
    let mut players = Vec::new();
    for name in player_names(bus).await {
        let Some(props) = properties(bus, &name, PLAYER_IFACE).await else {
            continue;
        };
        let meta = metadata(&props);
        let title = text(meta.get("xesam:title")).unwrap_or_default();
        let status = text(props.get("PlaybackStatus")).unwrap_or_default();
        if title.is_empty() || status == "Stopped" {
            continue;
        }
        let app = properties(bus, &name, ROOT_IFACE)
            .await
            .and_then(|root| text(root.get("Identity")))
            .unwrap_or_else(|| {
                name[PREFIX.len()..]
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .to_string()
            });
        let art = text(meta.get("mpris:artUrl"))
            .and_then(|url| covers.get(&url))
            .map(|a| a.to_vec())
            .unwrap_or_default();
        players.push(v1::MediaPlayer {
            id: name,
            app_name: app,
            title,
            artist: text(meta.get("xesam:artist")).unwrap_or_default(),
            album: text(meta.get("xesam:album")).unwrap_or_default(),
            duration_ms: number(meta.get("mpris:length")).unwrap_or(0) / 1000,
            position_ms: number(props.get("Position")).unwrap_or(0) / 1000,
            playing: status == "Playing",
            can_play: flag(&props, "CanPlay"),
            can_pause: flag(&props, "CanPause"),
            can_next: flag(&props, "CanGoNext"),
            can_previous: flag(&props, "CanGoPrevious"),
            can_seek: flag(&props, "CanSeek"),
            art,
            source_url: text(meta.get("xesam:url")).unwrap_or_default(),
            ..Default::default()
        });
    }
    // The playing ones first, so they're kept when there are too many.
    players.sort_by_key(|p| !p.playing);
    players.truncate(MAX_PLAYERS);
    players
}

/// Watches the desktop's players, calling `changed` with all of them once
/// at the start and whenever one changes.
pub async fn watch(bus: Connection, changed: impl Fn(Vec<v1::MediaPlayer>) + Send + 'static) {
    let rules = [
        MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface("org.freedesktop.DBus.Properties")
            .and_then(|b| b.member("PropertiesChanged"))
            .and_then(|b| b.path(PATH))
            .map(|b| b.build()),
        MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(PLAYER_IFACE)
            .and_then(|b| b.member("Seeked"))
            .map(|b| b.build()),
        MatchRule::builder()
            .msg_type(MessageType::Signal)
            .sender("org.freedesktop.DBus")
            .and_then(|b| b.interface("org.freedesktop.DBus"))
            .and_then(|b| b.member("NameOwnerChanged"))
            .and_then(|b| b.arg0ns(ROOT_IFACE))
            .map(|b| b.build()),
    ];
    let mut streams = Vec::new();
    for rule in rules.into_iter().flatten() {
        if let Ok(stream) = MessageStream::for_match_rule(rule, &bus, None).await {
            streams.push(stream);
        }
    }
    let mut events = futures_util::stream::select_all(streams);
    let covers = Covers::default();
    let mut last = None;
    loop {
        let players = snapshot(&bus, &covers).await;
        if last.as_ref() != Some(&players) {
            last = Some(players.clone());
            changed(players);
        }
        if events.next().await.is_none() {
            return;
        }
        // Take in the rest of the burst.
        let _ = tokio::time::timeout(SETTLE, async {
            loop {
                if events.next().await.is_none() {
                    return;
                }
            }
        })
        .await;
    }
}

/// What a phone's player sends back: `(action, position_ms)`.
pub type Commands = Arc<dyn Fn(v1::MediaAction, i64) + Send + Sync>;

/// One of a phone's players, served as an MPRIS player of its own.
pub struct Served {
    connection: Connection,
}

impl Served {
    /// Serves `player` under `name` (after [`OWN_PREFIX`]); `identity` is what
    /// the desktop calls it ("Spotify on Pixel").
    pub async fn start(
        name: &str,
        identity: String,
        player: &RemotePlayer,
        art: Option<PathBuf>,
        commands: Commands,
    ) -> zbus::Result<Self> {
        let state = PhonePlayer {
            player: player.clone(),
            art,
            commands,
        };
        let connection = zbus::connection::Builder::session()?
            .name(format!("{OWN_PREFIX}{name}"))?
            .serve_at(PATH, Root { identity })?
            .serve_at(PATH, state)?
            .build()
            .await?;
        Ok(Self { connection })
    }

    /// The phone says the player changed.
    pub async fn update(&self, player: &RemotePlayer, art: Option<PathBuf>) -> zbus::Result<()> {
        let iface = self
            .connection
            .object_server()
            .interface::<_, PhonePlayer>(PATH)
            .await?;
        let mut state = iface.get_mut().await;
        let before = state.player.clone();
        let jumped = (state.player.position_ms(player.received_at_ms) - player.info.position_ms)
            .abs()
            > 2000;
        state.player = player.clone();
        state.art = art;
        let emitter = iface.signal_emitter();
        if before.info.playing != player.info.playing {
            state.playback_status_changed(emitter).await?;
        }
        state.metadata_changed(emitter).await?;
        state.can_play_changed(emitter).await?;
        state.can_pause_changed(emitter).await?;
        state.can_go_next_changed(emitter).await?;
        state.can_go_previous_changed(emitter).await?;
        state.can_seek_changed(emitter).await?;
        if jumped {
            PhonePlayer::seeked(emitter, player.info.position_ms.saturating_mul(1000)).await?;
        }
        Ok(())
    }
}

struct Root {
    identity: String,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {}

    fn quit(&self) {}

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> String {
        self.identity.clone()
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> String {
        DESKTOP_ENTRY.into()
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

struct PhonePlayer {
    player: RemotePlayer,
    /// The cover, written to a file for `mpris:artUrl`.
    art: Option<PathBuf>,
    commands: Commands,
}

impl PhonePlayer {
    fn now_ms() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64)
    }

    fn send(&self, action: v1::MediaAction, position_ms: i64) {
        (self.commands)(action, position_ms);
    }
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl PhonePlayer {
    fn next(&self) {
        self.send(v1::MediaAction::Next, 0);
    }

    fn previous(&self) {
        self.send(v1::MediaAction::Previous, 0);
    }

    fn pause(&self) {
        self.send(v1::MediaAction::Pause, 0);
    }

    fn play_pause(&self) {
        self.send(v1::MediaAction::PlayPause, 0);
    }

    fn stop(&self) {
        self.send(v1::MediaAction::Pause, 0);
    }

    fn play(&self) {
        self.send(v1::MediaAction::Play, 0);
    }

    /// `offset` in microseconds.
    fn seek(&self, offset: i64) {
        let to = self.player.position_ms(Self::now_ms()) + offset / 1000;
        self.send(v1::MediaAction::Seek, to.max(0));
    }

    fn set_position(&self, _track_id: ObjectPath<'_>, position: i64) {
        self.send(v1::MediaAction::Seek, (position / 1000).max(0));
    }

    fn open_uri(&self, _uri: &str) {}

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> String {
        if self.player.info.playing {
            "Playing"
        } else {
            "Paused"
        }
        .into()
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let info = &self.player.info;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (&info.title, &info.artist, &info.album).hash(&mut hasher);
        let track = format!("/app/tawam/track/t{:016x}", hasher.finish());
        let mut meta = HashMap::new();
        let mut put = |key: &str, value: Value<'_>| {
            if let Ok(v) = OwnedValue::try_from(value) {
                meta.insert(key.to_string(), v);
            }
        };
        if let Ok(path) = ObjectPath::try_from(track) {
            put("mpris:trackid", Value::from(path));
        }
        put("xesam:title", Value::from(info.title.clone()));
        if !info.artist.is_empty() {
            put("xesam:artist", Value::from(vec![info.artist.clone()]));
        }
        if !info.album.is_empty() {
            put("xesam:album", Value::from(info.album.clone()));
        }
        if info.duration_ms > 0 {
            put(
                "mpris:length",
                Value::from(info.duration_ms.saturating_mul(1000)),
            );
        }
        if let Some(art) = &self.art
            && let Ok(url) = url::Url::from_file_path(art)
        {
            put("mpris:artUrl", Value::from(url.to_string()));
        }
        meta
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.player.position_ms(Self::now_ms()).saturating_mul(1000)
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.player.info.can_next
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.player.info.can_previous
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.player.info.can_play
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.player.info.can_pause
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.player.info.can_seek
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

/// Writes a phone's cover where MPRIS players can read it: `dir/<id>.jpg`
/// (or `.png`). Returns the file, or `None` if it isn't an image.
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

/// Whether `name` is a well-formed bus name (for the ones made from phones).
pub fn valid_name(name: &str) -> bool {
    BusName::try_from(format!("{OWN_PREFIX}{name}")).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_whatever_their_type() {
        let s = OwnedValue::try_from(Value::from("song")).unwrap();
        assert_eq!(text(Some(&s)).as_deref(), Some("song"));
        let artists = OwnedValue::try_from(Value::from(vec!["A", "B"])).unwrap();
        assert_eq!(text(Some(&artists)).as_deref(), Some("A, B"));
        let n = OwnedValue::try_from(Value::from(5u64)).unwrap();
        assert_eq!(number(Some(&n)), Some(5));
        let wrapped = OwnedValue::try_from(Value::Value(Box::new(Value::from(7i32)))).unwrap();
        assert_eq!(number(Some(&wrapped)), Some(7));
    }

    #[test]
    fn covers_are_images_only() {
        let dir = tempfile::tempdir().unwrap();
        assert!(write_cover(dir.path(), "abcd", b"not an image").is_none());
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 1, 2];
        let path = write_cover(dir.path(), "abcd", &jpeg).unwrap();
        assert!(path.ends_with("abcd.jpg"));
        assert!(write_cover(dir.path(), "../x", &jpeg).is_none());
    }

    #[test]
    fn own_names_are_checked() {
        assert!(valid_name("p0123abcd_1"));
        assert!(!valid_name("1bad"));
    }
}
