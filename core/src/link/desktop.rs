//! The desktop's side of every link: accepts phones, answers their heartbeats,
//! watches for silence, and reports what happens as [`DesktopEvent`]s.
//!
//! The desktop never dials; a phone that drops simply reconnects. If a phone
//! reconnects while its old connection still looks alive (the old one died
//! silently), the new connection replaces the old one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use quinn::{Connection, RecvStream, SendStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::{
    Arrival, Deliveries, LinkConfig, OpenBulkError, ack, open_bulk, spawn_bulk_acceptor,
    spawn_reader,
};
use crate::identity::DeviceId;
use crate::outbox::{DeliveryId, Outbox, OutboxError};
use crate::protocol::v1::{Pong, Unpair};
use crate::protocol::{Body, Envelope};
use crate::transport::desktop::{Accepted, Desktop};
use crate::transport::session::Session;
use crate::trust::TrustedPeer;

#[derive(Debug)]
pub enum DesktopEvent {
    /// A new phone paired. Ask the user to confirm it (name and short ID);
    /// until then it gets no data.
    Paired(TrustedPeer),
    Connected {
        peer: DeviceId,
        confirmed: bool,
    },
    Disconnected {
        peer: DeviceId,
    },
    /// Unpaired by the phone, or by [`DesktopHub::unpair`]. Already forgotten.
    Unpaired {
        peer: DeviceId,
    },
    /// A message for the app's features, from a confirmed phone.
    Message {
        peer: DeviceId,
        envelope: Envelope,
    },
    /// A bulk stream (file data) from a confirmed phone. Dropping it tells
    /// the phone to stop sending.
    Bulk {
        peer: DeviceId,
        stream: RecvStream,
    },
    /// A connection attempt that didn't make it (refused, timed out, bad pairing).
    ConnectionFailed {
        reason: String,
    },
}

enum PeerCommand {
    Send(Body),
    /// Something was queued in the outbox.
    Flush,
    Unpair,
    Replace,
    Shutdown,
}

struct PeerHandle {
    generation: u64,
    commands: mpsc::UnboundedSender<PeerCommand>,
    connection: Connection,
}

/// Serves every phone. Created with [`DesktopHub::spawn`].
pub struct DesktopHub {
    desktop: Arc<Desktop>,
    config: LinkConfig,
    outbox: Outbox,
    peers: Mutex<HashMap<DeviceId, PeerHandle>>,
    next_generation: Mutex<u64>,
    events: mpsc::UnboundedSender<DesktopEvent>,
    accept_task: Mutex<Option<JoinHandle<()>>>,
}

impl DesktopHub {
    /// Starts accepting phones. Events arrive on the returned receiver.
    /// Messages queued in `outbox` go out whenever their phone is connected.
    pub fn spawn(
        desktop: Arc<Desktop>,
        config: LinkConfig,
        outbox: Outbox,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<DesktopEvent>) {
        let (events, event_rx) = mpsc::unbounded_channel();
        let hub = Arc::new(Self {
            desktop,
            config,
            outbox,
            peers: Mutex::new(HashMap::new()),
            next_generation: Mutex::new(0),
            events,
            accept_task: Mutex::new(None),
        });
        let accepting = hub.clone();
        let task = tokio::spawn(async move {
            while let Some(incoming) = accepting.desktop.accept().await {
                let hub = accepting.clone();
                tokio::spawn(async move {
                    match incoming.establish().await {
                        Ok(Accepted::Paired { session, peer }) => {
                            hub.emit(DesktopEvent::Paired(peer));
                            hub.serve(session, None).await;
                        }
                        Ok(Accepted::Known { session, confirmed }) => {
                            hub.serve(session, Some(confirmed)).await;
                        }
                        Err(e) if e.is_abandoned() => {}
                        Err(e) => hub.emit(DesktopEvent::ConnectionFailed {
                            reason: e.to_string(),
                        }),
                    }
                });
            }
        });
        *hub.accept_task.lock().expect("lock") = Some(task);
        (hub, event_rx)
    }

    pub fn desktop(&self) -> &Arc<Desktop> {
        &self.desktop
    }

    /// Phones connected right now.
    pub fn connected(&self) -> Vec<DeviceId> {
        self.peers().keys().copied().collect()
    }

