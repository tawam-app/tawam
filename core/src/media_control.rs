//! Media control (docs/media.md): the rules for pausing the desktop's music
//! while a phone is in a call, and for sending each side's players to the
//! other. Reading and driving players is platform code (MPRIS on Linux,
//! media sessions on Android); this keeps what to send, what to accept and
//! what to resume. Kept apart from `media.rs`, which is the video stream.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::path::PathBuf;
use std::sync::Arc;

use crate::fsutil;
use crate::notifications::truncate;
use crate::protocol::{Body, v1};

/// Most players sent at once.
pub const MAX_PLAYERS: usize = 8;

/// Longest title, artist, album or app name, in bytes.
pub const MAX_TEXT: usize = 1024;

/// Largest cover, in bytes.
pub const MAX_ART: usize = 256 * 1024;

/// Longest player ID, in bytes.
pub const MAX_ID: usize = 256;

/// A phone gone longer than this during a call doesn't get its music back:
/// music coming on long after a call is a surprise.
pub const RESUME_WITHIN_MS: i64 = 10 * 60 * 1000;

/// Covers the receiver keeps, newest last.
const KEEP_ART: usize = 16;

/// The name a cover goes by: the start of its BLAKE3 hash, in hex.
pub fn art_id(art: &[u8]) -> String {
    blake3::hash(art).to_hex()[..16].to_string()
}

/// Trims what came from a player (or from the other side) to the limits.
fn clean(player: &mut v1::MediaPlayer) {
    for text in [
        &mut player.app_name,
        &mut player.title,
        &mut player.artist,
        &mut player.album,
    ] {
        truncate(text, MAX_TEXT);
    }
    player.duration_ms = player.duration_ms.max(0);
    player.position_ms = player.position_ms.clamp(0, i64::MAX / 2);
    if player.art.len() > MAX_ART || player.art_id.len() > 64 {
        player.art.clear();
        player.art_id.clear();
    }
}

/// This side's players, going to the other side.
#[derive(Debug, Default)]
pub struct Outgoing {
    /// What the other side has, covers left out; `None` before the first send
    /// on this connection.
    sent: Option<Vec<v1::MediaPlayer>>,
    /// Covers sent on this connection.
    art_sent: Vec<String>,
    /// The latest players, covers in, for the next connection.
    latest: Vec<v1::MediaPlayer>,
}

impl Outgoing {
    /// This side's players now (`art` holds each cover, `art_id` is filled in
    /// here). Returns the message to send if `connected` and anything changed.
    pub fn players(&mut self, mut players: Vec<v1::MediaPlayer>, connected: bool) -> Option<Body> {
        players.retain(|p| !p.id.is_empty() && p.id.len() <= MAX_ID);
        players.truncate(MAX_PLAYERS);
        for p in &mut players {
            p.art_id = if p.art.is_empty() {
                String::new()
            } else {
                art_id(&p.art)
            };
            clean(p);
        }
        self.latest = players;
        if connected { self.message() } else { None }
    }

    /// A connection came up: everything goes again, covers too.
    pub fn connected(&mut self) -> Option<Body> {
        self.sent = None;
        self.art_sent.clear();
        self.message()
    }

    fn message(&mut self) -> Option<Body> {
        let bare: Vec<v1::MediaPlayer> = self
            .latest
            .iter()
            .map(|p| v1::MediaPlayer {
                art: Vec::new(),
                ..p.clone()
            })
            .collect();
        if self.sent.as_ref() == Some(&bare) {
            return None;
        }
        // Nothing to say on a fresh connection when there's nothing playing.
        if self.sent.is_none() && bare.is_empty() && self.art_sent.is_empty() {
            self.sent = Some(bare);
            return None;
        }
        let mut players = self.latest.clone();
        for p in &mut players {
            if p.art_id.is_empty() || self.art_sent.contains(&p.art_id) {
                p.art.clear();
            } else {
                self.art_sent.push(p.art_id.clone());
            }
        }
        self.sent = Some(bare);
        Some(Body::MediaPlayers(v1::MediaPlayers { players }))
    }

