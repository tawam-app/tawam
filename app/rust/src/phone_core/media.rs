//! Media control, the phone's side (docs/media.md): tells the desktop when a
//! call rings or goes on, sends what the phone plays to the desktop, and shows
//! what the desktop plays in a media notification. Android reads calls and
//! media sessions (`PhoneMedia.kt`); `tawam_core::media_control` keeps the
//! rules.

#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tawam_core::links;
use tawam_core::media_control::{Incoming, Outgoing, MAX_ID};
use tawam_core::protocol::{v1, Body};

use super::mirror::wake;
use super::{unix_ms, CurrentLink, PhoneCore, MAX_COMMANDS};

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
    /// The phone's players as Android last read them, before the switch.
    local: Vec<v1::MediaPlayer>,
    /// When it read them.
    local_at_ms: i64,
    outgoing: Outgoing,
    /// The desktop's players.
    incoming: Incoming,
}

impl PhoneCore {
    /// Android's call state changed (ringing, in a call, or neither).
    pub fn call_state(&self, phase: v1::CallPhase) {
        let link = self.lock_link();
        let mut media = self.media.lock().expect("lock");
        if media.call == phase {
            return;
        }
        media.call = phase;
        drop(media);
        self.log(format!("call: {}", phase.as_str_name()));
        if let Some(current) = link.as_ref().filter(|c| c.connected) {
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
        let link = self.lock_link();
        let connected = link.as_ref().is_some_and(|c| c.connected);
        let mut media = self.media.lock().expect("lock");
        media.local = players;
        media.local_at_ms = unix_ms();
        let shared = self.shared_players(&media);
        let body = media.outgoing.players(shared, connected);
        drop(media);
        if let (Some(body), Some(current)) = (body, link.as_ref()) {
            current.link.send(body);
        }
    }

    /// The user pressed a button in the desktop's media notification: do it
    /// to the desktop's player shown there.
    pub fn desktop_media_command(&self, action: v1::MediaAction, position_ms: i64) {
        let Some(player_id) = self
            .media
            .lock()
            .expect("lock")
            .incoming
            .current()
            .map(|p| p.info.id.clone())
        else {
            return;
        };
        let mut command = v1::MediaCommand {
            player_id,
            position_ms,
            ..Default::default()
        };
        command.set_action(action);
        self.send(Body::MediaCommand(command));
    }

    /// The media switch may have changed: the desktop hears the new list.
    pub(super) fn media_settings_changed(&self) {
        let link = self.lock_link();
        let connected = link.as_ref().is_some_and(|c| c.connected);
        let mut media = self.media.lock().expect("lock");
        let shared = self.shared_players(&media);
        let body = media.outgoing.players(shared, connected);
        drop(media);
        if let (Some(body), Some(current)) = (body, link.as_ref()) {
            current.link.send(body);
        }
    }

    fn shared_players(&self, media: &PhoneMedia) -> Vec<v1::MediaPlayer> {
        if self.settings().media_share {
            media.local.clone()
        } else {
            Vec::new()
        }
    }

    /// Just connected (the link lock is held): the call state and players.
    pub(super) fn media_connected(&self, current: &CurrentLink) {
        let mut media = self.media.lock().expect("lock");
        current.link.send(call_body(media.call));
        if let Some(body) = media.outgoing.connected() {
            current.link.send(body);
        }
    }

    /// The desktop is gone: so is its media notification.
    pub(super) fn media_disconnected(&self) {
        let mut media = self.media.lock().expect("lock");
        if media.incoming.current().is_some() {
            media.incoming.clear();
            show_desktop_media(None);
        }
    }

    pub(super) fn media_message(&self, body: Body) {
        match body {
            Body::MediaPlayers(players) => {
                let mut media = self.media.lock().expect("lock");
                let now = unix_ms();
                media.incoming.received(players, now);
                let shown = media.incoming.current().map(|p| DesktopMedia {
                    info: p.info.clone(),
                    art: p.art.clone(),
                    position_ms: p.position_ms(now),
                });
                drop(media);
                show_desktop_media(shown);
            }
            Body::MediaCommand(command) => {
                let ours = command.player_id.len() <= MAX_ID
                    && self.settings().media_share
                    && self
                        .media
                        .lock()
                        .expect("lock")
                        .outgoing
                        .has(&command.player_id);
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
            _ => {}
        }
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
