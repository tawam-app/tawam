//! Must-deliver messages (docs/protocol.md, "Delivery").
//!
//! Event-like messages (a notification reply, a file offer, a link to open) go
//! through the outbox: stored under a random [`DeliveryId`] before sending,
//! sent again on every new connection until the peer acks, and dropped after
//! [`EXPIRE_AFTER`]. The receiving side remembers the IDs it has handed on, so
//! a message resent after a lost ack is handed on only once.
//!
//! Both lists are kept per peer, in one JSON file each, so queued messages
//! survive the process being killed. State-like messages (clipboard, power
//! state) don't belong here: their latest value is sent again on reconnect.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use data_encoding::{BASE64, HEXLOWER};
use prost::Message;
use serde::{Deserialize, Serialize};

use crate::fsutil::write_private;
use crate::identity::DeviceId;
use crate::protocol::{Body, Envelope};

/// A message still undelivered after this long is dropped: a reply that old
/// is worse than none.
pub const EXPIRE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Most messages queued for one peer.
pub const MAX_PENDING: usize = 500;

/// Most bytes queued for one peer. Outbox messages are small; anything big
/// goes over a bulk stream and only its offer is queued.
pub const MAX_PENDING_BYTES: usize = 1024 * 1024;

/// Most handled IDs remembered per peer.
const MAX_SEEN: usize = 5000;

/// Handled IDs are kept a little longer than the sender keeps a message, so
/// any resend is still recognised.
const REMEMBER_SEEN: Duration = Duration::from_secs(25 * 60 * 60);

/// Identifies one must-deliver message across connections and resends.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeliveryId([u8; 16]);

impl DeliveryId {
    fn random() -> Self {
        let mut bytes = [0; 16];
        crate::pairing::random_bytes(&mut bytes);
        Self(bytes)
    }

    /// From an envelope's `delivery_id`; `None` unless it's exactly 16 bytes.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        bytes.try_into().ok().map(Self)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for DeliveryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&HEXLOWER.encode(&self.0))
    }
}

impl fmt::Debug for DeliveryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeliveryId({self})")
    }
}

impl Serialize for DeliveryId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for DeliveryId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(d)?;
        HEXLOWER
            .decode(hex.as_bytes())
            .ok()
            .and_then(|bytes| Self::from_bytes(&bytes))
            .ok_or_else(|| serde::de::Error::custom("bad delivery id"))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OutboxError {
    #[error("that device isn't paired and confirmed")]
    NotPaired,
    #[error("too many undelivered messages for this device")]
    Full,
    #[error("the other device doesn't support that")]
    Unsupported,
    #[error("couldn't save the outbox: {0}")]
    Io(#[from] std::io::Error),
}

/// A queued message, oldest first in [`Outbox::pending`].
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub id: DeliveryId,
    pub body: Body,
}

/// Every peer's queued and handled messages. Cheap to clone; clones share state.
#[derive(Clone)]
pub struct Outbox {
    dir: Option<PathBuf>,
    peers: Arc<Mutex<HashMap<DeviceId, PeerBox>>>,
}

#[derive(Default, Serialize, Deserialize)]
struct PeerBox {
    pending: Vec<Stored>,
    seen: Vec<Seen>,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    id: DeliveryId,
    /// Unix time in milliseconds.
    queued: u64,
    /// The body, as a protobuf `Envelope` in base64.
    envelope: String,
}

#[derive(Serialize, Deserialize)]
struct Seen {
    id: DeliveryId,
    at: u64,
}

impl Stored {
    fn new(id: DeliveryId, body: Body, queued: u64) -> Self {
        let envelope = Envelope {
            body: Some(body),
            ..Default::default()
        };
        Self {
            id,
            queued,
            envelope: BASE64.encode(&envelope.encode_to_vec()),
        }
    }

    fn body(&self) -> Option<Body> {
        let bytes = BASE64.decode(self.envelope.as_bytes()).ok()?;
        Envelope::decode(bytes.as_slice()).ok()?.body
    }
}

impl PeerBox {
    fn prune(&mut self, now: u64) {
        let expired = now.saturating_sub(EXPIRE_AFTER.as_millis() as u64);
        self.pending.retain(|m| m.queued > expired);
        let forgotten = now.saturating_sub(REMEMBER_SEEN.as_millis() as u64);
        self.seen.retain(|s| s.at > forgotten);
    }