    /// Whether `id` is one of this side's players (for commands from the
    /// other side).
    pub fn has(&self, id: &str) -> bool {
        self.latest.iter().any(|p| p.id == id)
    }
}

/// One of the other side's players.
#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    /// As sent, without the cover bytes.
    pub info: v1::MediaPlayer,
    pub art: Option<Arc<Vec<u8>>>,
    /// When it arrived (Unix ms), to count the position on.
    pub received_at_ms: i64,
}

impl Player {
    /// Where it is now: while playing, counted on from when it arrived.
    pub fn position_ms(&self, now_ms: i64) -> i64 {
        let mut position = self.info.position_ms;
        if self.info.playing {
            position += (now_ms - self.received_at_ms).max(0);
        }
        if self.info.duration_ms > 0 {
            position = position.min(self.info.duration_ms);
        }
        position
    }
}

/// The other side's players, as last heard.
#[derive(Debug, Default)]
pub struct Incoming {
    players: Vec<Player>,
    art: VecDeque<(String, Arc<Vec<u8>>)>,
    /// The player that played last, to show when none is playing.
    last_playing: Option<String>,
}

impl Incoming {
    /// The other side's players changed.
    pub fn received(&mut self, msg: v1::MediaPlayers, now_ms: i64) {
        let mut players = Vec::new();
        for mut info in msg.players.into_iter().take(MAX_PLAYERS) {
            if info.id.is_empty() || info.id.len() > MAX_ID {
                continue;
            }
            clean(&mut info);
            let art = std::mem::take(&mut info.art);
            if !art.is_empty() && art_id(&art) == info.art_id {
                self.art.retain(|(id, _)| *id != info.art_id);
                if self.art.len() >= KEEP_ART {
                    self.art.pop_front();
                }
                self.art.push_back((info.art_id.clone(), Arc::new(art)));
            }
            let art = self
                .art
                .iter()
                .find(|(id, _)| *id == info.art_id)
                .map(|(_, a)| a.clone());
            if info.playing {
                self.last_playing = Some(info.id.clone());
            }
            players.push(Player {
                info,
                art,
                received_at_ms: now_ms,
            });
        }
        self.players = players;
    }

    /// The connection dropped: what was playing there isn't known any more.
    /// Covers are kept; the other side sends them again anyway.
    pub fn clear(&mut self) {
        self.players.clear();
    }

    pub fn players(&self) -> &[Player] {
        &self.players
    }

    pub fn get(&self, id: &str) -> Option<&Player> {
        self.players.iter().find(|p| p.info.id == id)
    }

    /// The one to show when there's room for one: the first playing, else
    /// the one that played last, else the first.
    pub fn current(&self) -> Option<&Player> {
        self.players
            .iter()
            .find(|p| p.info.playing)
            .or_else(|| {
                let last = self.last_playing.as_deref()?;
                self.players.iter().find(|p| p.info.id == last)
            })
            .or_else(|| self.players.first())
    }
}

/// Least and most a stream is turned down to for calls, in percent of its
/// volume.
pub const MIN_CALL_VOLUME: u8 = 5;
pub const MAX_CALL_VOLUME: u8 = 90;

/// A stream's volume at 100 %, per channel, as PulseAudio counts.
pub const FULL_VOLUME: u32 = 0x10000;

/// What the desktop should do about a phone's call.
#[derive(Debug, PartialEq, Eq)]
pub enum CallAction {
    Nothing,
    /// A call started: pause what's playing (tell [`CallPause::paused`]) or
    /// turn it down (tell [`CallPause::lowered`]).
    Start,
    /// The last call ended: undo what was done for it.
    End(Done),
}

/// What was done for the calls, to undo after.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Done {
    /// Players paused, to play again if they're still paused.
    pub paused: Vec<String>,
    /// Streams turned down, to turn up again if they're still where Tawam
    /// left them ([`restore`]).
    pub lowered: Vec<Lowered>,
}

/// A stream turned down for a call.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Lowered {
    /// The sound server's name for it.
    pub id: String,
    /// Its volume before, per channel ([`FULL_VOLUME`] is 100 %).
    pub before: Vec<u32>,
    /// The volume Tawam set.
    pub set: Vec<u32>,
}

