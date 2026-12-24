//! The iPhone's screen (docs/ios-macos.md, decision 9): the desktop asks
//! with `MediaStart`; the app asks the user; on yes the core makes a key for
//! this one session, names it in `MediaHelper`, and once the desktop's
//! `MediaHelperReady` comes, hands the app a one-use record for the
//! broadcast extension, which connects on its own (`app/broadcast`). The
//! session then outlives this app's link: iOS suspends the app, not the
//! extension.
//!
//! [`HelperScreen`] decides; [`PhoneCore`] carries out what it says.

#![cfg_attr(not(target_os = "ios"), allow(dead_code))]

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tawam_core::capabilities::MIRROR_HELPER;
use tawam_core::discovery::canonical_addr;
use tawam_core::identity::{DeviceId, DeviceIdentity, Zeroizing};
use tawam_core::link::phone::LinkStatus;
use tawam_core::media;
use tawam_core::protocol::{v1, Body};

use super::mirror::wake;
use super::{hex, send_to, CurrentLink, Links, PhoneCore, MAX_COMMANDS};

/// What the core asks of the iOS app for the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenCommand {
    /// A desktop asks for the screen: ask the user (if the app is on
    /// screen), then call [`PhoneCore::screen_accepted`] or
    /// [`PhoneCore::screen_stopped`]. Replaces any session before.
    Ask {
        desktop_id: String,
        /// Its name, to show.
        desktop: String,
        /// The longest side to send, in pixels.
        max_size: u32,
    },
    /// The desktop is waiting for the extension: save this record (JSON) in
    /// the Keychain group only the app and the extension share, and show the
    /// broadcast picker.
    Granted(Zeroizing<String>),
    /// The session is over: wipe the record, close the picker, end the
    /// broadcast.
    Stop,
}

/// Longest the desktop has to answer `MediaHelper`.
pub(super) const READY_TIMEOUT: Duration = Duration::from_secs(15);
/// Less time than this to connect in and the user can't make it.
const LEAST_TTL_MS: u64 = 10_000;
/// Taken off the desktop's deadline: the extension needs a moment to connect.
const CONNECT_MARGIN_MS: u64 = 3_000;

enum Phase {
    /// Waiting for the user.
    Asking,
    /// The user said yes; waiting for the desktop's grant.
    Offered {
        identity: DeviceIdentity,
        since: Instant,
    },
    /// The record went to the app; the extension sends (or will).
    Granted,
}

struct Session {
    /// The desktop that asked: only it is sent to and listened to.
    desktop: DeviceId,
    id: Vec<u8>,
    max_size: u32,
    phase: Phase,
}

