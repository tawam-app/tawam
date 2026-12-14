//! Media control, the desktop's side (docs/media.md): pauses the desktop's
//! players (or turns their streams down) while a phone is in a call and
//! undoes it after, sends what
//! the desktop plays to phones and does what their buttons ask, and serves
//! each phone's players over MPRIS (Windows: as media sessions).
//! `crate::mpris` talks to the players, `crate::volume` to the sound server;
//! `tawam_core::media_control` keeps the rules.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use tawam_core::identity::DeviceId;
use tawam_core::links;
use tawam_core::media_control::{
    self as rules, CallAction, CallPause, Incoming, Lowered, LoweredFile, Outgoing, Player,
    RESUME_WITHIN_MS, counts_as_call,
};
use tawam_core::protocol::{Body, v1};

use super::{Daemon, unix_ms};
use crate::mpris::{self, Served};
use crate::volume;

/// Turning down for a call: 5 steps over half a second.
const FADE_DOWN: (u32, Duration) = (5, Duration::from_millis(100));
/// Turning back up: 10 steps over 2 seconds.
const FADE_UP: (u32, Duration) = (10, Duration::from_millis(200));

/// Calls and players, both ways.
#[derive(Default)]
pub(super) struct MediaState {
    calls: CallPause<DeviceId>,
    /// The desktop's players as last read, before the switch.
    local: Vec<v1::MediaPlayer>,
    /// When it read them.
    local_at_ms: i64,
    /// The desktop's players going to each phone.
    outgoing: HashMap<DeviceId, Outgoing>,
    /// Each phone's players.
    incoming: HashMap<DeviceId, Incoming>,
}

/// What MPRIS needs, once [`Daemon::serve_media`] ran.
pub(super) struct MediaSetup {
    players: mpris::Players,
    /// Phones' covers, for `mpris:artUrl`.
    art_dir: PathBuf,
    /// Each phone's players served over MPRIS, by player ID.
    served: tokio::sync::Mutex<HashMap<DeviceId, HashMap<String, Served>>>,
    next_name: AtomicU64,
    /// Streams turned down, for after a crash.
    lowered_file: LoweredFile,
    /// One pause, turn-down or undo at a time, so a call starting while the
    /// last one's fade runs reads the volumes after it.
    calls: tokio::sync::Mutex<()>,
}

impl Daemon {
    /// Starts media control: watches the desktop's players and serves
    /// phones' ones. Covers go in `state`'s `media-art`, emptied first;
    /// streams a crash left turned down go back up.
    pub fn serve_media(self: &Arc<Self>, players: &mpris::Players, state: &Path) {
        let art_dir = state.join("media-art");
        let _ = std::fs::remove_dir_all(&art_dir);
        let lowered_file = LoweredFile::new(state.join("call-volume.json"));
        let left = lowered_file.take();
        let setup = MediaSetup {
            players: players.clone(),
            art_dir,
            served: tokio::sync::Mutex::new(HashMap::new()),
            next_name: AtomicU64::new(1),
            lowered_file,
            calls: tokio::sync::Mutex::new(()),
        };
        if self.media_setup.set(setup).is_err() {
            return;
        }
        if !left.is_empty() {
            self.turn_up(left, "left turned down");
        }
        let daemon: Weak<Self> = Arc::downgrade(self);
        tokio::spawn(mpris::watch(players.clone(), move |players| {
            if let Some(daemon) = daemon.upgrade() {
                daemon.desktop_players(players);
            }
        }));
    }

    /// The desktop's players changed: tell the phones.
    fn desktop_players(&self, players: Vec<v1::MediaPlayer>) {
        let phones = self.confirmed_connected();
        let mut media = self.media.lock().expect("lock");
        media.local = players;
        media.local_at_ms = unix_ms();
        let shared = self.shared_players(&media);
        for phone in phones {
            let out = media.outgoing.entry(phone).or_default();
            if let Some(body) = out.players(shared.clone(), true) {
                self.hub.send(&phone, body);
            }
        }
    }