/// Whether a phone in `phase` counts as in a call. Pausing starts when it
/// rings, so the ring is heard. Turning down (`lower`) waits until the call
/// is answered: what plays may be a meeting, and a call left ringing or
/// declined shouldn't make it hard to hear.
pub fn counts_as_call(phase: v1::CallPhase, lower: bool) -> bool {
    match phase {
        v1::CallPhase::Idle => false,
        v1::CallPhase::Ringing => !lower,
        v1::CallPhase::InCall => true,
    }
}

/// The volume to turn a stream at `before` down to for a call: `percent` of
/// it on each channel, so the result is never louder and the channels keep
/// their balance. `None` for a silent stream.
pub fn call_volume(before: &[u32], percent: u8) -> Option<Vec<u32>> {
    if before.iter().all(|&v| v == 0) {
        return None;
    }
    let percent = u64::from(percent.clamp(MIN_CALL_VOLUME, MAX_CALL_VOLUME));
    Some(
        before
            .iter()
            .map(|&v| (u64::from(v) * percent / 100) as u32)
            .collect(),
    )
}

/// The volumes to go through from `from` to `to` in `steps` even steps, `to`
/// last, so the change is heard as a fade rather than a jump.
pub fn fade(from: &[u32], to: &[u32], steps: u32) -> Vec<Vec<u32>> {
    if from.len() != to.len() || steps <= 1 {
        return vec![to.to_vec()];
    }
    (1..=steps)
        .map(|step| {
            from.iter()
                .zip(to)
                .map(|(&a, &b)| {
                    let (a, b) = (i64::from(a), i64::from(b));
                    (a + (b - a) * i64::from(step) / i64::from(steps)) as u32
                })
                .collect()
        })
        .collect()
}

/// Whether a stream turned down for a call, now at `now`, goes back up: only
/// when it's still where Tawam left it (give or take 1 %, for rounding). One
/// the user moved during the call stays where they put it.
pub fn restore(lowered: &Lowered, now: &[u32]) -> bool {
    now.len() == lowered.set.len()
        && now
            .iter()
            .zip(&lowered.set)
            .all(|(&a, &b)| a.abs_diff(b) <= FULL_VOLUME / 100)
}

/// The streams turned down for a call, kept in a file while they are, so a
/// crash during the call is put right at the next start.
#[derive(Debug)]
pub struct LoweredFile {
    path: PathBuf,
}

impl LoweredFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Keeps `lowered`; none removes the file.
    pub fn save(&self, lowered: &[Lowered]) {
        if lowered.is_empty() {
            let _ = std::fs::remove_file(&self.path);
        } else if let Ok(json) = serde_json::to_vec(lowered) {
            let _ = fsutil::write_private(&self.path, &json);
        }
    }

    /// What a crash left turned down; the file goes.
    pub fn take(&self) -> Vec<Lowered> {
        let lowered = std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let _ = std::fs::remove_file(&self.path);
        lowered
    }
}

/// Pausing or turning down the desktop's media while phones are in calls.
/// `K` names a phone; players and streams are named by the platform (MPRIS
/// bus names, sound server streams).
#[derive(Debug)]
pub struct CallPause<K> {
    /// Phones in a call, and since when each has been away (Unix ms).
    calls: HashMap<K, Option<i64>>,
    /// Players paused for the calls, to play again after.
    paused: Vec<String>,
    /// Streams turned down for the calls, to turn up again after.
    lowered: Vec<Lowered>,
    /// Streams turned down for calls that ended with their phone gone too
    /// long: unlike paused players, they always go back ([`Self::overdue`]).
    overdue: Vec<Lowered>,
}

impl<K: Eq + Hash + Clone> Default for CallPause<K> {
    fn default() -> Self {
        Self {
            calls: HashMap::new(),
            paused: Vec::new(),
            lowered: Vec::new(),
            overdue: Vec::new(),
        }
    }
}