/// What [`HelperScreen`] wants done.
#[derive(Debug, PartialEq)]
pub(super) enum Action {
    Send(Body),
    Command(ScreenCommand),
    Log(&'static str),
}

/// Where the extension connects, and what it sends, when the grant comes.
pub(super) struct Place {
    pub desktop: DeviceId,
    /// The address this phone reaches the desktop at; `None` if it's away.
    pub addr: Option<SocketAddr>,
    /// Unix time, ms.
    pub now_ms: u64,
    pub sound: bool,
}

/// The one screen session there can be, as a state machine.
#[derive(Default)]
pub(super) struct HelperScreen {
    session: Option<Session>,
}

fn stop(id: &[u8], reason: v1::MediaStopReason) -> Action {
    let mut stop = v1::MediaStop {
        session_id: id.to_vec(),
        ..Default::default()
    };
    stop.set_reason(reason);
    Action::Send(Body::MediaStop(stop))
}

impl HelperScreen {
    /// Whether session `id` is the current one, and `desktop`'s.
    pub fn owns(&self, desktop: DeviceId, id: &[u8]) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.desktop == desktop && s.id == id)
    }

    /// The desktop of the current session.
    pub fn desktop(&self) -> Option<DeviceId> {
        self.session.as_ref().map(|s| s.desktop)
    }

    /// `desktop` asks: `enabled` is the phone's setting for it,
    /// `desktop_helps` whether it takes helper connections. What this returns
    /// to send goes to `desktop`.
    pub fn asked(
        &mut self,
        desktop: DeviceId,
        name: &str,
        start: &v1::MediaStart,
        enabled: bool,
        desktop_helps: bool,
    ) -> Vec<Action> {
        if start.session_id.len() != media::SESSION_ID_LEN {
            return Vec::new();
        }
        let mut actions = Vec::new();
        let taken = self.session.as_ref().is_some_and(|s| s.desktop != desktop);
        // A new ask replaces the session before, whatever the answer; another
        // desktop's is left alone.
        if !taken && self.session.take().is_some() {
            actions.push(Action::Command(ScreenCommand::Stop));
        }
        if start.kind() != v1::MediaKind::Screen {
            actions.push(stop(&start.session_id, v1::MediaStopReason::Failed));
        } else if !enabled {
            actions.push(Action::Log("the screen asked for, but it's off"));
            actions.push(stop(&start.session_id, v1::MediaStopReason::Off));
        } else if !desktop_helps {
            actions.push(Action::Log(
                "the screen asked for, but the desktop can't take an iPhone's",
            ));
            actions.push(stop(&start.session_id, v1::MediaStopReason::Failed));
        } else if taken {
            actions.push(Action::Log(
                "the screen asked for while another desktop has it",
            ));
            actions.push(stop(&start.session_id, v1::MediaStopReason::Failed));
        } else {
            let max_size = match start.max_size {
                0 => media::DEFAULT_MAX_SIZE,
                n => n.clamp(320, 4096),
            };
            self.session = Some(Session {
                desktop,
                id: start.session_id.clone(),
                max_size,
                phase: Phase::Asking,
            });
            actions.push(Action::Log("the screen asked for by the desktop"));
            actions.push(Action::Command(ScreenCommand::Ask {
                desktop_id: desktop.to_hex(),
                desktop: name.to_owned(),
                max_size,
            }));
        }
        actions
    }

    /// The user said yes: a key for this session alone, named to the
    /// desktop.
    pub fn accepted(&mut self, now: Instant) -> Vec<Action> {
        let Some(session) = self
            .session
            .as_mut()
            .filter(|s| matches!(s.phase, Phase::Asking))
        else {
            return Vec::new();
        };
        let Ok(identity) = DeviceIdentity::generate() else {
            let id = self.session.take().map(|s| s.id).unwrap_or_default();
            return vec![
                stop(&id, v1::MediaStopReason::Failed),
                Action::Command(ScreenCommand::Stop),
            ];
        };
        let offer = v1::MediaHelper {
            session_id: session.id.clone(),
            helper_id: identity.id().as_bytes().to_vec(),
        };
        session.phase = Phase::Offered {
            identity,
            since: now,
        };
        vec![
            Action::Log("the screen accepted on the phone"),
            Action::Send(Body::MediaHelper(offer)),
        ]
    }

    /// The app ended it: the user said no or stopped the broadcast, the app
    /// left the screen, the picker timed out, or the broadcast failed.
    pub fn stopped(&mut self, reason: v1::MediaStopReason) -> Vec<Action> {
        let Some(session) = self.session.take() else {
            return Vec::new();
        };
        vec![
            stop(&session.id, reason),
            Action::Log(match reason {
                v1::MediaStopReason::Denied => "the screen refused on the phone",
                v1::MediaStopReason::Background => "the screen asked for while Tawam was away",
                v1::MediaStopReason::Failed => "the screen failed on the phone",
                _ => "the screen stopped on the phone",
            }),
        ]
    }

    /// The desktop granted the key: the record for the extension.
    pub fn ready(&mut self, ready: &v1::MediaHelperReady, place: Place) -> Vec<Action> {
        let Some(session) = self
            .session
            .as_mut()
            .filter(|s| s.id == ready.session_id && matches!(s.phase, Phase::Offered { .. }))
        else {
            return Vec::new();
        };
        let ttl = u64::from(ready.connect_ttl_ms);
        let (Some(addr), true) = (place.addr, ttl >= LEAST_TTL_MS) else {
            let id = self.session.take().map(|s| s.id).unwrap_or_default();
            return vec![
                Action::Log("the screen's grant came too late to use"),
                stop(&id, v1::MediaStopReason::Failed),
                Action::Command(ScreenCommand::Stop),
            ];
        };
        let Phase::Offered { identity, .. } = std::mem::replace(&mut session.phase, Phase::Granted)
        else {
            unreachable!("checked above");
        };
        let record = Zeroizing::new(format!(
            concat!(
                "{{\"v\":1,\"session_id\":\"{}\",\"desktop_id\":\"{}\",\"address\":\"{}\",",
                "\"cert\":\"{}\",\"key\":\"{}\",\"expires_at_ms\":{},\"max_size\":{},",
                "\"sound\":{}}}"
            ),
            hex(&session.id),
            place.desktop.to_hex(),
            canonical_addr(addr),
            hex(identity.cert_der()),
            Zeroizing::new(hex(identity.key_der())).as_str(),
            place.now_ms + ttl - CONNECT_MARGIN_MS,
            session.max_size,
            place.sound,
        ));
        vec![
            Action::Log("the desktop is waiting for the screen"),
            Action::Command(ScreenCommand::Granted(record)),
        ]
    }

    /// `desktop` stopped session `id`.
    pub fn desktop_stopped(&mut self, desktop: DeviceId, id: &[u8]) -> Vec<Action> {
        if !self.owns(desktop, id) {
            return Vec::new();
        }
        self.session = None;
        vec![
            Action::Log("the screen stopped on the desktop"),
            Action::Command(ScreenCommand::Stop),
        ]
    }

    /// This app's link dropped (iOS suspends it when it leaves the screen):
    /// a granted session goes on, the extension has a link of its own. One
    /// still being set up can't finish. Never sends: the link is gone.
    pub fn link_lost(&mut self) -> Vec<Action> {
        if self
            .session
            .as_ref()
            .is_none_or(|s| matches!(s.phase, Phase::Granted))
        {
            return Vec::new();
        }
        self.session = None;
        vec![
            Action::Log("the screen ended: lost the connection"),
            Action::Command(ScreenCommand::Stop),
        ]
    }

    /// Unpaired, or the core stopped: everything ends. Never sends.
    pub fn unpaired(&mut self) -> Vec<Action> {
        if self.session.take().is_none() {
            return Vec::new();
        }
        vec![Action::Command(ScreenCommand::Stop)]
    }

    /// No grant in time: the session fails.
    pub fn tick(&mut self, now: Instant) -> Vec<Action> {
        let late = self.session.as_ref().is_some_and(|s| {
            matches!(s.phase, Phase::Offered { since, .. } if now.duration_since(since) >= READY_TIMEOUT)
        });
        if !late {
            return Vec::new();
        }
        let id = self.session.take().map(|s| s.id).unwrap_or_default();
        vec![
            Action::Log("the desktop didn't answer for the screen"),
            stop(&id, v1::MediaStopReason::Failed),
            Action::Command(ScreenCommand::Stop),
        ]
    }
}

