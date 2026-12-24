//! Grants for helper connections (docs/security.md, "Helper connections").
//!
//! A phone whose app can't send its screen itself names a key made for that
//! one session (`MediaHelper`); the desktop then lets that key connect with
//! ALPN `tawam-media/1`, once, for that session only. Everything here is in
//! memory and timed by the desktop's monotonic clock, so a restart forgets
//! every grant.

use std::time::{Duration, Instant};

use crate::identity::DeviceId;
use crate::protocol::v1::MediaKind;

/// How long a helper has to connect once granted.
pub const CONNECT_TTL: Duration = Duration::from_secs(60);

/// How long a grant lasts at most, connected or not.
pub const MAX_TTL: Duration = Duration::from_secs(4 * 60 * 60);

/// The two limits, which tests shorten.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelperLimits {
    pub connect: Duration,
    pub max: Duration,
}

impl Default for HelperLimits {
    fn default() -> Self {
        Self {
            connect: CONNECT_TTL,
            max: MAX_TTL,
        }
    }
}

/// Why a phone's `MediaHelper` wasn't granted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GrantRefused {
    #[error("the phone isn't paired and allowed")]
    NotConfirmed,
    #[error("not a screen session this desktop asked that phone for")]
    NotAsked,
    #[error("a camera session can't have a helper")]
    Camera,
    #[error("the session already had a helper")]
    AlreadyGranted,
    #[error("not a key a helper may use")]
    BadHelper,
    #[error("the phone couldn't be told")]
    Unreachable,
}

/// A grant just claimed by its helper's connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub owner: DeviceId,
    pub session_id: Vec<u8>,
    /// When the grant runs out, connected or not.
    pub expires_at: Instant,
}

enum GrantState {
    /// Granted; the helper hasn't connected.
    Waiting,
    /// The helper's connection, closed when the grant ends.
    Claimed(quinn::Connection),
    /// Ran out unclaimed, or its connection ended. Kept so the session
    /// can't have another.
    Spent,
}

struct Grant {
    helper: DeviceId,
    granted_at: Instant,
    state: GrantState,
}

/// A media session the desktop asked a phone for.
struct Asked {
    owner: DeviceId,
    session_id: Vec<u8>,
    kind: MediaKind,
    asked_at: Instant,
    grant: Option<Grant>,
}

/// Every session asked for and its grant, if any. At most one session of
/// each kind per phone.
#[derive(Default)]
pub(crate) struct HelperGrants {
    asked: Vec<Asked>,
    limits: HelperLimits,
}

impl HelperGrants {
    pub(crate) fn set_limits(&mut self, limits: HelperLimits) {
        self.limits = limits;
    }

    /// Ends what has run out: grants not claimed in time, and anything older
    /// than the longest a grant lasts.
    fn prune(&mut self, now: Instant) {
        let limits = self.limits;
        self.asked.retain_mut(|asked| {
            if now.saturating_duration_since(asked.asked_at) >= limits.max {
                close(asked);
                return false;
            }
            if let Some(grant) = &mut asked.grant {
                let age = now.saturating_duration_since(grant.granted_at);
                let over = match grant.state {
                    GrantState::Waiting => age >= limits.connect,
                    GrantState::Claimed(_) => age >= limits.max,
                    GrantState::Spent => false,
                };
                if over {
                    if let GrantState::Claimed(connection) = &grant.state {
                        connection.close(ENDED, b"expired");
                    }
                    grant.state = GrantState::Spent;
                }
            }
            true
        });
    }

    /// The desktop asked `owner` for session `session_id`. Replaces the
    /// phone's earlier session of that kind, ending its helper.
    pub(crate) fn asked(
        &mut self,
        owner: DeviceId,
        session_id: Vec<u8>,
        kind: MediaKind,
        now: Instant,
    ) {
        self.prune(now);
        self.asked.retain_mut(|asked| {
            let replaced = asked.owner == owner && asked.kind == kind;
            if replaced {
                close(asked);
            }
            !replaced
        });
        self.asked.push(Asked {
            owner,
            session_id,
            kind,
            asked_at: now,
            grant: None,
        });
    }