impl<K: Eq + Hash + Clone> CallPause<K> {
    /// `phone` says whether it's in a call (ringing or talking).
    pub fn phase(&mut self, phone: &K, in_call: bool, now_ms: i64) -> CallAction {
        self.expire(now_ms);
        let before = !self.calls.is_empty();
        if in_call {
            self.calls.insert(phone.clone(), None);
        } else {
            self.calls.remove(phone);
        }
        match (before, !self.calls.is_empty()) {
            (false, true) => CallAction::Start,
            (true, false) => CallAction::End(Done {
                paused: std::mem::take(&mut self.paused),
                lowered: std::mem::take(&mut self.lowered),
            }),
            _ => CallAction::Nothing,
        }
    }

    /// These players were paused for the call.
    pub fn paused(&mut self, players: Vec<String>) {
        if self.calls.is_empty() {
            return; // The call ended meanwhile.
        }
        for p in players {
            if !self.paused.contains(&p) {
                self.paused.push(p);
            }
        }
    }

    /// These streams were turned down for the call. Returns the ones to turn
    /// up again now: all of them if the call ended meanwhile.
    pub fn lowered(&mut self, streams: Vec<Lowered>) -> Vec<Lowered> {
        if self.calls.is_empty() {
            return streams;
        }
        for s in streams {
            if !self.lowered.iter().any(|l| l.id == s.id) {
                self.lowered.push(s);
            }
        }
        Vec::new()
    }

    /// The streams turned down now, to put right after a crash.
    pub fn lowered_now(&self) -> Vec<Lowered> {
        self.lowered.iter().chain(&self.overdue).cloned().collect()
    }

    /// `phone` dropped off. If it was in a call, its call is over in
    /// [`RESUME_WITHIN_MS`] unless it comes back and says otherwise.
    pub fn disconnected(&mut self, phone: &K, now_ms: i64) {
        if let Some(away) = self.calls.get_mut(phone) {
            away.get_or_insert(now_ms);
        }
    }

    /// `phone` was unpaired: its call is no reason to keep anything paused,
    /// nor to play it again. Returns the streams to turn up again now.
    pub fn forget(&mut self, phone: &K) -> Vec<Lowered> {
        if self.calls.remove(phone).is_some() && self.calls.is_empty() {
            self.paused.clear();
            return std::mem::take(&mut self.lowered);
        }
        Vec::new()
    }

    /// Streams to turn up again now because their call ended with its phone
    /// gone too long.
    pub fn overdue(&mut self, now_ms: i64) -> Vec<Lowered> {
        self.expire(now_ms);
        std::mem::take(&mut self.overdue)
    }

    /// Phones away too long: their calls end without resuming anything, but
    /// streams turned down still go back up ([`Self::overdue`]).
    fn expire(&mut self, now_ms: i64) {
        let before = !self.calls.is_empty();
        self.calls
            .retain(|_, away| away.is_none_or(|since| now_ms - since <= RESUME_WITHIN_MS));
        if before && self.calls.is_empty() {
            self.paused.clear();
            self.overdue.append(&mut self.lowered);
        }
    }