/// Commands for the iOS app, oldest first; wakes the same listener as the
/// camera.
static SCREEN_COMMANDS: Mutex<VecDeque<ScreenCommand>> = Mutex::new(VecDeque::new());

pub fn take_screen_commands() -> Vec<ScreenCommand> {
    SCREEN_COMMANDS.lock().expect("lock").drain(..).collect()
}

fn command(command: ScreenCommand) {
    let mut queue = SCREEN_COMMANDS.lock().expect("lock");
    if queue.len() >= MAX_COMMANDS {
        queue.pop_front();
    }
    queue.push_back(command);
    drop(queue);
    wake();
}

impl PhoneCore {
    /// Handles `body` from `from` if it's for an iPhone's screen.
    pub(super) fn screen_message(
        &'static self,
        links: &Links,
        from: DeviceId,
        body: &Body,
    ) -> bool {
        let actions = match body {
            Body::MediaStart(start) => {
                let Some(current) = links.get(&from) else {
                    return true;
                };
                let helps = !current.link.refuses(MIRROR_HELPER);
                self.screen.lock().expect("lock").asked(
                    from,
                    current.name(),
                    start,
                    current.settings.screen_mirror,
                    helps,
                )
            }
            Body::MediaStop(stop) => self
                .screen
                .lock()
                .expect("lock")
                .desktop_stopped(from, &stop.session_id),
            Body::MediaHelperReady(ready) => {
                let mut screen = self.screen.lock().expect("lock");
                match links.get(&from) {
                    Some(current) if screen.owns(from, &ready.session_id) => {
                        screen.ready(ready, screen_place(from, current))
                    }
                    _ => Vec::new(),
                }
            }
            // The extension hears the desktop's controls itself.
            Body::MediaControl(_) | Body::MediaInput(_) => Vec::new(),
            _ => return false,
        };
        self.screen_run(links, from, actions);
        true
    }