    /// Lets `helper` connect for `owner`'s screen session `session_id`.
    /// `owner_confirmed` and `is_trusted` come from the trust store. Returns
    /// how long the helper has to connect.
    pub(crate) fn grant(
        &mut self,
        owner: DeviceId,
        owner_confirmed: bool,
        session_id: &[u8],
        helper: &[u8],
        is_trusted: impl Fn(&DeviceId) -> bool,
        now: Instant,
    ) -> Result<Duration, GrantRefused> {
        self.prune(now);
        if !owner_confirmed {
            return Err(GrantRefused::NotConfirmed);
        }
        let helper = DeviceId::from_bytes(helper).map_err(|_| GrantRefused::BadHelper)?;
        if helper == owner || is_trusted(&helper) || self.is_helper(&helper) {
            return Err(GrantRefused::BadHelper);
        }
        let asked = self
            .asked
            .iter_mut()
            .find(|a| a.owner == owner && a.session_id == session_id)
            .ok_or(GrantRefused::NotAsked)?;
        if asked.kind != MediaKind::Screen {
            return Err(GrantRefused::Camera);
        }
        if asked.grant.is_some() {
            return Err(GrantRefused::AlreadyGranted);
        }
        asked.grant = Some(Grant {
            helper,
            granted_at: now,
            state: GrantState::Waiting,
        });
        let left = self
            .limits
            .max
            .saturating_sub(now.saturating_duration_since(asked.asked_at));
        Ok(self.limits.connect.min(left))
    }

    /// Whether `helper` may finish a TLS handshake: it has a grant waiting.
    pub(crate) fn waiting(&mut self, helper: &DeviceId, now: Instant) -> bool {
        self.prune(now);
        self.grants()
            .any(|g| g.helper == *helper && matches!(g.state, GrantState::Waiting))
    }

    /// Whether `id` is a helper's key, of a session still going. Such a key
    /// is never a phone.
    pub(crate) fn is_helper(&self, id: &DeviceId) -> bool {
        self.grants().any(|g| g.helper == *id)
    }

    /// Uses up `helper`'s waiting grant for `connection`. `None` if it has
    /// none (never had one, ran out, or already claimed): only one claim of a
    /// grant ever wins.
    pub(crate) fn claim(
        &mut self,
        helper: &DeviceId,
        connection: quinn::Connection,
        now: Instant,
    ) -> Option<Claim> {
        self.prune(now);
        let max = self.limits.max;
        let asked = self.asked.iter_mut().find(|a| {
            a.grant
                .as_ref()
                .is_some_and(|g| g.helper == *helper && matches!(g.state, GrantState::Waiting))
        })?;
        let grant = asked.grant.as_mut()?;
        grant.state = GrantState::Claimed(connection);
        Some(Claim {
            owner: asked.owner,
            session_id: asked.session_id.clone(),
            expires_at: (grant.granted_at + max).min(asked.asked_at + max),
        })
    }

    /// Session `session_id` of `owner` is over: its grant ends, and its
    /// helper's connection is closed.
    pub(crate) fn end(&mut self, owner: &DeviceId, session_id: &[u8]) {
        self.asked.retain_mut(|asked| {
            let over = asked.owner == *owner && asked.session_id == session_id;
            if over {
                close(asked);
            }
            !over
        });
    }

    /// `owner` was unpaired: every grant of its ends.
    pub(crate) fn forget_owner(&mut self, owner: &DeviceId) {
        self.asked.retain_mut(|asked| {
            let over = asked.owner == *owner;
            if over {
                close(asked);
            }
            !over
        });
    }

    /// The desktop is closing: every grant ends.
    pub(crate) fn clear(&mut self) {
        for asked in &mut self.asked {
            close(asked);
        }
        self.asked.clear();
    }

    fn grants(&self) -> impl Iterator<Item = &Grant> {
        self.asked.iter().filter_map(|a| a.grant.as_ref())
    }
}

/// The close code for a helper connection whose grant ended.
const ENDED: quinn::VarInt = quinn::VarInt::from_u32(0);