    /// Whether a phone is in a call now.
    pub fn in_call(&mut self, now_ms: i64) -> bool {
        self.expire(now_ms);
        !self.calls.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(id: &str, playing: bool) -> v1::MediaPlayer {
        v1::MediaPlayer {
            id: id.into(),
            app_name: "Music".into(),
            title: format!("{id} song"),
            playing,
            can_pause: true,
            can_play: true,
            ..Default::default()
        }
    }

    fn sent(body: Option<Body>) -> Vec<v1::MediaPlayer> {
        match body {
            Some(Body::MediaPlayers(m)) => m.players,
            other => panic!("expected MediaPlayers, got {other:?}"),
        }
    }

    #[test]
    fn players_go_when_they_change_and_not_twice() {
        let mut out = Outgoing::default();
        assert_eq!(out.connected(), None, "nothing to say yet");
        let first = sent(out.players(vec![player("a", true)], true));
        assert_eq!(first[0].title, "a song");
        assert_eq!(out.players(vec![player("a", true)], true), None);
        assert!(!sent(out.players(vec![player("a", false)], true))[0].playing);
        // Nothing left: the other side hears so.
        assert!(sent(out.players(vec![], true)).is_empty());
        assert_eq!(out.players(vec![], true), None);
    }

    #[test]
    fn a_cover_goes_once_per_connection() {
        let mut out = Outgoing::default();
        let with_art = || v1::MediaPlayer {
            art: vec![1, 2, 3],
            ..player("a", true)
        };
        let first = sent(out.players(vec![with_art()], true));
        assert_eq!(first[0].art, [1, 2, 3]);
        assert_eq!(first[0].art_id, art_id(&[1, 2, 3]));
        let paused = sent(out.players(
            vec![v1::MediaPlayer {
                playing: false,
                ..with_art()
            }],
            true,
        ));
        assert!(paused[0].art.is_empty());
        assert_eq!(paused[0].art_id, first[0].art_id);
        // A new connection gets it again.
        assert_eq!(sent(out.connected())[0].art, [1, 2, 3]);
    }

    #[test]
    fn changes_while_apart_go_on_connecting() {
        let mut out = Outgoing::default();
        assert_eq!(out.players(vec![player("a", true)], false), None);
        assert_eq!(sent(out.connected()).len(), 1);
        assert!(out.has("a") && !out.has("b"));
    }

    #[test]
    fn limits_hold_both_ways() {
        let mut out = Outgoing::default();
        let many: Vec<_> = (0..20).map(|i| player(&i.to_string(), false)).collect();
        let long = v1::MediaPlayer {
            title: "x".repeat(5000),
            art: vec![0; MAX_ART + 1],
            ..player("long", true)
        };
        let players = sent(out.players([vec![long], many].concat(), true));
        assert_eq!(players.len(), MAX_PLAYERS);
        assert!(players[0].title.len() <= MAX_TEXT);
        assert!(players[0].art.is_empty() && players[0].art_id.is_empty());

        let mut incoming = Incoming::default();
        let bad = v1::MediaPlayer {
            art: vec![9; 10],
            art_id: "not its hash".into(),
            ..player("bad", false)
        };
        incoming.received(
            v1::MediaPlayers {
                players: vec![bad, player("", true)],
            },
            0,
        );
        assert_eq!(incoming.players().len(), 1);
        assert_eq!(incoming.players()[0].art, None);
    }

    #[test]
    fn covers_are_kept_by_name() {
        let mut out = Outgoing::default();
        let mut incoming = Incoming::default();
        let with_art = |playing| v1::MediaPlayer {
            art: vec![7; 100],
            ..player("a", playing)
        };
        let first = sent(out.players(vec![with_art(true)], true));
        incoming.received(v1::MediaPlayers { players: first }, 0);
        let again = sent(out.players(vec![with_art(false)], true));
        incoming.received(v1::MediaPlayers { players: again }, 0);
        let p = incoming.get("a").unwrap();
        assert_eq!(p.art.as_deref(), Some(&vec![7; 100]));
        assert!(p.info.art.is_empty());
    }

    #[test]
    fn the_one_to_show() {
        let mut incoming = Incoming::default();
        let receive = |incoming: &mut Incoming, players| {
            incoming.received(v1::MediaPlayers { players }, 0);
        };
        receive(&mut incoming, vec![player("a", false), player("b", true)]);
        assert_eq!(incoming.current().unwrap().info.id, "b");
        // b paused: it's still the one, not a.
        receive(&mut incoming, vec![player("a", false), player("b", false)]);
        assert_eq!(incoming.current().unwrap().info.id, "b");
        receive(&mut incoming, vec![player("a", false)]);
        assert_eq!(incoming.current().unwrap().info.id, "a");
        incoming.clear();
        assert!(incoming.current().is_none());
    }

    #[test]
    fn position_counts_on_while_playing() {
        let mut incoming = Incoming::default();
        let p = v1::MediaPlayer {
            position_ms: 1000,
            duration_ms: 5000,
            ..player("a", true)
        };
        incoming.received(v1::MediaPlayers { players: vec![p] }, 10_000);
        let a = incoming.get("a").unwrap();
        assert_eq!(a.position_ms(12_000), 3000);
        assert_eq!(a.position_ms(99_000), 5000);
    }

    #[test]
    fn a_call_pauses_and_its_end_resumes() {
        let mut calls = CallPause::default();
        assert_eq!(calls.phase(&1, true, 0), CallAction::Start);
        calls.paused(vec!["spotify".into()]);
        // Answering is still the same call.
        assert_eq!(calls.phase(&1, true, 5), CallAction::Nothing);
        assert_eq!(
            calls.phase(&1, false, 10),
            CallAction::End(paused(&["spotify"]))
        );
        assert_eq!(calls.phase(&1, false, 11), CallAction::Nothing);
    }

    #[test]
    fn music_waits_for_the_last_phone() {
        let mut calls = CallPause::default();
        assert_eq!(calls.phase(&1, true, 0), CallAction::Start);
        calls.paused(vec!["vlc".into()]);
        assert_eq!(calls.phase(&2, true, 1), CallAction::Nothing);
        assert_eq!(calls.phase(&1, false, 2), CallAction::Nothing);
        assert_eq!(calls.phase(&2, false, 3), CallAction::End(paused(&["vlc"])));
    }

    #[test]
    fn a_phone_back_soon_still_resumes() {
        let mut calls = CallPause::default();
        calls.phase(&1, true, 0);
        calls.paused(vec!["vlc".into()]);
        calls.disconnected(&1, 1000);
        assert!(calls.in_call(1000 + RESUME_WITHIN_MS));
        assert_eq!(
            calls.phase(&1, false, 1000 + RESUME_WITHIN_MS),
            CallAction::End(paused(&["vlc"]))
        );
    }

    #[test]
    fn a_phone_gone_too_long_resumes_nothing() {
        let mut calls = CallPause::default();
        calls.phase(&1, true, 0);
        calls.paused(vec!["vlc".into()]);
        calls.disconnected(&1, 1000);
        assert!(!calls.in_call(1001 + RESUME_WITHIN_MS));
        assert_eq!(
            calls.phase(&1, false, 2000 + RESUME_WITHIN_MS),
            CallAction::Nothing
        );
        // The next call pauses afresh.
        assert_eq!(
            calls.phase(&1, true, 3000 + RESUME_WITHIN_MS),
            CallAction::Start
        );
    }

    #[test]
    fn unpairing_mid_call_resumes_nothing() {
        let mut calls = CallPause::default();
        calls.phase(&1, true, 0);
        calls.paused(vec!["vlc".into()]);
        assert!(calls.forget(&1).is_empty());
        assert!(!calls.in_call(1));
        assert_eq!(calls.phase(&1, true, 2), CallAction::Start);
        assert_eq!(calls.phase(&1, false, 3), CallAction::End(Done::default()));
    }

    #[test]
    fn players_paused_after_the_call_ended_are_not_kept() {
        let mut calls = CallPause::default();
        calls.phase(&1, true, 0);
        calls.phase(&1, false, 1);
        calls.paused(vec!["late".into()]);
        calls.phase(&1, true, 2);
        assert_eq!(calls.phase(&1, false, 3), CallAction::End(Done::default()));
    }

    fn paused(ids: &[&str]) -> Done {
        Done {
            paused: ids.iter().map(|s| s.to_string()).collect(),
            lowered: Vec::new(),
        }
    }

    fn lowered(id: &str, before: u32, set: u32) -> Lowered {
        Lowered {
            id: id.into(),
            before: vec![before, before],
            set: vec![set, set],
        }
    }

    #[test]
    fn turning_down_waits_for_the_call_to_be_answered() {
        use v1::CallPhase::{Idle, InCall, Ringing};
        // Pausing: from the first ring.
        assert!(counts_as_call(Ringing, false));
        assert!(counts_as_call(InCall, false));
        assert!(!counts_as_call(Idle, false));
        // Turning down: a call that rings and is declined does nothing.
        let mut calls = CallPause::default();
        assert_eq!(
            calls.phase(&1, counts_as_call(Ringing, true), 0),
            CallAction::Nothing
        );
        assert_eq!(
            calls.phase(&1, counts_as_call(Idle, true), 1),
            CallAction::Nothing
        );
        // Answered: down, and back up when it ends.
        calls.phase(&1, counts_as_call(Ringing, true), 2);
        assert_eq!(
            calls.phase(&1, counts_as_call(InCall, true), 3),
            CallAction::Start
        );
        assert_eq!(
            calls.phase(&1, counts_as_call(Idle, true), 4),
            CallAction::End(Done::default())
        );
    }

    #[test]
    fn a_call_turns_down_and_its_end_turns_up() {
        let mut calls = CallPause::default();
        assert_eq!(calls.phase(&1, true, 0), CallAction::Start);
        assert!(calls.lowered(vec![lowered("7", 65536, 13107)]).is_empty());
        assert_eq!(calls.lowered_now(), vec![lowered("7", 65536, 13107)]);
        assert_eq!(
            calls.phase(&1, false, 10),
            CallAction::End(Done {
                paused: Vec::new(),
                lowered: vec![lowered("7", 65536, 13107)],
            })
        );
        assert!(calls.lowered_now().is_empty());
    }

    #[test]
    fn streams_turned_down_after_the_call_ended_go_straight_back() {
        let mut calls = CallPause::<i32>::default();
        calls.phase(&1, true, 0);
        calls.phase(&1, false, 1);
        assert_eq!(
            calls.lowered(vec![lowered("7", 65536, 13107)]),
            vec![lowered("7", 65536, 13107)]
        );
    }

    #[test]
    fn a_phone_gone_too_long_still_gets_the_volume_back() {
        let mut calls = CallPause::default();
        calls.phase(&1, true, 0);
        calls.paused(vec!["vlc".into()]);
        calls.lowered(vec![lowered("7", 65536, 13107)]);
        calls.disconnected(&1, 1000);
        assert!(calls.overdue(1000 + RESUME_WITHIN_MS).is_empty());
        assert_eq!(
            calls.overdue(1001 + RESUME_WITHIN_MS),
            vec![lowered("7", 65536, 13107)]
        );
        assert!(calls.overdue(1002 + RESUME_WITHIN_MS).is_empty());
        // The pause isn't undone.
        assert_eq!(
            calls.phase(&1, false, 2000 + RESUME_WITHIN_MS),
            CallAction::Nothing
        );
    }

    #[test]
    fn unpairing_mid_call_turns_the_volume_back_up() {
        let mut calls = CallPause::default();
        calls.phase(&1, true, 0);
        calls.phase(&2, true, 0);
        calls.lowered(vec![lowered("7", 65536, 13107)]);
        assert!(calls.forget(&1).is_empty(), "phone 2 is still in a call");
        assert_eq!(calls.forget(&2), vec![lowered("7", 65536, 13107)]);
    }

    #[test]
    fn call_volume_is_a_share_of_each_channel() {
        assert_eq!(call_volume(&[65536, 32768], 20), Some(vec![13107, 6553]));
        assert_eq!(call_volume(&[0, 0], 20), None);
        // Out of range shares are brought in.
        assert_eq!(call_volume(&[65536], 0), Some(vec![3276]));
        assert_eq!(call_volume(&[65536], 100), Some(vec![58982]));
    }

    #[test]
    fn fades_end_where_asked() {
        assert_eq!(
            fade(&[100, 200], &[0, 100], 4),
            vec![vec![75, 175], vec![50, 150], vec![25, 125], vec![0, 100]]
        );
        assert_eq!(fade(&[0, 0], &[10, 20], 2), vec![vec![5, 10], vec![10, 20]]);
        assert_eq!(fade(&[1], &[10, 20], 4), vec![vec![10, 20]]);
    }

    #[test]
    fn a_stream_the_user_moved_stays_put() {
        let l = lowered("7", 65536, 13107);
        assert!(restore(&l, &[13107, 13107]));
        assert!(restore(&l, &[13107 + 600, 13107 - 600]), "rounding");
        assert!(!restore(&l, &[40000, 40000]));
        assert!(!restore(&l, &[13107]));
    }

    #[test]
    fn the_file_keeps_what_is_turned_down() {
        let dir = tempfile::tempdir().unwrap();
        let file = LoweredFile::new(dir.path().join("call-volume.json"));
        file.save(&[lowered("7", 65536, 13107)]);
        assert_eq!(file.take(), vec![lowered("7", 65536, 13107)]);
        assert!(file.take().is_empty(), "taken once");
        file.save(&[lowered("7", 65536, 13107)]);
        file.save(&[]);
        assert!(file.take().is_empty());
    }
}
