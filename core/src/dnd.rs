//! Mirroring Do Not Disturb between phone and desktop (docs/protocol.md,
//! "Do Not Disturb"). Each side tells the other when its own DND goes on or
//! off, and turns its own on or off when told. Reading and setting DND is
//! platform code; this keeps the rules:
//!
//! - A change we made because the other side asked isn't sent back.
//! - A change made while apart is sent on connecting (`catch_up`). If both
//!   sides changed while apart, the later change wins; clocks only matter then.

use crate::protocol::{Body, v1};

#[derive(Debug, Default)]
pub struct Mirror {
    /// This side's DND, as last read.
    local: Option<bool>,
    /// When `local` last changed (Unix ms), here or by the other side's word.
    changed_at_ms: i64,
    /// What we set because the other side asked, until the platform reports it.
    applied: Option<bool>,
    /// `local` changed here while apart, so it goes to the other side on
    /// connecting.
    changed_apart: bool,
}

impl Mirror {
    pub fn new() -> Self {
        Self::default()
    }

    /// This side's DND, as last read; `None` before the first reading.
    pub fn local(&self) -> Option<bool> {
        self.local
    }

    /// The platform read DND as `on`. The first reading only records it;
    /// after that a change returns the message to send now if `connected`
    /// (otherwise it goes on connecting).
    pub fn read(&mut self, on: bool, now_ms: i64, connected: bool) -> Option<Body> {
        let first = self.local.is_none();
        if self.local == Some(on) {
            return None;
        }
        self.local = Some(on);
        if first {
            return None;
        }
        if self.applied.take() == Some(on) {
            // Our own doing: the other side asked for it.
            return None;
        }
        self.changed_at_ms = now_ms;
        self.changed_apart = !connected;
        connected.then(|| self.message(false))
    }

    /// A connection to the other side came up: what to tell it, if DND
    /// changed here while apart.
    pub fn connected(&self) -> Option<Body> {
        self.changed_apart.then(|| self.message(true))
    }

    /// The other side's DND changed: `Some(on)` if this side should turn its
    /// own on or off to match.
    pub fn received(&mut self, msg: &v1::DoNotDisturb) -> Option<bool> {
        if msg.catch_up && self.changed_apart && self.changed_at_ms >= msg.changed_at_ms {
            // Ours is the later change; ours is on its way to them.
            return None;
        }
        self.changed_apart = false;
        self.changed_at_ms = msg.changed_at_ms;
        if self.local == Some(msg.on) {
            self.applied = None;
            return None;
        }
        self.applied = Some(msg.on);
        Some(msg.on)
    }

    /// This side didn't end up as asked (`set` failed, or DND the user turned
    /// on themselves can't be turned off): stop treating `on` as our doing.
    pub fn not_applied(&mut self, on: bool) {
        if self.applied == Some(on) {
            self.applied = None;
        }
    }

    fn message(&self, catch_up: bool) -> Body {
        Body::DoNotDisturb(v1::DoNotDisturb {
            on: self.local.unwrap_or(false),
            changed_at_ms: self.changed_at_ms,
            catch_up,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(body: Option<Body>) -> v1::DoNotDisturb {
        match body {
            Some(Body::DoNotDisturb(m)) => m,
            other => panic!("expected DoNotDisturb, got {other:?}"),
        }
    }

    #[test]
    fn the_first_reading_is_only_recorded() {
        let mut m = Mirror::new();
        assert_eq!(m.read(true, 1, true), None);
        assert_eq!(m.local(), Some(true));
        assert_eq!(m.connected(), None);
        assert_eq!(m.read(true, 2, true), None);
    }

    #[test]
    fn a_change_here_goes_to_the_other_side() {
        let mut m = Mirror::new();
        m.read(false, 1, true);
        let sent = msg(m.read(true, 5, true));
        assert!(sent.on && !sent.catch_up);
        assert_eq!(sent.changed_at_ms, 5);
    }

    #[test]
    fn what_the_other_side_asked_for_is_not_echoed() {
        let mut m = Mirror::new();
        m.read(false, 1, true);
        let ask = v1::DoNotDisturb {
            on: true,
            changed_at_ms: 7,
            catch_up: false,
        };
        assert_eq!(m.received(&ask), Some(true));
        // The platform reports the change we made.
        assert_eq!(m.read(true, 8, true), None);
        // The user turning it off again is theirs to send.
        assert!(!msg(m.read(false, 9, true)).on);
    }

    #[test]
    fn nothing_to_do_when_already_matching() {
        let mut m = Mirror::new();
        m.read(true, 1, true);
        let ask = v1::DoNotDisturb {
            on: true,
            changed_at_ms: 7,
            catch_up: false,
        };
        assert_eq!(m.received(&ask), None);
    }

    #[test]
    fn a_change_while_apart_goes_on_connecting() {
        let mut m = Mirror::new();
        m.read(false, 1, false);
        assert_eq!(m.read(true, 5, false), None);
        let sent = msg(m.connected());
        assert!(sent.on && sent.catch_up);
        assert_eq!(sent.changed_at_ms, 5);
    }

    #[test]
    fn when_both_changed_apart_the_later_change_wins() {
        let mut phone = Mirror::new();
        let mut desktop = Mirror::new();
        phone.read(false, 1, false);
        desktop.read(false, 1, false);
        phone.read(true, 10, false); // earlier
        desktop.read(true, 15, false);
        desktop.read(false, 20, false); // later

        let from_phone = msg(phone.connected());
        let from_desktop = msg(desktop.connected());
        assert_eq!(desktop.received(&from_phone), None);
        assert_eq!(phone.received(&from_desktop), Some(false));
    }

    #[test]
    fn a_catch_up_is_taken_when_nothing_changed_here() {
        let mut m = Mirror::new();
        m.read(false, 1, true);
        let late = v1::DoNotDisturb {
            on: true,
            changed_at_ms: 3,
            catch_up: true,
        };
        assert_eq!(m.received(&late), Some(true));
    }
}