    fn shared_players(&self, media: &MediaState) -> Vec<v1::MediaPlayer> {
        if self.settings().media_share {
            let mut shared = media.local.clone();
            // Where it came from stays here.
            for player in &mut shared {
                player.source_url.clear();
            }
            shared
        } else {
            Vec::new()
        }
    }

    /// A video link going to a phone, starting where this desktop's player of
    /// the same video is up to.
    pub(super) fn at_playing_position(&self, url: links::Url) -> links::Url {
        let media = self.media.lock().expect("lock");
        let playing = media.local.iter().find(|p| {
            p.playing
                && links::Url::parse(&p.source_url).is_ok_and(|from| links::same_video(&from, &url))
        });
        let Some(player) = playing else {
            return url;
        };
        let secs = (player.position_ms + unix_ms() - media.local_at_ms).max(0) / 1000;
        links::at_video_time(&url, secs as u64)
    }

    fn confirmed_connected(&self) -> Vec<DeviceId> {
        let desktop = self.hub.desktop();
        self.connected
            .lock()
            .expect("lock")
            .iter()
            .copied()
            .filter(|p| desktop.is_confirmed(p))
            .collect()
    }

    /// The media switch may have changed: the phones hear the new list.
    pub(super) fn media_settings_changed(&self) {
        let players = self.media.lock().expect("lock").local.clone();
        self.desktop_players(players);
    }

    /// A confirmed phone connected: it gets the desktop's players.
    pub(super) fn media_connected(&self, peer: DeviceId) {
        let mut media = self.media.lock().expect("lock");
        let shared = self.shared_players(&media);
        let out = media.outgoing.entry(peer).or_default();
        out.players(shared, false);
        if let Some(body) = out.connected() {
            self.hub.send(&peer, body);
        }
    }

    /// A phone dropped off: its players go; a call it was in may still end
    /// when it's back.
    pub(super) fn media_disconnected(self: &Arc<Self>, peer: DeviceId) {
        let mut media = self.media.lock().expect("lock");
        media.calls.disconnected(&peer, unix_ms());
        let lowered = !media.calls.lowered_now().is_empty();
        media.incoming.remove(&peer);
        drop(media);
        self.sync_served(peer, Vec::new());
        if lowered {
            // If it isn't back by then, the volume comes back anyway.
            let daemon = Arc::downgrade(self);
            tokio::spawn(async move {
                let wait = Duration::from_millis(RESUME_WITHIN_MS as u64 + 1000);
                tokio::time::sleep(wait).await;
                if let Some(daemon) = daemon.upgrade() {
                    let overdue = daemon.media.lock().expect("lock").calls.overdue(unix_ms());
                    if !overdue.is_empty() {
                        daemon.turn_up(overdue, "phone gone too long");
                    }
                }
            });
        }
    }

    pub(super) fn media_unpaired(self: &Arc<Self>, peer: DeviceId) {
        let mut media = self.media.lock().expect("lock");
        let lowered = media.calls.forget(&peer);
        media.outgoing.remove(&peer);
        media.incoming.remove(&peer);
        drop(media);
        self.sync_served(peer, Vec::new());
        if !lowered.is_empty() {
            self.turn_up(lowered, "unpaired during a call");
        }
    }

    /// `tawamd` is stopping: streams turned down go back up now, with no fade.
    pub(super) fn media_shutdown(&self) {
        let Some(setup) = self.media_setup.get() else {
            return;
        };
        let lowered = self.media.lock().expect("lock").calls.lowered_now();
        if !lowered.is_empty() {
            let n = raise(&lowered, false);
            self.log(format!("stopping: turned {n} stream(s) back up"));
        }
        setup.lowered_file.save(&[]);
    }

    pub(super) fn media_from(self: &Arc<Self>, peer: DeviceId, body: Body) {
        if !self.hub.desktop().is_confirmed(&peer) {
            return;
        }
        match body {
            Body::CallState(state) => self.call_from(peer, state.phase()),
            Body::MediaPlayers(players) => {
                let mut media = self.media.lock().expect("lock");
                let incoming = media.incoming.entry(peer).or_default();
                incoming.received(players, unix_ms());
                let players = incoming.players().to_vec();
                drop(media);
                self.sync_served(peer, players);
            }
            Body::MediaCommand(command) => {
                let ours = self.settings().media_share
                    && self
                        .media
                        .lock()
                        .expect("lock")
                        .outgoing
                        .get(&peer)
                        .is_some_and(|o| o.has(&command.player_id));
                let Some(setup) = self.media_setup.get().filter(|_| ours) else {
                    return;
                };
                let players = setup.players.clone();
                tokio::spawn(async move {
                    mpris::command(
                        &players,
                        &command.player_id,
                        command.action(),
                        command.position_ms,
                    )
                    .await;
                });
            }
            _ => {}
        }
    }