    /// Sends to a connected, confirmed phone. Returns false if it isn't both.
    pub fn send(&self, peer: &DeviceId, body: Body) -> bool {
        if !self.desktop.is_confirmed(peer) {
            return false;
        }
        self.peers()
            .get(peer)
            .is_some_and(|h| h.commands.send(PeerCommand::Send(body)).is_ok())
    }

    /// Queues a must-deliver message for a confirmed phone (saved before this
    /// returns) and sends it now if connected, or else when it reconnects.
    /// The phone handles it once even if it arrives twice.
    pub fn send_reliable(&self, peer: &DeviceId, body: Body) -> Result<DeliveryId, OutboxError> {
        if !self.desktop.is_confirmed(peer) {
            return Err(OutboxError::NotPaired);
        }
        let id = self.outbox.push(peer, body)?;
        if let Some(handle) = self.peers().get(peer) {
            let _ = handle.commands.send(PeerCommand::Flush);
        }
        Ok(id)
    }

    /// Opens a bulk stream (file data) to a connected, confirmed phone. It
    /// ends with the connection; a new one needs a new stream.
    pub async fn open_bulk(&self, peer: &DeviceId) -> Result<SendStream, OpenBulkError> {
        if !self.desktop.is_confirmed(peer) {
            return Err(OpenBulkError::NotConfirmed);
        }
        let connection = self
            .peers()
            .get(peer)
            .map(|h| h.connection.clone())
            .ok_or(OpenBulkError::NotConnected)?;
        open_bulk(connection).await
    }

    /// Unpairs a phone: tells it if connected, and forgets it either way.
    pub fn unpair(&self, peer: &DeviceId) {
        let told = self
            .peers()
            .get(peer)
            .is_some_and(|h| h.commands.send(PeerCommand::Unpair).is_ok());
        if !told {
            self.forget(peer);
            self.emit(DesktopEvent::Unpaired { peer: *peer });
        }
    }

    /// Stops accepting, closes every connection, closes the endpoint.
    pub fn shutdown(&self) {
        if let Some(task) = self.accept_task.lock().expect("lock").take() {
            task.abort();
        }
        for handle in self.peers().values() {
            let _ = handle.commands.send(PeerCommand::Shutdown);
        }
        self.desktop.close();
    }