    /// The user said yes to showing the screen.
    pub fn screen_accepted(&'static self) {
        let links = self.lock_links();
        let mut screen = self.screen.lock().expect("lock");
        let Some(desktop) = screen.desktop() else {
            return;
        };
        let actions = screen.accepted(Instant::now());
        drop(screen);
        if actions.iter().any(|a| matches!(a, Action::Send(_))) {
            self.runtime.spawn(async move {
                tokio::time::sleep(READY_TIMEOUT).await;
                self.screen_end(|screen| screen.tick(Instant::now()));
            });
        }
        self.screen_run(&links, desktop, actions);
    }

    /// The app ended the session (see [`HelperScreen::stopped`]).
    pub fn screen_stopped(&self, reason: v1::MediaStopReason) {
        self.screen_end(|screen| screen.stopped(reason));
    }

    fn screen_end(&self, end: impl FnOnce(&mut HelperScreen) -> Vec<Action>) {
        let links = self.lock_links();
        let mut screen = self.screen.lock().expect("lock");
        let Some(desktop) = screen.desktop() else {
            return;
        };
        let actions = end(&mut screen);
        drop(screen);
        self.screen_run(&links, desktop, actions);
    }

    /// This app's link to `desktop` dropped.
    pub(super) fn screen_link_lost(&self, links: &Links, desktop: DeviceId) {
        let mut screen = self.screen.lock().expect("lock");
        if screen.desktop() != Some(desktop) {
            return;
        }
        let actions = screen.link_lost();
        drop(screen);
        self.screen_run(links, desktop, actions);
    }

    /// `desktop` was unpaired, or its link stopped.
    pub(super) fn screen_unpaired(&self, links: &Links, desktop: DeviceId) {
        let mut screen = self.screen.lock().expect("lock");
        if screen.desktop() != Some(desktop) {
            return;
        }
        let actions = screen.unpaired();
        drop(screen);
        self.screen_run(links, desktop, actions);
    }

    fn screen_run(&self, links: &Links, desktop: DeviceId, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Send(body) => send_to(links, &desktop, body),
                Action::Command(c) => command(c),
                Action::Log(text) => self.log(text),
            }
        }
    }
}

