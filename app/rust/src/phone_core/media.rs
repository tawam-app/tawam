//! Media control, the phone's side (docs/media.md): tells the desktop when a
//! call rings or goes on, sends what the phone plays to the desktop, and shows
//! what the desktop plays in a media notification. Android reads calls and
//! media sessions (`PhoneMedia.kt`); `tawam_core::media_control` keeps the
//! rules.

#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tawam_core::identity::DeviceId;
use tawam_core::links;
use tawam_core::media_control::{Outgoing, MAX_ID};
use tawam_core::protocol::{v1, Body};
use tawam_core::settings::Settings;

use super::mirror::wake;
use super::{unix_ms, CurrentLink, Links, PhoneCore, MAX_COMMANDS};

/// Android apps that play what YouTube links lead to.
const VIDEO_APPS: [&str; 3] = [
    "com.google.android.youtube",
    "com.google.android.apps.youtube.music",
    "org.schabi.newpipe",
];

/// The desktop's user acted on one of the phone's players.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaCommand {
    pub player_id: String,
    pub action: v1::MediaAction,
    pub position_ms: i64,
}

/// The desktop's player to show in the phone's media notification.
#[derive(Clone, Debug, PartialEq)]
pub struct DesktopMedia {
    pub info: v1::MediaPlayer,
    pub art: Option<Arc<Vec<u8>>>,
    pub position_ms: i64,
}

static MEDIA_COMMANDS: Mutex<VecDeque<MediaCommand>> = Mutex::new(VecDeque::new());
/// The latest desktop player to show (`Some(None)`: hide it), until taken.
static DESKTOP_MEDIA: Mutex<Option<Option<DesktopMedia>>> = Mutex::new(None);

pub fn take_media_commands() -> Vec<MediaCommand> {
    MEDIA_COMMANDS.lock().expect("lock").drain(..).collect()
}

/// What to show for the desktop's media, if it changed since last taken.
pub fn take_desktop_media() -> Option<Option<DesktopMedia>> {
    DESKTOP_MEDIA.lock().expect("lock").take()
}

#[derive(Debug, Default)]
pub(super) struct PhoneMedia {
    call: v1::CallPhase,
    /// The phone's players as Android last read them, before the switches.
    local: Vec<v1::MediaPlayer>,
    /// When it read them.
    local_at_ms: i64,
    /// The desktop whose player the media notification shows.
    shown: Option<DeviceId>,
    /// Counts desktops starting and stopping to play, to tell which played
    /// last.
    plays: u64,
}

impl PhoneCore {
    /// Android's call state changed (ringing, in a call, or neither).
    pub fn call_state(&self, phase: v1::CallPhase) {
        let links = self.lock_links();
        let mut media = self.media.lock().expect("lock");
        if media.call == phase {
            return;
        }
        media.call = phase;
        drop(media);
        self.log(format!("call: {}", phase.as_str_name()));
        for current in links.values().filter(|c| c.connected) {
            current.link.send(call_body(phase));
        }
    }

    /// A shared video link, starting where the phone's video app is up to.
    /// Android doesn't say which video a session is playing, so only while
    /// one plays, which is when sharing from its own screen.
    pub(super) fn at_playing_position(&self, link: String) -> String {
        let Some(url) = links::Url::parse(&link).ok().filter(links::is_video) else {
            return link;
        };
        let media = self.media.lock().expect("lock");
        let playing = media.local.iter().find(|p| {
            p.playing
                && VIDEO_APPS
                    .iter()
                    .any(|app| p.id.split('/').next() == Some(*app))
        });
        let Some(player) = playing else {
            return link;
        };
        let secs = (player.position_ms + unix_ms() - media.local_at_ms).max(0) / 1000;
        links::at_video_time(&url, secs as u64).into()
    }

    /// The phone's media sessions now.
    pub fn media_players(&self, players: Vec<v1::MediaPlayer>) {
        let mut links = self.lock_links();
        let mut media = self.media.lock().expect("lock");
        media.local = players;
        media.local_at_ms = unix_ms();
        for current in links.values_mut() {
            let shared = shared_players(&media, &current.settings);
            if let Some(body) = current.outgoing.players(shared, current.connected) {
                current.link.send(body);
            }
        }
    }