    fn peers(&self) -> std::sync::MutexGuard<'_, HashMap<DeviceId, PeerHandle>> {
        self.peers.lock().expect("hub lock poisoned")
    }

    /// The pairing is over: forget the phone and anything queued for it.
    fn forget(&self, peer: &DeviceId) {
        let _ = self.desktop.forget(peer);
        self.outbox.forget(peer);
    }

    fn emit(&self, event: DesktopEvent) {
        let _ = self.events.send(event);
    }

    /// Registers this connection as the phone's current one, replacing any older one.
    fn register(
        &self,
        peer: DeviceId,
        connection: Connection,
    ) -> (u64, mpsc::UnboundedReceiver<PeerCommand>) {
        let generation = {
            let mut next = self.next_generation.lock().expect("lock");
            *next += 1;
            *next
        };
        let (commands, rx) = mpsc::unbounded_channel();
        let old = self.peers().insert(
            peer,
            PeerHandle {
                generation,
                commands,
                connection,
            },
        );
        if let Some(old) = old {
            let _ = old.commands.send(PeerCommand::Replace);
        }
        (generation, rx)
    }

    fn unregister(&self, peer: &DeviceId, generation: u64) {
        let mut peers = self.peers();
        if peers.get(peer).is_some_and(|h| h.generation == generation) {
            peers.remove(peer);
        }
    }

    /// Serves one phone until the link dies, is replaced, or is unpaired.
    /// `connected` is `Some(confirmed)` to report the connection: once it's
    /// registered, so the app can send to it as soon as it hears.
    async fn serve(self: &Arc<Self>, session: Session, connected: Option<bool>) {
        let peer = session.peer();
        let connection = session.connection().clone();
        let (generation, mut commands) = self.register(peer, connection.clone());
        if let Some(confirmed) = connected {
            self.emit(DesktopEvent::Connected { peer, confirmed });
        }
        let (mut sender, reader) = session.split();
        let (mut frames, reader_task) = spawn_reader(reader);
        // Unconfirmed phones get no data, bulk streams included.
        let hub = Arc::downgrade(self);
        let bulk_task = spawn_bulk_acceptor(connection, move |stream| match hub.upgrade() {
            Some(hub) if hub.desktop.is_confirmed(&peer) => {
                hub.emit(DesktopEvent::Bulk { peer, stream });
                Ok(())
            }
            _ => Err(stream),
        });

        // Start with the fast profile until the phone says its screen is off.
        let mut heartbeat = self.config.active;
        let mut last_heard = Instant::now();
        let resend_every = self.config.active.dead_after;
        let mut deliveries = Deliveries::new(self.outbox.clone(), peer, resend_every);
        // Now for what was queued while it was away; then now and then, for
        // acks that never came, or a phone confirmed while connected.
        let mut next_flush = Instant::now();

        enum End {
            Lost,
            Replaced,
            /// The phone sent `Unpair`; we've read it, so close at once.
            UnpairedByPhone,
            /// We sent `Unpair`; linger so the phone gets to read it.
            UnpairedByUs,
            Shutdown,
        }
        let end = loop {
            // Allow one missed ping on top of the phone's own dead-after, so the
            // phone (which pings) notices first and starts reconnecting.
            let deadline = last_heard + heartbeat.dead_after + heartbeat.ping_every;
            tokio::select! {
                frame = frames.recv() => match frame {
                    Some(Ok(envelope)) => {
                        last_heard = Instant::now();
                        match envelope.body {
                            Some(Body::Ping(ping)) => {
                                if sender.send(Body::Pong(Pong { nonce: ping.nonce })).await.is_err() {
                                    break End::Lost;
                                }
                            }
                            Some(Body::Pong(_)) => {}
                            Some(Body::Ack(ack)) => deliveries.acked(&ack),
                            Some(Body::PowerState(power)) => {
                                heartbeat = self.config.heartbeat(power.screen_on);
                            }
                            Some(Body::Unpair(_)) => {
                                self.forget(&peer);
                                break End::UnpairedByPhone;
                            }
                            _ if self.desktop.is_confirmed(&peer) => {
                                match deliveries.arrival(envelope) {
                                    Arrival::Plain(envelope) => {
                                        self.emit(DesktopEvent::Message { peer, envelope });
                                    }
                                    Arrival::New(id, envelope) => {
                                        self.emit(DesktopEvent::Message { peer, envelope });
                                        if deliveries.handed_on(id, &mut sender).await.is_err() {
                                            break End::Lost;
                                        }
                                    }
                                    Arrival::Repeat(id) => {
                                        if ack(id, &mut sender).await.is_err() {
                                            break End::Lost;
                                        }
                                    }
                                    Arrival::Bad => {}
                                }
                            }
                            // Unconfirmed phone: no data either way. Outbox
                            // messages stay unacked, so they come again later.
                            _ => {}
                        }
                    }
                    Some(Err(_)) | None => break End::Lost,
                },
                _ = tokio::time::sleep_until(deadline) => break End::Lost,
                _ = tokio::time::sleep_until(next_flush) => {
                    if self.desktop.is_confirmed(&peer)
                        && deliveries.flush(&mut sender).await.is_err()
                    {
                        break End::Lost;
                    }
                    next_flush = Instant::now() + resend_every;
                }
                command = commands.recv() => match command {
                    Some(PeerCommand::Send(body)) => {
                        if sender.send(body).await.is_err() {
                            break End::Lost;
                        }
                    }
                    Some(PeerCommand::Flush) => {
                        if deliveries.flush(&mut sender).await.is_err() {
                            break End::Lost;
                        }
                    }
                    Some(PeerCommand::Unpair) => {
                        let _ = sender.send(Body::Unpair(Unpair {})).await;
                        self.forget(&peer);
                        break End::UnpairedByUs;
                    }
                    Some(PeerCommand::Replace) => break End::Replaced,
                    Some(PeerCommand::Shutdown) | None => break End::Shutdown,
                },
            }
        };

        self.unregister(&peer, generation);
        match end {
            End::Lost | End::Replaced | End::UnpairedByPhone => sender.abort(),
            End::UnpairedByUs | End::Shutdown => sender.close().await,
        }
        // After closing, not before: see the same step in the phone link.
        reader_task.abort();
        bulk_task.abort();
        match end {
            End::UnpairedByPhone | End::UnpairedByUs => {
                self.emit(DesktopEvent::Unpaired { peer });
            }
            // A replaced connection isn't a disconnect: the phone is still here.
            End::Replaced => {}
            End::Lost | End::Shutdown => self.emit(DesktopEvent::Disconnected { peer }),
        }
    }
}
