//! The desktop's side of every link: accepts phones, answers their heartbeats,
//! watches for silence, and reports what happens as [`DesktopEvent`]s.
//!
//! The desktop never dials; a phone that drops simply reconnects. If a phone
//! reconnects while its old connection still looks alive (the old one died
//! silently), the new connection replaces the old one.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use quinn::{Connection, RecvStream, SendStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::{
    Arrival, Deliveries, LinkConfig, OpenBulkError, ack, open_bulk, spawn_bulk_acceptor,
    spawn_reader,
};
use crate::capabilities::{self, Role};
use crate::identity::DeviceId;
use crate::outbox::{DeliveryId, Outbox, OutboxError};
use crate::protocol::v1::{MediaHelper, MediaHelperReady, Pong, Unpair};
use crate::protocol::{Body, Envelope};
use crate::transport::TransportError;
use crate::transport::desktop::{Accepted, Desktop};
use crate::transport::grants::GrantRefused;
use crate::transport::media_helper::HelperConnection;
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
    /// At most one a minute per remote address and 20 a minute in all:
    /// anyone who can reach the port can make attempts fail.
    ConnectionFailed {
        reason: String,
    },
    /// `count` more attempts failed than were reported one by one. Sent a
    /// minute after the first of them.
    FailuresSuppressed {
        count: u64,
    },
    /// A helper connected for a screen session, on a grant it claimed
    /// ([`DesktopHub::grant_helper`]). Not a phone: no `Connected` goes with
    /// it. Dropping it closes the connection.
    MediaHelper(HelperConnection),
}

/// How failed attempts are reported: see [`FailureLimit`].
const FAILURE_WINDOW: Duration = Duration::from_secs(60);
const FAILURES_PER_WINDOW: usize = 20;

/// Decides which failed attempts get a [`DesktopEvent::ConnectionFailed`]:
/// at most one per remote address in any [`FAILURE_WINDOW`], and
/// [`FAILURES_PER_WINDOW`] in all. The rest are only counted.
#[derive(Default)]
struct FailureLimit {
    /// When each address last had a failure reported, for those reported
    /// within the last window. An address is in here at most once, so this
    /// is also how many were reported in the last window.
    reported: HashMap<IpAddr, Instant>,
    /// Failures not reported since the last summary.
    suppressed: u64,
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Report,
    /// Counted. `first` if it's the first since the last summary: the next
    /// summary is due a window from now.
    Suppress {
        first: bool,
    },
}

impl FailureLimit {
    fn check(&mut self, from: IpAddr, now: Instant) -> Verdict {
        self.reported
            .retain(|_, at| now.saturating_duration_since(*at) < FAILURE_WINDOW);
        if self.reported.len() < FAILURES_PER_WINDOW && !self.reported.contains_key(&from) {
            self.reported.insert(from, now);
            return Verdict::Report;
        }
        self.suppressed += 1;
        Verdict::Suppress {
            first: self.suppressed == 1,
        }
    }