    fn call_from(self: &Arc<Self>, peer: DeviceId, phase: v1::CallPhase) {
        let settings = self.settings();
        let in_call = counts_as_call(phase, settings.media_call_lower);
        let now = unix_ms();
        let mut media = self.media.lock().expect("lock");
        let overdue = media.calls.overdue(now);
        let action = media.calls.phase(&peer, in_call, now);
        drop(media);
        if self.media_setup.get().is_none() {
            return;
        }
        let (what, done) = match action {
            CallAction::Start if settings.media_pause_calls => (
                Some(if settings.media_call_lower {
                    Some(settings.media_call_volume)
                } else {
                    None
                }),
                Default::default(),
            ),
            CallAction::End(mut done) => {
                if !settings.media_resume {
                    done.paused.clear();
                }
                (None, done)
            }
            _ => (None, Default::default()),
        };
        if what.is_none() && done.paused.is_empty() && done.lowered.is_empty() && overdue.is_empty()
        {
            self.log(format!("{} {}", peer.short(), phase.as_str_name()));
            return;
        }
        let daemon = self.clone();
        tokio::spawn(async move {
            let setup = daemon.media_setup.get().expect("set before");
            let _one = setup.calls.lock().await;
            let players = setup.players.clone();
            let call = format!("{} {}", peer.short(), phase.as_str_name());
            if !overdue.is_empty() {
                let n = blocking(move || raise(&overdue, true)).await;
                daemon.log(format!("phone gone too long: turned {n} stream(s) back up"));
            }
            match what {
                Some(Some(percent)) if blocking(volume::available).await => {
                    let lowered = blocking(move || lower(percent)).await;
                    daemon.log(format!("{call}: turned {} stream(s) down", lowered.len()));
                    let back = {
                        let mut media = daemon.media.lock().expect("lock");
                        let back = media.calls.lowered(lowered);
                        setup.lowered_file.save(&media.calls.lowered_now());
                        back
                    };
                    if !back.is_empty() {
                        blocking(move || raise(&back, true)).await;
                    }
                }
                Some(how) => {
                    if how.is_some() {
                        daemon.log("can't turn streams down (no pactl), pausing instead");
                    }
                    let paused = mpris::pause_playing(&players).await;
                    daemon.log(format!("{call}: paused {} player(s)", paused.len()));
                    daemon.media.lock().expect("lock").calls.paused(paused);
                }
                None => {
                    if !done.paused.is_empty() {
                        let resumed = mpris::resume(&players, &done.paused).await;
                        daemon.log(format!(
                            "{call}: played {resumed} of {} player(s) again",
                            done.paused.len()
                        ));
                    }
                    if !done.lowered.is_empty() {
                        let count = done.lowered.len();
                        let lowered = done.lowered;
                        let n = blocking(move || raise(&lowered, true)).await;
                        daemon.log(format!("{call}: turned {n} of {count} stream(s) back up"));
                    }
                }
            }
            let lowered = daemon.media.lock().expect("lock").calls.lowered_now();
            setup.lowered_file.save(&lowered);
        });
    }

    /// Turns `streams` back up, out of a call (a crash, unpairing, the phone
    /// gone too long).
    fn turn_up(self: &Arc<Self>, streams: Vec<Lowered>, why: &'static str) {
        let daemon = self.clone();
        tokio::spawn(async move {
            let setup = daemon.media_setup.get().expect("set before");
            let _one = setup.calls.lock().await;
            let n = blocking(move || raise(&streams, true)).await;
            daemon.log(format!("{why}: turned {n} stream(s) back up"));
            let lowered = daemon.media.lock().expect("lock").calls.lowered_now();
            setup.lowered_file.save(&lowered);
        });
    }

