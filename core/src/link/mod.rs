//! Keeping devices connected (docs/protocol.md, "Keep-alive" and "Reconnect").
//!
//! - [`phone::PhoneLink`]: the phone's supervisor for one paired desktop. It
//!   reconnects with backoff, sends heartbeats and reports [`LinkStatus`].
//! - [`desktop::DesktopHub`]: the desktop's side, serving every connected phone.
//!
//! Both run each connection's reader on its own task (see
//! [`Session::split`](crate::transport::session::Session::split)) and treat the
//! link as dead when nothing at all arrives for [`Heartbeat::dead_after`].
//!
//! Both also carry must-deliver messages from the [`Outbox`]: sent on every new
//! connection until acked, sent again on the same one if the ack is late, and
//! handed on only once when they arrive (see [`Deliveries`]).
//!
//! And both open bulk streams (one-way QUIC streams for file data) to the peer
//! on request, and hand the ones the peer opens to the app.

pub mod backoff;
pub mod desktop;
pub mod phone;

use std::collections::HashMap;
use std::time::Duration;

use quinn::{Connection, RecvStream, SendStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::identity::DeviceId;
use crate::outbox::{DeliveryId, Outbox};
use crate::protocol::v1::{Ack, ErrorCode};
use crate::protocol::{Body, Envelope};
use crate::transport::TransportError;
use crate::transport::session::{SessionReader, SessionSender};

/// How often the phone pings, and how long silence means a dead link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heartbeat {
    pub ping_every: Duration,
    pub dead_after: Duration,
}

/// Timing for links. [`LinkConfig::default`] is the production profile from
/// docs/protocol.md; tests use much shorter times.
#[derive(Clone, Copy, Debug)]
pub struct LinkConfig {
    /// Screen on, or a feature active: notice a dead link within ~9 s.
    pub active: Heartbeat,
    /// Screen off: save battery, notice within ~60 s.
    pub idle: Heartbeat,
    /// Longest wait between reconnect attempts.
    pub max_backoff: Duration,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            active: Heartbeat {
                ping_every: Duration::from_secs(3),
                dead_after: Duration::from_secs(9),
            },
            idle: Heartbeat {
                ping_every: Duration::from_secs(20),
                dead_after: Duration::from_secs(60),
            },
            max_backoff: Duration::from_secs(30),
        }
    }
}

impl LinkConfig {
    pub fn heartbeat(&self, screen_on: bool) -> Heartbeat {
        if screen_on { self.active } else { self.idle }
    }
}

/// Why a bulk stream couldn't be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenBulkError {
    #[error("not connected")]
    NotConnected,
    #[error("the phone isn't confirmed yet")]
    NotConfirmed,
    #[error(transparent)]
    Transport(#[from] TransportError),
}

/// Opens a bulk stream on `connection`.
async fn open_bulk(connection: Connection) -> Result<SendStream, OpenBulkError> {
    connection
        .open_uni()
        .await
        .map_err(|e| OpenBulkError::Transport(e.into()))
}

/// Accepts the bulk streams the peer opens on `connection` until it closes.
/// `hand_on` gets each one and returns false to turn it down, which stops the
/// stream so the peer stops sending.
fn spawn_bulk_acceptor(
    connection: Connection,
    hand_on: impl Fn(RecvStream) -> Result<(), RecvStream> + Send + 'static,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Ok(stream) = connection.accept_uni().await {
            if let Err(mut refused) = hand_on(stream) {
                let _ = refused.stop(quinn::VarInt::from_u32(ErrorCode::Rejected as u32));
            }
        }
    })
}

/// Runs a session's reader on its own task, forwarding every message (and the
/// final error) into a channel that's safe to wait on in `select!`.
fn spawn_reader(
    mut reader: SessionReader,
) -> (
    mpsc::Receiver<Result<Envelope, TransportError>>,
    tokio::task::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        loop {
            let result = reader.recv().await;
            let done = result.is_err();
            if tx.send(result).await.is_err() || done {
                return;
            }
        }
    });
    (rx, task)
}

/// What to do with an arriving message.
enum Arrival {
    /// An ordinary message: hand it on.
    Plain(Envelope),
    /// An outbox message seen for the first time: hand it on, then
    /// [`Deliveries::handed_on`].
    New(DeliveryId, Envelope),
    /// Already handed on (our ack was lost): just ack again.
    Repeat(DeliveryId),
    /// Has a malformed delivery ID: dropped.
    Bad,
}

/// One connection's view of the outbox for one peer: which queued messages
/// went out on this connection, and when.
struct Deliveries {
    outbox: Outbox,
    peer: DeviceId,
    /// No ack this long after sending: send again (the receiver ignores repeats).
    resend_after: Duration,
    sent: HashMap<DeliveryId, Instant>,
}

impl Deliveries {
    fn new(outbox: Outbox, peer: DeviceId, resend_after: Duration) -> Self {
        Self {
            outbox,
            peer,
            resend_after,
            sent: HashMap::new(),
        }
    }

    /// Sends queued messages not yet sent on this connection, or sent too
    /// long ago without an ack, oldest first. Messages the peer doesn't
    /// support stay queued until they expire.
    async fn flush(
        &mut self,
        sender: &mut SessionSender,
        allow: impl Fn(&Body) -> bool,
    ) -> Result<(), TransportError> {
        let now = Instant::now();
        for pending in self.outbox.pending(&self.peer) {
            if !allow(&pending.body) {
                continue;
            }
            if self
                .sent
                .get(&pending.id)
                .is_some_and(|at| now.duration_since(*at) < self.resend_after)
            {
                continue;
            }
            sender.send_delivery(pending.id, pending.body).await?;
            self.sent.insert(pending.id, now);
        }
        Ok(())
    }

    fn acked(&mut self, ack: &Ack) {
        if let Some(id) = DeliveryId::from_bytes(&ack.delivery_id) {
            self.sent.remove(&id);
            self.outbox.acked(&self.peer, id);
        }
    }

    fn arrival(&self, envelope: Envelope) -> Arrival {
        if envelope.delivery_id.is_empty() {
            return Arrival::Plain(envelope);
        }
        match DeliveryId::from_bytes(&envelope.delivery_id) {
            None => Arrival::Bad,
            Some(id) if self.outbox.seen(&self.peer, id) => Arrival::Repeat(id),
            Some(id) => Arrival::New(id, envelope),
        }
    }

    /// Message `id` reached the app: remember it, and ack it.
    async fn handed_on(
        &self,
        id: DeliveryId,
        sender: &mut SessionSender,
    ) -> Result<(), TransportError> {
        self.outbox.mark_seen(&self.peer, id);
        ack(id, sender).await
    }
}

async fn ack(id: DeliveryId, sender: &mut SessionSender) -> Result<(), TransportError> {
    sender
        .send(Body::Ack(Ack {
            delivery_id: id.as_bytes().to_vec(),
        }))
        .await
        .map(|_| ())
}