    /// How many were suppressed since the last summary; starts counting again.
    fn take_suppressed(&mut self) -> u64 {
        std::mem::take(&mut self.suppressed)
    }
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
    /// Resolved capabilities from the phone's `Hello`.
    caps: Vec<String>,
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
    failures: Mutex<FailureLimit>,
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
            failures: Mutex::new(FailureLimit::default()),
        });
        let accepting = hub.clone();
        let task = tokio::spawn(async move {
            while let Some(incoming) = accepting.desktop.accept().await {
                let hub = accepting.clone();
                tokio::spawn(async move {
                    let from = incoming.remote_address().ip();
                    match incoming.establish().await {
                        Ok(Accepted::Paired { session, peer }) => {
                            hub.emit(DesktopEvent::Paired(peer));
                            hub.serve(session, None).await;
                        }
                        Ok(Accepted::Known { session, confirmed }) => {
                            hub.serve(session, Some(confirmed)).await;
                        }
                        Ok(Accepted::Helper(helper)) => hub.emit(DesktopEvent::MediaHelper(helper)),
                        Err(e) if e.is_abandoned() => {}
                        Err(e) => hub.connection_failed(from, &e),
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

    /// The phone's resolved capabilities while connected; empty if it isn't.
    pub fn peer_capabilities(&self, peer: &DeviceId) -> Vec<String> {
        self.peers()
            .get(peer)
            .map(|h| h.caps.clone())
            .unwrap_or_default()
    }

    /// Whether both this desktop and the connected phone support `name`.
    pub fn supports(&self, peer: &DeviceId, name: &str) -> bool {
        self.peers()
            .get(peer)
            .is_some_and(|h| capabilities::both_support(&self.our_caps(), &h.caps, name))
    }

    /// Whether the phone is connected and doesn't support `name`. Not the
    /// opposite of [`Self::supports`]: a phone that's away refuses nothing, so
    /// what can wait for it is still queued.
    pub fn refuses(&self, peer: &DeviceId, name: &str) -> bool {
        self.peers()
            .get(peer)
            .is_some_and(|h| !capabilities::both_support(&self.our_caps(), &h.caps, name))
    }

    fn our_caps(&self) -> Vec<String> {
        capabilities::resolved_local(
            self.desktop.local().platform,
            &self.desktop.local().capabilities,
        )
    }

    fn may_send(&self, peer: &DeviceId, body: &Body) -> bool {
        let peers = self.peers();
        let Some(handle) = peers.get(peer) else {
            return false;
        };
        capabilities::may_send(body, &self.our_caps(), &handle.caps, Role::Desktop)
    }

    /// Sends to a connected, confirmed phone. Returns false if it isn't both,
    /// or if the phone doesn't support the feature.
    pub fn send(&self, peer: &DeviceId, body: Body) -> bool {
        // A stop ends the session's helper, whether or not the phone hears it.
        if let Body::MediaStop(stop) = &body {
            self.desktop.end_media_session(peer, &stop.session_id);
        }
        if !self.desktop.is_confirmed(peer) {
            return false;
        }
        if !self.may_send(peer, &body) {
            return false;
        }
        // Noted before it goes, so the phone's answer never comes first.
        let asked = match &body {
            Body::MediaStart(start) => {
                self.desktop
                    .media_asked(peer, &start.session_id, start.kind());
                Some(start.session_id.clone())
            }
            _ => None,
        };
        let sent = self
            .peers()
            .get(peer)
            .is_some_and(|h| h.commands.send(PeerCommand::Send(body)).is_ok());
        if let Some(session_id) = asked.filter(|_| !sent) {
            self.desktop.end_media_session(peer, &session_id);
        }
        sent
    }

    /// Lets a phone's helper connect for the screen session its `MediaHelper`
    /// names, and tells the phone (`MediaHelperReady`). Returns how long the
    /// helper has to connect.
    pub fn grant_helper(
        &self,
        peer: &DeviceId,
        helper: &MediaHelper,
    ) -> Result<Duration, GrantRefused> {
        let ttl = self
            .desktop
            .grant_helper(peer, &helper.session_id, &helper.helper_id)?;
        let ready = MediaHelperReady {
            session_id: helper.session_id.clone(),
            connect_ttl_ms: u32::try_from(ttl.as_millis()).unwrap_or(u32::MAX),
        };
        if !self.send(peer, Body::MediaHelperReady(ready)) {
            // Nobody to tell: no use keeping it.
            self.desktop.end_media_session(peer, &helper.session_id);
            return Err(GrantRefused::Unreachable);
        }
        Ok(ttl)
    }

    /// Queues a must-deliver message for a confirmed phone (saved before this
    /// returns) and sends it now if connected, or else when it reconnects.
    /// The phone handles it once even if it arrives twice.
    /// While connected, a feature the phone doesn't support is refused
    /// rather than queued.
    pub fn send_reliable(&self, peer: &DeviceId, body: Body) -> Result<DeliveryId, OutboxError> {
        if !self.desktop.is_confirmed(peer) {
            return Err(OutboxError::NotPaired);
        }
        let refused = self.peers().get(peer).is_some_and(|h| {
            !capabilities::may_send(&body, &self.our_caps(), &h.caps, Role::Desktop)
        });
        if refused {
            return Err(OutboxError::Unsupported);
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

    /// Reports an attempt from `from` that failed, unless [`FailureLimit`]
    /// says it's one too many; those are summed up a window later.
    fn connection_failed(self: &Arc<Self>, from: IpAddr, error: &TransportError) {
        let verdict = self
            .failures
            .lock()
            .expect("lock")
            .check(from, Instant::now());
        match verdict {
            Verdict::Report => self.emit(DesktopEvent::ConnectionFailed {
                reason: error.to_string(),
            }),
            Verdict::Suppress { first: true } => {
                let hub = Arc::downgrade(self);
                tokio::spawn(async move {
                    tokio::time::sleep(FAILURE_WINDOW).await;
                    if let Some(hub) = hub.upgrade() {
                        let count = hub.failures.lock().expect("lock").take_suppressed();
                        if count > 0 {
                            hub.emit(DesktopEvent::FailuresSuppressed { count });
                        }
                    }
                });
            }
            Verdict::Suppress { first: false } => {}
        }
    }

    /// Registers this connection as the phone's current one, replacing any older one.
    fn register(
        &self,
        peer: DeviceId,
        connection: Connection,
        caps: Vec<String>,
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
                caps,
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
        let theirs = capabilities::resolved(session.peer_hello());
        let our_caps = self.our_caps();
        let (generation, mut commands) = self.register(peer, connection.clone(), theirs.clone());
        if let Some(confirmed) = connected {
            self.emit(DesktopEvent::Connected { peer, confirmed });
        }
        let (mut sender, reader) = session.split();
        let allow = {
            let our_caps = our_caps.clone();
            let theirs = theirs.clone();
            move |body: &Body| capabilities::may_send(body, &our_caps, &theirs, Role::Desktop)
        };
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
            /// Unpaired here, but too late to tell the phone.
            UnpairedLate,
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
                                let allowed = envelope.body.as_ref().is_none_or(|body| {
                                    capabilities::may_receive(
                                        body,
                                        &our_caps,
                                        &theirs,
                                        Role::Phone,
                                    )
                                });
                                // Over from the phone's side: so is its helper.
                                if allowed && let Some(Body::MediaStop(stop)) = &envelope.body {
                                    self.desktop.end_media_session(&peer, &stop.session_id);
                                }
                                match deliveries.arrival(envelope) {
                                    Arrival::Plain(envelope) if allowed => {
                                        self.emit(DesktopEvent::Message { peer, envelope });
                                    }
                                    Arrival::New(id, envelope) if allowed => {
                                        self.emit(DesktopEvent::Message { peer, envelope });
                                        if deliveries.handed_on(id, &mut sender).await.is_err() {
                                            break End::Lost;
                                        }
                                    }
                                    // Unsupported: ack so it isn't retried, don't hand on.
                                    Arrival::New(id, _) => {
                                        if deliveries.handed_on(id, &mut sender).await.is_err() {
                                            break End::Lost;
                                        }
                                    }
                                    Arrival::Repeat(id) => {
                                        if ack(id, &mut sender).await.is_err() {
                                            break End::Lost;
                                        }
                                    }
                                    Arrival::Plain(_) | Arrival::Bad => {}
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
                        && deliveries.flush(&mut sender, &allow).await.is_err()
                    {
                        break End::Lost;
                    }
                    next_flush = Instant::now() + resend_every;
                }
                command = commands.recv() => match command {
                    Some(PeerCommand::Send(body)) => {
                        if allow(&body) && sender.send(body).await.is_err() {
                            break End::Lost;
                        }
                    }
                    Some(PeerCommand::Flush) => {
                        if deliveries.flush(&mut sender, &allow).await.is_err() {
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
        // Unpaired just as the connection died: nothing else reads that
        // command, and leaving it would keep the phone trusted.
        let end = if matches!(end, End::Lost | End::Shutdown)
            && std::iter::from_fn(|| commands.try_recv().ok())
                .any(|c| matches!(c, PeerCommand::Unpair))
        {
            self.forget(&peer);
            End::UnpairedLate
        } else {
            end
        };
        match end {
            End::Lost | End::Replaced | End::UnpairedByPhone | End::UnpairedLate => sender.abort(),
            End::UnpairedByUs | End::Shutdown => sender.close().await,
        }
        // After closing, not before: see the same step in the phone link.
        reader_task.abort();
        bulk_task.abort();
        match end {
            End::UnpairedByPhone | End::UnpairedByUs | End::UnpairedLate => {
                self.emit(DesktopEvent::Unpaired { peer });
            }
            // A replaced connection isn't a disconnect: the phone is still here.
            End::Replaced => {}
            End::Lost | End::Shutdown => self.emit(DesktopEvent::Disconnected { peer }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn ip(last: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, last))
    }

    const REPORT: Verdict = Verdict::Report;
    const FIRST: Verdict = Verdict::Suppress { first: true };
    const MORE: Verdict = Verdict::Suppress { first: false };

    #[test]
    fn one_failure_a_window_per_address() {
        let mut limit = FailureLimit::default();
        let t0 = Instant::now();
        let second = Duration::from_secs(1);
        assert_eq!(limit.check(ip(7), t0), REPORT);
        assert_eq!(limit.check(ip(7), t0 + second), FIRST);
        assert_eq!(limit.check(ip(7), t0 + 59 * second), MORE);
        // Others aren't held up by it.
        assert_eq!(limit.check(ip(8), t0 + 59 * second), REPORT);
        assert_eq!(limit.take_suppressed(), 2);
        assert_eq!(limit.check(ip(7), t0 + FAILURE_WINDOW), REPORT);
        assert_eq!(limit.check(ip(7), t0 + FAILURE_WINDOW), FIRST);
        assert_eq!(limit.take_suppressed(), 1);
        assert_eq!(limit.take_suppressed(), 0);
    }

    #[test]
    fn at_most_so_many_failures_a_window_in_all() {
        let mut limit = FailureLimit::default();
        let t0 = Instant::now();
        let second = Duration::from_secs(1);
        for i in 0..FAILURES_PER_WINDOW {
            let at = t0 + second * i as u32;
            assert_eq!(limit.check(ip(i as u8), at), REPORT);
        }
        // A flood from ever-new addresses (spoofed, say) gets no further.
        let busy = t0 + 30 * second;
        assert_eq!(limit.check(ip(100), busy), FIRST);
        for last in 101..=250 {
            assert_eq!(limit.check(ip(last), busy), MORE);
        }
        assert_eq!(limit.take_suppressed(), 151);
        // As the first reports age out, room comes back one by one.
        assert_eq!(limit.check(ip(200), t0 + FAILURE_WINDOW), REPORT);
        assert_eq!(limit.check(ip(201), t0 + FAILURE_WINDOW), FIRST);
        assert_eq!(limit.check(ip(201), t0 + FAILURE_WINDOW + second), REPORT);
        // Only addresses reported within the window are remembered.
        assert_eq!(limit.reported.len(), FAILURES_PER_WINDOW);
    }
}