    /// Serves `players` as `peer`'s MPRIS players, and only those (none once
    /// it's gone).
    fn sync_served(self: &Arc<Self>, peer: DeviceId, players: Vec<Player>) {
        if self.media_setup.get().is_none() {
            return;
        }
        let daemon = self.clone();
        let phone = self.phone_name(&peer);
        tokio::spawn(async move {
            let setup = daemon.media_setup.get().expect("set before");
            let mut served = setup.served.lock().await;
            // A drop or unpairing that came meanwhile wins.
            let gone = !daemon.connected.lock().expect("lock").contains(&peer);
            let players = if gone { Vec::new() } else { players };
            let mine = served.entry(peer).or_default();
            mine.retain(|id, _| players.iter().any(|p| p.info.id == *id));
            for player in &players {
                let art = player
                    .art
                    .as_ref()
                    .and_then(|art| mpris::write_cover(&setup.art_dir, &player.info.art_id, art));
                if let Some(s) = mine.get(&player.info.id) {
                    if let Err(e) = s.update(player, art).await {
                        daemon.log(format!("couldn't update a phone's player: {e}"));
                    }
                    continue;
                }
                let n = setup.next_name.fetch_add(1, Ordering::Relaxed);
                let name = format!("p{}_{n}", &peer.to_hex()[..8]);
                if !mpris::valid_name(&name) {
                    continue;
                }
                let identity = format!("{} on {phone}", player.info.app_name);
                let commands = {
                    let daemon = Arc::downgrade(&daemon);
                    let id = player.info.id.clone();
                    Arc::new(move |action: v1::MediaAction, position_ms: i64| {
                        let Some(daemon) = daemon.upgrade() else {
                            return;
                        };
                        let mut command = v1::MediaCommand {
                            player_id: id.clone(),
                            position_ms,
                            ..Default::default()
                        };
                        command.set_action(action);
                        daemon.hub.send(&peer, Body::MediaCommand(command));
                    })
                };
                match Served::start(&name, identity, player, art, commands).await {
                    Ok(s) => {
                        mine.insert(player.info.id.clone(), s);
                    }
                    Err(e) => daemon.log(format!("couldn't show a phone's player: {e}")),
                }
            }
            if mine.is_empty() {
                served.remove(&peer);
            }
        });
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f)
        .await
        .expect("volume task panicked")
}

/// Turns each playing stream down to `percent` of its volume, with a fade.
fn lower(percent: u8) -> Vec<Lowered> {
    let lowered: Vec<Lowered> = volume::playing()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| {
            Some(Lowered {
                set: rules::call_volume(&s.volume, percent)?,
                id: s.id,
                before: s.volume,
            })
        })
        .collect();
    let moves = lowered
        .iter()
        .map(|l| (l.id.clone(), l.before.clone(), l.set.clone()))
        .collect();
    fade_all(moves, FADE_DOWN);
    lowered
}

/// Turns each of `streams` back to its volume before, if it's still there
/// and where Tawam left it; returns how many.
fn raise(streams: &[Lowered], smooth: bool) -> usize {
    let moves: Vec<_> = streams
        .iter()
        .filter_map(|l| {
            let now = volume::volume(&l.id)?;
            rules::restore(l, &now).then(|| (l.id.clone(), now, l.before.clone()))
        })
        .collect();
    let n = moves.len();
    fade_all(moves, if smooth { FADE_UP } else { (1, Duration::ZERO) });
    n
}

/// Moves each stream from its first volume to its second, all together.
fn fade_all(moves: Vec<(String, Vec<u32>, Vec<u32>)>, (steps, every): (u32, Duration)) {
    let paths: Vec<_> = moves
        .iter()
        .map(|(id, from, to)| (id, rules::fade(from, to, steps)))
        .collect();
    let longest = paths.iter().map(|(_, p)| p.len()).max().unwrap_or(0);
    for step in 0..longest {
        if step > 0 {
            std::thread::sleep(every);
        }
        for (id, path) in &paths {
            if let Some(v) = path.get(step) {
                volume::set(id, v);
            }
        }
    }
}