    /// The user pressed a button in the desktop's media notification: do it
    /// to the player shown there, on its desktop.
    pub fn desktop_media_command(&self, action: v1::MediaAction, position_ms: i64) {
        let links = self.lock_links();
        let shown = self.media.lock().expect("lock").shown;
        let Some(current) = shown.and_then(|d| links.get(&d)) else {
            return;
        };
        let Some(player_id) = current.incoming.current().map(|p| p.info.id.clone()) else {
            return;
        };
        let mut command = v1::MediaCommand {
            player_id,
            position_ms,
            ..Default::default()
        };
        command.set_action(action);
        current.link.send(Body::MediaCommand(command));
    }

    /// The phone's players as a desktop newly paired with `settings` is to
    /// hear them on connecting.
    pub(super) fn players_for(&self, settings: &Settings) -> Outgoing {
        let mut outgoing = Outgoing::default();
        let media = self.media.lock().expect("lock");
        outgoing.players(shared_players(&media, settings), false);
        outgoing
    }

    /// The media switch may have changed: the desktop hears the new list.
    pub(super) fn media_settings_changed(&self, current: &mut CurrentLink) {
        let shared = shared_players(&self.media.lock().expect("lock"), &current.settings);
        if let Some(body) = current.outgoing.players(shared, current.connected) {
            current.link.send(body);
        }
    }

    /// Just connected: the call state and players.
    pub(super) fn media_connected(&self, current: &mut CurrentLink) {
        current
            .link
            .send(call_body(self.media.lock().expect("lock").call));
        if let Some(body) = current.outgoing.connected() {
            current.link.send(body);
        }
    }

    /// The desktop is gone: so is its media.
    pub(super) fn media_disconnected(&self, links: &mut Links, desktop: DeviceId) {
        if let Some(current) = links.get_mut(&desktop) {
            current.incoming.clear();
        }
        if self.media.lock().expect("lock").shown == Some(desktop) {
            self.show_media(links, desktop);
        }
    }

    /// `from`'s players changed.
    pub(super) fn players_received(
        &self,
        links: &mut Links,
        from: DeviceId,
        players: v1::MediaPlayers,
    ) {
        let Some(current) = links.get_mut(&from) else {
            return;
        };
        let was_playing = current.incoming.current().is_some_and(|p| p.info.playing);
        current.incoming.received(players, unix_ms());
        let playing = current.incoming.current().is_some_and(|p| p.info.playing);
        if playing != was_playing {
            let mut media = self.media.lock().expect("lock");
            media.plays += 1;
            current.played = media.plays;
        }
        self.show_media(links, from);
    }

    /// Shows the desktop that played last, one playing now first, after
    /// `changed`'s players did.
    fn show_media(&self, links: &Links, changed: DeviceId) {
        let winner = links
            .iter()
            .filter_map(|(id, c)| {
                let player = c.incoming.current()?;
                Some(((player.info.playing, c.played), *id, player))
            })
            .max_by_key(|(order, ..)| *order);
        let mut media = self.media.lock().expect("lock");
        let shown = winner.as_ref().map(|(_, id, _)| *id);
        // Another desktop's news leaves the one shown as it is.
        if shown == media.shown && shown != Some(changed) {
            return;
        }
        media.shown = shown;
        drop(media);
        let now = unix_ms();
        show_desktop_media(winner.map(|(_, _, p)| DesktopMedia {
            info: p.info.clone(),
            art: p.art.clone(),
            position_ms: p.position_ms(now),
        }));
    }

    /// A desktop's user acted on one of the phone's players.
    pub(super) fn media_command(&self, current: &CurrentLink, command: v1::MediaCommand) {
        let ours = command.player_id.len() <= MAX_ID
            && current.settings.media_share
            && current.outgoing.has(&command.player_id);
        if !ours || command.action() == v1::MediaAction::Unspecified {
            return;
        }
        let mut queue = MEDIA_COMMANDS.lock().expect("lock");
        if queue.len() >= MAX_COMMANDS {
            queue.pop_front();
        }
        queue.push_back(MediaCommand {
            action: command.action(),
            player_id: command.player_id,
            position_ms: command.position_ms.max(0),
        });
        drop(queue);
        wake();
    }
}

fn shared_players(media: &PhoneMedia, settings: &Settings) -> Vec<v1::MediaPlayer> {
    if settings.media_share {
        media.local.clone()
    } else {
        Vec::new()
    }
}

fn call_body(phase: v1::CallPhase) -> Body {
    let mut state = v1::CallState::default();
    state.set_phase(phase);
    Body::CallState(state)
}

fn show_desktop_media(shown: Option<DesktopMedia>) {
    *DESKTOP_MEDIA.lock().expect("lock") = Some(shown);
    wake();
}