/// Where the extension finds `desktop`.
fn screen_place(desktop: DeviceId, current: &CurrentLink) -> Place {
    let addr = match *current.link.watch_status().borrow() {
        LinkStatus::Connected { addr, .. } => Some(addr),
        _ => None,
    };
    Place {
        desktop,
        addr,
        now_ms: u64::try_from(super::unix_ms()).unwrap_or(0),
        sound: current.settings.screen_sound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desk() -> DeviceId {
        DeviceId::from_bytes(&[1; 32]).expect("32 bytes")
    }

    fn start(kind: v1::MediaKind) -> v1::MediaStart {
        let mut start = v1::MediaStart {
            session_id: media::new_session_id(),
            max_size: 1280,
            ..Default::default()
        };
        start.set_kind(kind);
        start
    }

    fn sends(actions: &[Action]) -> Vec<&Body> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Send(body) => Some(body),
                _ => None,
            })
            .collect()
    }

    fn commands(actions: &[Action]) -> Vec<&ScreenCommand> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Command(c) => Some(c),
                _ => None,
            })
            .collect()
    }

    fn stop_reason(actions: &[Action]) -> Option<v1::MediaStopReason> {
        sends(actions).into_iter().find_map(|b| match b {
            Body::MediaStop(stop) => Some(stop.reason()),
            _ => None,
        })
    }

    fn place(sound: bool) -> Place {
        Place {
            desktop: DeviceIdentity::generate().unwrap().id(),
            addr: Some("[::ffff:192.168.1.20]:47900".parse().unwrap()),
            now_ms: 1_000_000,
            sound,
        }
    }

    fn ready(id: &[u8], ttl_ms: u32) -> v1::MediaHelperReady {
        v1::MediaHelperReady {
            session_id: id.to_vec(),
            connect_ttl_ms: ttl_ms,
        }
    }

    /// A session asked for and accepted; the helper's ID it named.
    fn offered(screen: &mut HelperScreen) -> (v1::MediaStart, Vec<u8>) {
        let start = start(v1::MediaKind::Screen);
        screen.asked(desk(), "Workstation", &start, true, true);
        let actions = screen.accepted(Instant::now());
        let helper = match sends(&actions)[..] {
            [Body::MediaHelper(offer)] => {
                assert_eq!(offer.session_id, start.session_id);
                offer.helper_id.clone()
            }
            ref other => panic!("not an offer: {other:?}"),
        };
        (start, helper)
    }

    fn granted(screen: &mut HelperScreen, sound: bool) -> (v1::MediaStart, Vec<u8>, String) {
        let (start, helper) = offered(screen);
        let actions = screen.ready(&ready(&start.session_id, 60_000), place(sound));
        let record = match commands(&actions)[..] {
            [ScreenCommand::Granted(record)] => record.to_string(),
            ref other => panic!("not granted: {other:?}"),
        };
        (start, helper, record)
    }

    #[test]
    fn the_user_decides_before_anything_is_offered() {
        let mut screen = HelperScreen::default();
        let start = start(v1::MediaKind::Screen);
        let actions = screen.asked(desk(), "Workstation", &start, true, true);
        assert!(sends(&actions).is_empty());
        assert_eq!(
            commands(&actions),
            [&ScreenCommand::Ask {
                desktop_id: desk().to_hex(),
                desktop: "Workstation".into(),
                max_size: 1280
            }]
        );
        // A grant can't come before the user said yes.
        assert!(screen
            .ready(&ready(&start.session_id, 60_000), place(false))
            .is_empty());
        // Saying no tells the desktop, once.
        let actions = screen.stopped(v1::MediaStopReason::Denied);
        assert_eq!(stop_reason(&actions), Some(v1::MediaStopReason::Denied));
        assert!(screen.accepted(Instant::now()).is_empty());
        assert!(screen.stopped(v1::MediaStopReason::Denied).is_empty());
    }

    #[test]
    fn each_session_gets_a_fresh_key_and_a_one_use_record() {
        let mut screen = HelperScreen::default();
        let (start, helper, record) = granted(&mut screen, true);
        assert_eq!(helper.len(), 32);
        let field = |name: &str| {
            let at = record.find(&format!("\"{name}\":")).unwrap() + name.len() + 3;
            let rest = &record[at..];
            rest[..rest.find([',', '}']).unwrap()]
                .trim_matches('"')
                .to_string()
        };
        assert_eq!(field("session_id"), hex(&start.session_id));
        assert_eq!(field("address"), "192.168.1.20:47900");
        assert_eq!(
            field("expires_at_ms"),
            (1_000_000 + 60_000 - 3_000).to_string()
        );
        assert_eq!(field("max_size"), "1280");
        assert_eq!(field("sound"), "true");
        let cert = (0..field("cert").len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&field("cert")[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>();
        let key = (0..field("key").len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&field("key")[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>();
        let identity = DeviceIdentity::from_parts(cert, key).unwrap();
        assert_eq!(identity.id().as_bytes().to_vec(), helper);
        // A second grant for it is ignored: the key is gone.
        assert!(screen
            .ready(&ready(&start.session_id, 60_000), place(true))
            .is_empty());
        // The next session's key isn't this one.
        let (_, other, _) = granted(&mut screen, false);
        assert_ne!(other, helper);
    }

    #[test]
    fn refused_without_the_setting_or_a_desktop_that_helps() {
        let mut screen = HelperScreen::default();
        let actions = screen.asked(desk(), "W", &start(v1::MediaKind::Screen), false, true);
        assert_eq!(stop_reason(&actions), Some(v1::MediaStopReason::Off));
        assert!(commands(&actions).is_empty());
        let actions = screen.asked(desk(), "W", &start(v1::MediaKind::Screen), true, false);
        assert_eq!(stop_reason(&actions), Some(v1::MediaStopReason::Failed));
        assert!(commands(&actions).is_empty());
        assert!(screen.accepted(Instant::now()).is_empty());
        // A session ID of the wrong length isn't answered at all.
        let mut bad = start(v1::MediaKind::Screen);
        bad.session_id.truncate(4);
        assert!(screen.asked(desk(), "W", &bad, true, true).is_empty());
    }

    #[test]
    fn a_link_drop_keeps_a_granted_session_but_ends_one_being_set_up() {
        let mut screen = HelperScreen::default();
        let (start, _, _) = granted(&mut screen, false);
        assert!(screen.link_lost().is_empty());
        assert!(screen.owns(desk(), &start.session_id));
        // The desktop's stop still ends it, once the link is back.
        let actions = screen.desktop_stopped(desk(), &start.session_id);
        assert_eq!(commands(&actions), [&ScreenCommand::Stop]);
        assert!(!screen.owns(desk(), &start.session_id));

        let (start, _) = offered(&mut screen);
        let actions = screen.link_lost();
        assert!(sends(&actions).is_empty());
        assert_eq!(commands(&actions), [&ScreenCommand::Stop]);
        assert!(!screen.owns(desk(), &start.session_id));

        // Unpairing ends even a granted one.
        granted(&mut screen, false);
        let actions = screen.unpaired();
        assert!(sends(&actions).is_empty());
        assert_eq!(commands(&actions), [&ScreenCommand::Stop]);
    }

    #[test]
    fn a_new_ask_replaces_the_session() {
        let mut screen = HelperScreen::default();
        let (old, _, _) = granted(&mut screen, false);
        let new = start(v1::MediaKind::Screen);
        let actions = screen.asked(desk(), "W", &new, true, true);
        assert!(matches!(
            commands(&actions)[..],
            [ScreenCommand::Stop, ScreenCommand::Ask { .. }]
        ));
        assert!(screen.owns(desk(), &new.session_id));
        // The old session's stop or grant does nothing now.
        assert!(screen.desktop_stopped(desk(), &old.session_id).is_empty());
        // Even a refused ask ends the session before.
        let actions = screen.asked(desk(), "W", &start(v1::MediaKind::Screen), false, true);
        assert_eq!(commands(&actions), [&ScreenCommand::Stop]);
        assert!(!screen.owns(desk(), &new.session_id));
    }

    #[test]
    fn no_grant_in_time_or_too_little_time_fails() {
        let mut screen = HelperScreen::default();
        let (start, _) = offered(&mut screen);
        assert!(screen.tick(Instant::now()).is_empty());
        let actions = screen.tick(Instant::now() + READY_TIMEOUT);
        assert_eq!(stop_reason(&actions), Some(v1::MediaStopReason::Failed));
        assert_eq!(commands(&actions), [&ScreenCommand::Stop]);
        assert!(!screen.owns(desk(), &start.session_id));

        let (start, _) = offered(&mut screen);
        let actions = screen.ready(&ready(&start.session_id, 5_000), place(false));
        assert_eq!(stop_reason(&actions), Some(v1::MediaStopReason::Failed));
        let (start, _) = offered(&mut screen);
        let mut away = place(false);
        away.addr = None;
        let actions = screen.ready(&ready(&start.session_id, 60_000), away);
        assert_eq!(stop_reason(&actions), Some(v1::MediaStopReason::Failed));
        // A granted session has no deadline here: the desktop keeps it.
        granted(&mut screen, false);
        assert!(screen.tick(Instant::now() + READY_TIMEOUT * 100).is_empty());
    }

    #[test]
    fn a_camera_start_is_not_taken_for_the_screen() {
        let mut screen = HelperScreen::default();
        let actions = screen.asked(desk(), "W", &start(v1::MediaKind::Camera), true, true);
        assert_eq!(stop_reason(&actions), Some(v1::MediaStopReason::Failed));
    }

    #[test]
    fn another_desktop_cannot_touch_the_session() {
        let other = DeviceId::from_bytes(&[2; 32]).expect("32 bytes");
        let mut screen = HelperScreen::default();
        let (start_a, _, _) = granted(&mut screen, false);
        // Its ask is refused and ends nothing.
        let actions = screen.asked(other, "Laptop", &start(v1::MediaKind::Screen), true, true);
        assert_eq!(stop_reason(&actions), Some(v1::MediaStopReason::Failed));
        assert!(commands(&actions).is_empty());
        assert!(screen
            .desktop_stopped(other, &start_a.session_id)
            .is_empty());
        assert!(screen.owns(desk(), &start_a.session_id));
    }
}