    fn pending_bytes(&self) -> usize {
        self.pending.iter().map(|m| m.envelope.len()).sum()
    }
}

impl Outbox {
    /// An outbox kept in memory only (tests, and peers with nowhere to save).
    pub fn in_memory() -> Self {
        Self {
            dir: None,
            peers: Arc::default(),
        }
    }

    /// An outbox saved under `dir`, one file per peer. Created when first needed.
    pub fn open(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: Some(dir.into()),
            ..Self::in_memory()
        }
    }

    /// Queues `body` for `peer`, saved before this returns.
    pub fn push(&self, peer: &DeviceId, body: Body) -> Result<DeliveryId, OutboxError> {
        self.push_at(peer, body, now())
    }

    /// Messages still waiting for `peer`'s ack, oldest first.
    pub fn pending(&self, peer: &DeviceId) -> Vec<Pending> {
        self.with_peer(peer, now(), |b| {
            b.pending
                .iter()
                .filter_map(|m| {
                    Some(Pending {
                        id: m.id,
                        body: m.body()?,
                    })
                })
                .collect()
        })
    }

    /// `peer` acked `id`: it's delivered, stop sending it.
    pub fn acked(&self, peer: &DeviceId, id: DeliveryId) {
        self.change(peer, |b| {
            let before = b.pending.len();
            b.pending.retain(|m| m.id != id);
            b.pending.len() != before
        });
    }

    /// Whether a message `id` from `peer` was already handed on.
    pub fn seen(&self, peer: &DeviceId, id: DeliveryId) -> bool {
        self.with_peer(peer, now(), |b| b.seen.iter().any(|s| s.id == id))
    }

    /// Records that message `id` from `peer` was handed on.
    pub fn mark_seen(&self, peer: &DeviceId, id: DeliveryId) {
        let at = now();
        self.change(peer, |b| {
            if b.seen.iter().any(|s| s.id == id) {
                return false;
            }
            if b.seen.len() >= MAX_SEEN {
                b.seen.remove(0);
            }
            b.seen.push(Seen { id, at });
            true
        });
    }

    /// Drops everything for `peer` (after unpairing).
    pub fn forget(&self, peer: &DeviceId) {
        self.lock().remove(peer);
        if let Some(path) = self.path(peer) {
            let _ = std::fs::remove_file(path);
        }
    }

    fn push_at(&self, peer: &DeviceId, body: Body, now: u64) -> Result<DeliveryId, OutboxError> {
        let id = DeliveryId::random();
        let stored = Stored::new(id, body, now);
        let mut peers = self.lock();
        let b = self.load(&mut peers, peer, now);
        if b.pending.len() >= MAX_PENDING
            || b.pending_bytes() + stored.envelope.len() > MAX_PENDING_BYTES
        {
            return Err(OutboxError::Full);
        }
        b.pending.push(stored);
        if let Err(e) = self.save(peer, b) {
            b.pending.pop();
            return Err(e.into());
        }
        Ok(id)
    }

    fn with_peer<R>(&self, peer: &DeviceId, now: u64, f: impl FnOnce(&mut PeerBox) -> R) -> R {
        let mut peers = self.lock();
        f(self.load(&mut peers, peer, now))
    }

    /// Applies `f`, and saves (best effort) if it says something changed.
    fn change(&self, peer: &DeviceId, f: impl FnOnce(&mut PeerBox) -> bool) {
        let mut peers = self.lock();
        let b = self.load(&mut peers, peer, now());
        if f(b) {
            // Failing to save only means a resend or a duplicate check that
            // forgets after a restart; the receiver's IDs cover the first.
            let _ = self.save(peer, b);
        }
    }

    /// The peer's box, read from disk the first time, with expired entries dropped.
    fn load<'a>(
        &self,
        peers: &'a mut HashMap<DeviceId, PeerBox>,
        peer: &DeviceId,
        now: u64,
    ) -> &'a mut PeerBox {
        let b = peers.entry(*peer).or_insert_with(|| {
            self.path(peer)
                .and_then(|path| std::fs::read(path).ok())
                // A damaged file is lost, not fatal: start empty.
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        });
        b.prune(now);
        b
    }

    fn save(&self, peer: &DeviceId, b: &PeerBox) -> std::io::Result<()> {
        let Some(path) = self.path(peer) else {
            return Ok(());
        };
        if b.pending.is_empty() && b.seen.is_empty() {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        write_private(
            &path,
            &serde_json::to_vec(b).map_err(std::io::Error::other)?,
        )
    }

    fn path(&self, peer: &DeviceId) -> Option<PathBuf> {
        Some(self.dir.as_ref()?.join(format!("{}.json", peer.to_hex())))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<DeviceId, PeerBox>> {
        self.peers.lock().expect("outbox lock poisoned")
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::DeviceIdentity;
    use crate::protocol::v1::PowerState;

    fn peer() -> DeviceId {
        DeviceIdentity::generate().unwrap().id()
    }

    fn body(n: u32) -> Body {
        // Any body does; features bring their own messages later.
        Body::PowerState(PowerState {
            screen_on: n.is_multiple_of(2),
        })
    }

    #[test]
    fn queued_until_acked_in_order() {
        let outbox = Outbox::in_memory();
        let phone = peer();
        let a = outbox.push(&phone, body(0)).unwrap();
        let b = outbox.push(&phone, body(1)).unwrap();
        assert_ne!(a, b);
        let ids: Vec<_> = outbox.pending(&phone).iter().map(|p| p.id).collect();
        assert_eq!(ids, [a, b]);
        assert_eq!(outbox.pending(&phone)[1].body, body(1));
        assert!(outbox.pending(&peer()).is_empty(), "kept per peer");

        outbox.acked(&phone, a);
        let ids: Vec<_> = outbox.pending(&phone).iter().map(|p| p.id).collect();
        assert_eq!(ids, [b]);
    }

    #[test]
    fn survives_a_restart_and_forget_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let phone = peer();
        let id = {
            let outbox = Outbox::open(dir.path());
            let id = outbox.push(&phone, body(0)).unwrap();
            outbox.mark_seen(&phone, id);
            id
        };
        let outbox = Outbox::open(dir.path());
        assert_eq!(outbox.pending(&phone), [Pending { id, body: body(0) }]);
        assert!(outbox.seen(&phone, id));

        outbox.forget(&phone);
        assert!(outbox.pending(&phone).is_empty());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn delivered_and_unseen_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = Outbox::open(dir.path());
        let phone = peer();
        let id = outbox.push(&phone, body(0)).unwrap();
        outbox.acked(&phone, id);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn old_messages_expire() {
        let outbox = Outbox::in_memory();
        let phone = peer();
        let long_ago = now() - EXPIRE_AFTER.as_millis() as u64 - 1;
        outbox.push_at(&phone, body(0), long_ago).unwrap();
        let fresh = outbox.push(&phone, body(1)).unwrap();
        let ids: Vec<_> = outbox.pending(&phone).iter().map(|p| p.id).collect();
        assert_eq!(ids, [fresh]);
    }

    #[test]
    fn full_outbox_refuses_more() {
        let outbox = Outbox::in_memory();
        let phone = peer();
        for i in 0..MAX_PENDING {
            outbox.push(&phone, body(i as u32)).unwrap();
        }
        assert!(matches!(
            outbox.push(&phone, body(0)),
            Err(OutboxError::Full)
        ));
        let id = outbox.pending(&phone)[0].id;
        outbox.acked(&phone, id);
        outbox.push(&phone, body(0)).unwrap();
    }

    #[test]
    fn seen_ids_are_remembered_once() {
        let outbox = Outbox::in_memory();
        let phone = peer();
        let id = DeliveryId::random();
        assert!(!outbox.seen(&phone, id));
        outbox.mark_seen(&phone, id);
        outbox.mark_seen(&phone, id);
        assert!(outbox.seen(&phone, id));
        assert_eq!(outbox.lock()[&phone].seen.len(), 1);
    }

    #[test]
    fn delivery_id_needs_sixteen_bytes() {
        assert!(DeliveryId::from_bytes(&[0; 15]).is_none());
        let id = DeliveryId::from_bytes(&[7; 16]).unwrap();
        assert_eq!(id.as_bytes(), &[7; 16]);
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<DeliveryId>(&json).unwrap(), id);
    }
}