fn close(asked: &mut Asked) {
    if let Some(Grant {
        state: GrantState::Claimed(connection),
        ..
    }) = &asked.grant
    {
        connection.close(ENDED, b"ended");
    }
    if let Some(grant) = &mut asked.grant {
        grant.state = GrantState::Spent;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> DeviceId {
        DeviceId::from_bytes(&[n; 32]).unwrap()
    }

    const SESSION: &[u8] = &[7; 16];

    fn asked(kind: MediaKind) -> (HelperGrants, Instant) {
        let mut grants = HelperGrants::default();
        let now = Instant::now();
        grants.asked(id(1), SESSION.to_vec(), kind, now);
        (grants, now)
    }

    fn grant(
        grants: &mut HelperGrants,
        helper: u8,
        now: Instant,
    ) -> Result<Duration, GrantRefused> {
        grants.grant(id(1), true, SESSION, &[helper; 32], |d| *d == id(9), now)
    }

    #[test]
    fn a_screen_session_asked_for_gets_one_grant() {
        let (mut grants, now) = asked(MediaKind::Screen);
        assert_eq!(grant(&mut grants, 2, now), Ok(CONNECT_TTL));
        assert!(grants.waiting(&id(2), now));
        assert!(grants.is_helper(&id(2)));
        assert_eq!(
            grant(&mut grants, 3, now),
            Err(GrantRefused::AlreadyGranted)
        );
        assert!(!grants.waiting(&id(3), now));
    }

    #[test]
    fn refuses_what_isnt_a_screen_asked_of_a_confirmed_phone() {
        let (mut grants, now) = asked(MediaKind::Camera);
        assert_eq!(grant(&mut grants, 2, now), Err(GrantRefused::Camera));
        let (mut grants, now) = asked(MediaKind::Screen);
        let other = grants.grant(id(1), true, &[8; 16], &[2; 32], |_| false, now);
        assert_eq!(other, Err(GrantRefused::NotAsked));
        let stranger = grants.grant(id(4), true, SESSION, &[2; 32], |_| false, now);
        assert_eq!(stranger, Err(GrantRefused::NotAsked));
        let unconfirmed = grants.grant(id(1), false, SESSION, &[2; 32], |_| false, now);
        assert_eq!(unconfirmed, Err(GrantRefused::NotConfirmed));
        // A paired device's key, the phone's own, or not an ID at all.
        assert_eq!(grant(&mut grants, 9, now), Err(GrantRefused::BadHelper));
        assert_eq!(grant(&mut grants, 1, now), Err(GrantRefused::BadHelper));
        let short = grants.grant(id(1), true, SESSION, &[2; 31], |_| false, now);
        assert_eq!(short, Err(GrantRefused::BadHelper));
        // None of that used the session's one grant up.
        assert_eq!(grant(&mut grants, 2, now), Ok(CONNECT_TTL));
    }

    #[test]
    fn a_grant_not_claimed_in_time_is_spent() {
        let (mut grants, now) = asked(MediaKind::Screen);
        grant(&mut grants, 2, now).unwrap();
        let late = now + CONNECT_TTL;
        assert!(!grants.waiting(&id(2), late));
        assert_eq!(
            grant(&mut grants, 3, late),
            Err(GrantRefused::AlreadyGranted)
        );
    }

    #[test]
    fn a_grant_never_outlasts_the_maximum() {
        let (mut grants, now) = asked(MediaKind::Screen);
        // Asked long ago: what's left of the maximum is all it gets.
        let later = now + MAX_TTL - Duration::from_secs(10);
        assert_eq!(grant(&mut grants, 2, later), Ok(Duration::from_secs(10)));
        assert!(!grants.waiting(&id(2), now + MAX_TTL));
        assert!(!grants.is_helper(&id(2)));
    }

    #[test]
    fn ending_replacing_or_unpairing_ends_the_grant() {
        let (mut grants, now) = asked(MediaKind::Screen);
        grant(&mut grants, 2, now).unwrap();
        grants.end(&id(1), SESSION);
        assert!(!grants.waiting(&id(2), now));

        let (mut grants, now) = asked(MediaKind::Screen);
        grant(&mut grants, 2, now).unwrap();
        grants.asked(id(1), vec![8; 16], MediaKind::Screen, now);
        assert!(!grants.waiting(&id(2), now));
        // A camera session alongside leaves the screen's alone.
        grant_for(&mut grants, &[8; 16], 3, now).unwrap();
        grants.asked(id(1), vec![5; 16], MediaKind::Camera, now);
        assert!(grants.waiting(&id(3), now));

        grants.forget_owner(&id(1));
        assert!(!grants.waiting(&id(3), now));
        assert!(!grants.is_helper(&id(3)));
    }

    fn grant_for(
        grants: &mut HelperGrants,
        session: &[u8],
        helper: u8,
        now: Instant,
    ) -> Result<Duration, GrantRefused> {
        grants.grant(id(1), true, session, &[helper; 32], |_| false, now)
    }

    #[test]
    fn one_key_one_grant() {
        let mut grants = HelperGrants::default();
        let now = Instant::now();
        grants.asked(id(1), SESSION.to_vec(), MediaKind::Screen, now);
        grants.asked(id(4), vec![8; 16], MediaKind::Screen, now);
        assert!(grant(&mut grants, 2, now).is_ok());
        let again = grants.grant(id(4), true, &[8; 16], &[2; 32], |_| false, now);
        assert_eq!(again, Err(GrantRefused::BadHelper));
    }
}
