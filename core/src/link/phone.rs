//! The phone's connection supervisor for one paired desktop.
//!
//! Loop: connect (best address first) → serve the session with heartbeats until
//! it dies → wait out the backoff (cut short by a nudge) → connect again. Ends
//! only on [`PhoneLink::shutdown`] or when the pairing is over (`Unpaired`).

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use quinn::{Connection, RecvStream, SendStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::backoff::Backoff;
use super::{
    Arrival, Deliveries, LinkConfig, OpenBulkError, ack, open_bulk, spawn_bulk_acceptor,
    spawn_reader,
};
use crate::capabilities::{self, Role};
use crate::discovery::{Browser, candidate_addrs, canonical_addr};
use crate::identity::DeviceId;
use crate::outbox::{DeliveryId, Outbox, OutboxError};
use crate::protocol::v1::{Ping, Pong, PowerState, Unpair};
use crate::protocol::{Body, Envelope};
use crate::transfer::Wire;
use crate::transport::TransportError;
use crate::transport::phone::Phone;
use crate::transport::session::Session;

/// What the link is doing, for the UI and the connection-health indicator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkStatus {
    /// Trying to reach the desktop. `attempt` counts tries since the last
    /// connection; the UI can show "offline" once it grows.
    Searching { attempt: u32 },
    /// Connected. `rtt` is the last measured round trip, once one is known.
    Connected {
        addr: SocketAddr,
        rtt: Option<Duration>,
    },
    /// The last attempt was refused: "the desktop didn't accept this phone".
    /// It may have unpaired this phone while it was away, but anyone on the
    /// network can send such a refusal before the desktop has proven who it
    /// is, so it's no proof: the pairing (and the outbox) is kept and the link
    /// keeps trying, `Connected` again once the desktop answers. Forgetting
    /// the desktop is up to the user ([`PhoneLink::unpair`]).
    Refused,
    /// The pairing is over: unpaired on this phone, or by the desktop over a
    /// connection. The desktop is no longer in the trust store; pair again to
    /// continue.
    Unpaired,
    /// [`PhoneLink::shutdown`] was called.
    Stopped,
}

/// Why the last connection attempt failed, for the diagnostics screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkFailure {
    /// The attempt it ended ([`LinkStatus::Searching`] counts them).
    pub attempt: u32,
    pub kind: FailureKind,
    /// The addresses tried, best first.
    pub tried: Vec<SocketAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// No address to try: none remembered, typed or announced.
    NoAddress,
    /// Nothing answered: the desktop is off or asleep, or something (a
    /// firewall, another network) drops the packets.
    NoAnswer,
    /// Another device answers at the address: the desktop's address changed.
    WrongDevice,
    /// The desktop answered but speaks another protocol version.
    VersionMismatch {
        ours: u32,
        theirs: u32,
    },
    Other(String),
}

impl FailureKind {
    fn of(error: &TransportError) -> Self {
        match error {
            TransportError::Timeout
            | TransportError::Unreachable
            | TransportError::Connection(quinn::ConnectionError::TimedOut) => Self::NoAnswer,
            TransportError::UnexpectedPeer => Self::WrongDevice,
            TransportError::VersionMismatch { ours, theirs } => Self::VersionMismatch {
                ours: *ours,
                theirs: *theirs,
            },
            other => Self::Other(other.to_string()),
        }
    }
}

enum Command {
    Nudge,
    ScreenOn(bool),
    Manual(Vec<SocketAddr>),
    Discovered(Vec<SocketAddr>),
    Send(Body),
    /// Something was queued in the outbox.
    Flush,
    Unpair,
    Shutdown,
}

/// Handle to a running supervisor. Dropping it stops the supervisor too.
pub struct PhoneLink {
    desktop: DeviceId,
    outbox: Outbox,
    commands: mpsc::UnboundedSender<Command>,
    status: watch::Receiver<LinkStatus>,
    incoming: Option<mpsc::Receiver<Envelope>>,
    bulk: Option<mpsc::Receiver<RecvStream>>,
    /// The current connection, for opening bulk streams.
    connection: Arc<Mutex<Option<Connection>>>,
    /// The desktop's capabilities while connected; none while away.
    peer_caps: Arc<Mutex<Option<Vec<String>>>>,
    /// What this phone lists, resolved (empty LocalInfo = legacy).
    our_caps: Vec<String>,
    failure: Arc<Mutex<Option<LinkFailure>>>,
    task: JoinHandle<()>,
    browser_task: Option<JoinHandle<()>>,
}

impl PhoneLink {
    /// Starts supervising the link to `desktop`. With `discover`, it also
    /// browses mDNS and reconnects as soon as the desktop announces itself.
    /// Messages queued in `outbox` for the desktop go out whenever connected.
    pub fn spawn(
        phone: Arc<Phone>,
        desktop: DeviceId,
        config: LinkConfig,
        discover: bool,
        outbox: Outbox,
    ) -> Self {
        Self::start(phone, desktop, config, discover, outbox, None)
    }

    /// Like [`Self::spawn`], right after pairing: carries on with the pairing
    /// connection instead of closing it and connecting again, which the
    /// desktop would see as a disconnect.
    pub fn spawn_paired(
        phone: Arc<Phone>,
        config: LinkConfig,
        discover: bool,
        outbox: Outbox,
        session: Session,
    ) -> Self {
        let desktop = session.peer();
        Self::start(phone, desktop, config, discover, outbox, Some(session))
    }

    fn start(
        phone: Arc<Phone>,
        desktop: DeviceId,
        config: LinkConfig,
        discover: bool,
        outbox: Outbox,
        first: Option<Session>,
    ) -> Self {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (status_tx, status) = watch::channel(LinkStatus::Searching { attempt: 0 });
        let (incoming_tx, incoming) = mpsc::channel(256);
        let (bulk_tx, bulk) = mpsc::channel(16);
        let connection = Arc::new(Mutex::new(None));
        let peer_caps = Arc::new(Mutex::new(None));
        let our_caps =
            capabilities::resolved_local(phone.local().platform, &phone.local().capabilities);
        let failure = Arc::new(Mutex::new(None));
        let browser_task = discover.then(|| spawn_browser(desktop, commands.clone()));
        let supervisor = Supervisor {
            phone,
            desktop,
            config,
            outbox: outbox.clone(),
            commands: command_rx,
            status: status_tx,
            incoming: incoming_tx,
            bulk: bulk_tx,
            connection: connection.clone(),
            peer_caps: peer_caps.clone(),
            our_caps: our_caps.clone(),
            failure: failure.clone(),
            screen_on: true,
            manual: Vec::new(),
            discovered: Vec::new(),
            first,
        };
        let task = tokio::spawn(supervisor.run());
        Self {
            desktop,
            outbox,
            commands,
            status,
            incoming: Some(incoming),
            bulk: Some(bulk),
            connection,
            peer_caps,
            our_caps,
            failure,
            task,
            browser_task,
        }
    }

    pub fn status(&self) -> LinkStatus {
        self.status.borrow().clone()
    }

    /// A receiver to await status changes on (e.g. to drive the UI).
    pub fn watch_status(&self) -> watch::Receiver<LinkStatus> {
        self.status.clone()
    }

    /// Why the last connection attempt failed; cleared once connected.
    pub fn last_failure(&self) -> Option<LinkFailure> {
        self.failure.lock().expect("lock").clone()
    }

    /// Something changed (network up, app opened): retry now, not after the backoff.
    pub fn nudge(&self) {
        let _ = self.commands.send(Command::Nudge);
    }

    /// Screen on → fast heartbeat; off → slow, battery-friendly heartbeat.
    /// Turning the screen on also counts as a nudge.
    pub fn set_screen_on(&self, on: bool) {
        let _ = self.commands.send(Command::ScreenOn(on));
    }

    /// Addresses the user typed in, tried after the last known one.
    pub fn set_manual_addresses(&self, addrs: Vec<SocketAddr>) {
        let _ = self.commands.send(Command::Manual(addrs));
    }

    /// Addresses found by mDNS outside this link (when not using `discover`).
    pub fn set_discovered_addresses(&self, addrs: Vec<SocketAddr>) {
        let _ = self.commands.send(Command::Discovered(addrs));
    }

    /// The desktop's resolved capabilities while connected.
    pub fn peer_capabilities(&self) -> Vec<String> {
        self.peer_caps
            .lock()
            .expect("lock")
            .clone()
            .unwrap_or_default()
    }

    /// Whether both this phone and the connected desktop support `name`.
    /// False while disconnected.
    pub fn supports(&self, name: &str) -> bool {
        let Some(theirs) = self.peer_caps.lock().expect("lock").clone() else {
            return false;
        };
        capabilities::both_support(&self.our_caps, &theirs, name)
    }

    /// Whether the desktop is connected and doesn't support `name`. Not the
    /// opposite of [`Self::supports`]: a desktop that's away refuses nothing,
    /// so what can wait for it is still queued.
    pub fn refuses(&self, name: &str) -> bool {
        self.peer_caps
            .lock()
            .expect("lock")
            .as_ref()
            .is_some_and(|theirs| !capabilities::both_support(&self.our_caps, theirs, name))
    }

    fn refuses_message(&self, body: &Body) -> bool {
        self.peer_caps
            .lock()
            .expect("lock")
            .as_ref()
            .is_some_and(|theirs| {
                !capabilities::may_send(body, &self.our_caps, theirs, Role::Phone)
            })
    }

    /// Sends a message if connected. While disconnected it's dropped: fine for
    /// state-like messages; must-deliver ones go through [`Self::send_reliable`].
    /// A feature the desktop doesn't support is dropped.
    pub fn send(&self, body: Body) {
        if self.refuses_message(&body) {
            return;
        }
        let _ = self.commands.send(Command::Send(body));
    }

    /// Queues a must-deliver message in the outbox (saved before this
    /// returns) and sends it now if connected, or else after reconnecting.
    /// The desktop handles it once even if it arrives twice.
    /// While connected, a feature the desktop doesn't support is refused
    /// rather than queued.
    pub fn send_reliable(&self, body: Body) -> Result<DeliveryId, OutboxError> {
        if self.refuses_message(&body) {
            return Err(OutboxError::Unsupported);
        }
        let id = self.outbox.push(&self.desktop, body)?;
        let _ = self.commands.send(Command::Flush);
        Ok(id)
    }

    /// Unpairs: tells the desktop if connected, forgets it, ends the link.
    pub fn unpair(&self) {
        let _ = self.commands.send(Command::Unpair);
    }

    /// Next message from the desktop that the link doesn't handle itself.
    /// `None` once the link has ended, or if [`Self::take_incoming`] took them.
    pub async fn recv(&mut self) -> Option<Envelope> {
        self.incoming.as_mut()?.recv().await
    }

    /// The desktop's messages as a channel of their own, for a task that
    /// handles them while the link is shared elsewhere. Only the first call
    /// gets it.
    pub fn take_incoming(&mut self) -> Option<mpsc::Receiver<Envelope>> {
        self.incoming.take()
    }

    /// Opens a bulk stream (file data) to the desktop if connected. It ends
    /// with the connection; a new one needs a new stream.
    pub async fn open_bulk(&self) -> Result<SendStream, OpenBulkError> {
        let connection = self
            .connection
            .lock()
            .expect("lock")
            .clone()
            .ok_or(OpenBulkError::NotConnected)?;
        open_bulk(connection).await
    }

    /// A handle for the file transfer engine, usable while the link is
    /// shared elsewhere.
    pub fn wire(&self) -> PhoneWire {
        PhoneWire {
            commands: self.commands.clone(),
            connection: self.connection.clone(),
            peer_caps: self.peer_caps.clone(),
            our_caps: self.our_caps.clone(),
        }
    }

    /// Bulk streams the desktop opens, as a channel. Only the first call gets
    /// it; until then (or if it isn't read) they're turned down.
    pub fn take_bulk(&mut self) -> Option<mpsc::Receiver<RecvStream>> {
        self.bulk.take()
    }

    /// Closes the connection cleanly and stops.
    pub async fn shutdown(mut self) {
        let _ = self.commands.send(Command::Shutdown);
        let _ = (&mut self.task).await;
    }
}

/// The link as the file transfer engine sees it ([`PhoneLink::wire`]).
#[derive(Clone)]
pub struct PhoneWire {
    commands: mpsc::UnboundedSender<Command>,
    connection: Arc<Mutex<Option<Connection>>>,
    peer_caps: Arc<Mutex<Option<Vec<String>>>>,
    our_caps: Vec<String>,
}

impl Wire for PhoneWire {
    fn send(&self, body: Body) -> bool {
        if self.connection.lock().expect("lock").is_none() {
            return false;
        }
        if let Some(theirs) = self.peer_caps.lock().expect("lock").as_ref()
            && !capabilities::may_send(&body, &self.our_caps, theirs, Role::Phone)
        {
            return false;
        }
        self.commands.send(Command::Send(body)).is_ok()
    }

    async fn open_bulk(&self) -> Result<SendStream, OpenBulkError> {
        let connection = self
            .connection
            .lock()
            .expect("lock")
            .clone()
            .ok_or(OpenBulkError::NotConnected)?;
        open_bulk(connection).await
    }
}

impl Drop for PhoneLink {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(browser) = &self.browser_task {
            browser.abort();
        }
    }
}

fn spawn_browser(desktop: DeviceId, commands: mpsc::UnboundedSender<Command>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let Ok(mut browser) = Browser::start() else {
            return; // No multicast here; last-known and manual addresses still work.
        };
        while let Some(found) = browser.next().await {
            if found.is(&desktop) && commands.send(Command::Discovered(found.addrs)).is_err() {
                return;
            }
        }
    })
}

/// Why a session ended.
enum End {
    Lost,
    /// The desktop sent `Unpair`; we've read it, so close at once.
    UnpairedByDesktop,
    /// We sent `Unpair`; linger so the desktop gets to read it.
    UnpairedByUs,
    /// The desktop isn't in the trust store (any more).
    NotPaired,
    Shutdown,
}

/// A command that ends a connection attempt early.
enum Stop {
    Unpair,
    Shutdown,
}

struct Supervisor {
    phone: Arc<Phone>,
    desktop: DeviceId,
    config: LinkConfig,
    outbox: Outbox,
    commands: mpsc::UnboundedReceiver<Command>,
    status: watch::Sender<LinkStatus>,
    incoming: mpsc::Sender<Envelope>,
    bulk: mpsc::Sender<RecvStream>,
    connection: Arc<Mutex<Option<Connection>>>,
    peer_caps: Arc<Mutex<Option<Vec<String>>>>,
    our_caps: Vec<String>,
    failure: Arc<Mutex<Option<LinkFailure>>>,
    screen_on: bool,
    manual: Vec<SocketAddr>,
    discovered: Vec<SocketAddr>,
    /// The pairing connection, served before connecting anew.
    first: Option<Session>,
}

impl Supervisor {
    async fn run(mut self) {
        let mut backoff = Backoff::new(self.config.max_backoff);
        let mut attempt = 0;
        // Whether the last attempt was refused; the status says so until an
        // attempt ends otherwise.
        let mut refused = false;
        loop {
            attempt += 1;
            if !refused {
                self.status.send_replace(LinkStatus::Searching { attempt });
            }
            let tried = candidate_addrs(
                self.phone.last_addr(&self.desktop),
                &self.manual,
                &self.discovered,
            );
            let attempted = match self.first.take() {
                Some(session) => Ok(Ok(session)),
                None => self.try_connect(&mut backoff).await,
            };
            let result = match attempted {
                Ok(result) => result,
                Err(Stop::Shutdown) => {
                    self.status.send_replace(LinkStatus::Stopped);
                    return;
                }
                Err(Stop::Unpair) => {
                    self.forget();
                    self.status.send_replace(LinkStatus::Unpaired);
                    return self.wait_for_shutdown().await;
                }
            };
            let end = match result {
                Ok(session) => {
                    *self.failure.lock().expect("lock") = None;
                    attempt = 0;
                    refused = false;
                    backoff.reset();
                    self.serve(session).await
                }
                Err(TransportError::NotPaired) => End::NotPaired,
                Err(e) => {
                    // A certificate refusal: the desktop may have unpaired this
                    // phone while it was away. But it can come from anyone who
                    // answers, before the desktop has proven who it is, so it's
                    // no reason to forget the desktop: say so, keep the pairing
                    // and keep trying. Unpairing is up to the user.
                    let was_refused = refused;
                    refused = matches!(e, TransportError::Refused);
                    if refused && !was_refused {
                        self.status.send_replace(LinkStatus::Refused);
                    } else if was_refused && !refused {
                        self.status.send_replace(LinkStatus::Searching { attempt });
                    }
                    let kind = if tried.is_empty() {
                        FailureKind::NoAddress
                    } else {
                        FailureKind::of(&e)
                    };
                    // The dual-stack socket remembers IPv4 as ::ffff:a.b.c.d.
                    // IPv6 keeps its interface scope so a later retry can still
                    // dial a link-local address.
                    let mut canonical: Vec<SocketAddr> = Vec::new();
                    for a in tried {
                        let a = canonical_addr(a);
                        if !canonical.contains(&a) {
                            canonical.push(a);
                        }
                    }
                    *self.failure.lock().expect("lock") = Some(LinkFailure {
                        attempt,
                        kind,
                        tried: canonical,
                    });
                    End::Lost
                }
            };
            match end {
                End::Lost => {}
                End::UnpairedByDesktop | End::UnpairedByUs | End::NotPaired => {
                    self.status.send_replace(LinkStatus::Unpaired);
                    return self.wait_for_shutdown().await;
                }
                End::Shutdown => {
                    self.status.send_replace(LinkStatus::Stopped);
                    return;
                }
            }
            if self.wait(backoff.next_delay(), &mut backoff).await {
                self.status.send_replace(LinkStatus::Stopped);
                return;
            }
        }
    }

    /// One connection attempt. Unpairing or shutting down cuts it short (an
    /// unreachable address takes seconds to give up on); other commands wait
    /// until it's over.
    async fn try_connect(
        &mut self,
        backoff: &mut Backoff,
    ) -> Result<Result<Session, TransportError>, Stop> {
        let mut deferred = Vec::new();
        let result = {
            let attempt = self
                .phone
                .reconnect(self.desktop, &self.manual, &self.discovered);
            tokio::pin!(attempt);
            loop {
                tokio::select! {
                    result = &mut attempt => break Ok(result),
                    command = self.commands.recv() => match command {
                        None | Some(Command::Shutdown) => break Err(Stop::Shutdown),
                        Some(Command::Unpair) => break Err(Stop::Unpair),
                        Some(other) => deferred.push(other),
                    },
                }
            }
        };
        for command in deferred {
            self.apply(command, backoff);
        }
        result
    }

    /// Waits out a backoff delay. Any command cuts it short (a nudge or new
    /// address is reason to try now). Returns true on shutdown.
    async fn wait(&mut self, delay: Duration, backoff: &mut Backoff) -> bool {
        let deadline = Instant::now() + delay;
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => false,
            command = self.commands.recv() => match command {
                None | Some(Command::Shutdown) => true,
                Some(Command::Unpair) => {
                    self.forget();
                    self.status.send_replace(LinkStatus::Unpaired);
                    self.wait_for_shutdown().await;
                    true
                }
                Some(other) => {
                    self.apply(other, backoff);
                    false
                }
            },
        }
    }

    /// Handles a command that doesn't need a connection.
    fn apply(&mut self, command: Command, backoff: &mut Backoff) {
        match command {
            Command::Nudge => backoff.reset(),
            Command::ScreenOn(on) => {
                self.screen_on = on;
                if on {
                    backoff.reset();
                }
            }
            Command::Manual(addrs) => {
                self.manual = addrs;
                backoff.reset();
            }
            Command::Discovered(addrs) => {
                self.discovered = addrs;
                backoff.reset();
            }
            Command::Send(_) => {} // dropped while disconnected
            Command::Flush => {}   // stays queued until connected
            Command::Unpair | Command::Shutdown => unreachable!("handled by callers"),
        }
    }

    /// The pairing is over: forget the desktop and anything queued for it.
    fn forget(&self) {
        let _ = self.phone.forget(&self.desktop);
        self.outbox.forget(&self.desktop);
    }

    async fn wait_for_shutdown(&mut self) {
        while let Some(command) = self.commands.recv().await {
            if matches!(command, Command::Shutdown) {
                return;
            }
        }
    }

    /// Serves one connection until it dies, is unpaired, or we shut down.
    async fn serve(&mut self, session: Session) -> End {
        let addr = session.connection().remote_address();
        let connection = session.connection().clone();
        let theirs = capabilities::resolved(session.peer_hello());
        *self.peer_caps.lock().expect("lock") = Some(theirs.clone());
        *self.connection.lock().expect("lock") = Some(connection.clone());
        let bulk = self.bulk.clone();
        let bulk_task = spawn_bulk_acceptor(connection, move |stream| {
            bulk.try_send(stream).map_err(|e| e.into_inner())
        });
        let (mut sender, reader) = session.split();
        let (mut frames, reader_task) = spawn_reader(reader);
        self.status
            .send_replace(LinkStatus::Connected { addr, rtt: None });
        let our_caps = self.our_caps.clone();
        let allow = {
            let our_caps = our_caps.clone();
            let theirs = theirs.clone();
            move |body: &Body| capabilities::may_send(body, &our_caps, &theirs, Role::Phone)
        };
        let mut deliveries = Deliveries::new(
            self.outbox.clone(),
            self.desktop,
            self.config.active.dead_after,
        );

        let mut heartbeat = self.config.heartbeat(self.screen_on);
        let mut last_heard = Instant::now();
        let mut next_ping = Instant::now();
        let mut nonce = 0u64;
        let mut in_flight: Option<(u64, Instant)> = None;
        let power = Body::PowerState(PowerState {
            screen_on: self.screen_on,
        });
        let mut end = if sender.send(power).await.is_err()
            || deliveries.flush(&mut sender, &allow).await.is_err()
        {
            Some(End::Lost)
        } else {
            None
        };

        while end.is_none() {
            tokio::select! {
                frame = frames.recv() => match frame {
                    Some(Ok(envelope)) => {
                        last_heard = Instant::now();
                        match envelope.body {
                            Some(Body::Ping(ping)) => {
                                if sender.send(Body::Pong(Pong { nonce: ping.nonce })).await.is_err() {
                                    end = Some(End::Lost);
                                }
                            }
                            Some(Body::Pong(pong)) => {
                                if let Some((sent_nonce, sent_at)) = in_flight
                                    && sent_nonce == pong.nonce
                                {
                                    in_flight = None;
                                    self.status.send_replace(LinkStatus::Connected {
                                        addr,
                                        rtt: Some(sent_at.elapsed()),
                                    });
                                }
                            }
                            Some(Body::Ack(ack)) => deliveries.acked(&ack),
                            Some(Body::Unpair(_)) => {
                                self.forget();
                                end = Some(End::UnpairedByDesktop);
                            }
                            // A full channel means the app isn't reading; drop
                            // rather than stall the heartbeat. (Unacked, an
                            // outbox message comes again.)
                            _ => {
                                let allowed = envelope.body.as_ref().is_none_or(|body| {
                                    capabilities::may_receive(
                                        body,
                                        &our_caps,
                                        &theirs,
                                        Role::Desktop,
                                    )
                                });
                                match deliveries.arrival(envelope) {
                                    Arrival::Plain(envelope) if allowed => {
                                        let _ = self.incoming.try_send(envelope);
                                    }
                                    Arrival::New(id, envelope) if allowed => {
                                        if self.incoming.try_send(envelope).is_ok()
                                            && deliveries.handed_on(id, &mut sender).await.is_err()
                                        {
                                            end = Some(End::Lost);
                                        }
                                    }
                                    // Unsupported: ack so it isn't retried, don't hand on.
                                    Arrival::New(id, _) => {
                                        if deliveries.handed_on(id, &mut sender).await.is_err() {
                                            end = Some(End::Lost);
                                        }
                                    }
                                    Arrival::Repeat(id) => {
                                        if ack(id, &mut sender).await.is_err() {
                                            end = Some(End::Lost);
                                        }
                                    }
                                    Arrival::Plain(_) | Arrival::Bad => {}
                                }
                            }
                        }
                    }
                    Some(Err(_)) | None => end = Some(End::Lost),
                },
                _ = tokio::time::sleep_until(next_ping) => {
                    if last_heard.elapsed() > heartbeat.dead_after {
                        end = Some(End::Lost);
                    } else {
                        nonce += 1;
                        in_flight = Some((nonce, Instant::now()));
                        if sender.send(Body::Ping(Ping { nonce })).await.is_err()
                            || deliveries.flush(&mut sender, &allow).await.is_err()
                        {
                            end = Some(End::Lost);
                        }
                        next_ping = Instant::now() + heartbeat.ping_every;
                    }
                }
                command = self.commands.recv() => match command {
                    None | Some(Command::Shutdown) => end = Some(End::Shutdown),
                    Some(Command::Send(body)) => {
                        if allow(&body) && sender.send(body).await.is_err() {
                            end = Some(End::Lost);
                        }
                    }
                    Some(Command::Flush) => {
                        if deliveries.flush(&mut sender, &allow).await.is_err() {
                            end = Some(End::Lost);
                        }
                    }
                    Some(Command::ScreenOn(on)) => {
                        self.screen_on = on;
                        heartbeat = self.config.heartbeat(on);
                        // The quiet so far was judged by the old profile; under
                        // the shorter screen-on limit it would end a healthy
                        // link on every wake. Start the new profile's clock now.
                        last_heard = Instant::now();
                        next_ping = Instant::now();
                        if sender.send(Body::PowerState(PowerState { screen_on: on })).await.is_err() {
                            end = Some(End::Lost);
                        }
                    }
                    Some(Command::Unpair) => {
                        let _ = sender.send(Body::Unpair(Unpair {})).await;
                        self.forget();
                        end = Some(End::UnpairedByUs);
                    }
                    Some(Command::Manual(addrs)) => self.manual = addrs,
                    Some(Command::Discovered(addrs)) => self.discovered = addrs,
                    Some(Command::Nudge) => {}
                },
            }
        }

        let end = end.expect("loop exits with an end");
        *self.connection.lock().expect("lock") = None;
        *self.peer_caps.lock().expect("lock") = None;
        bulk_task.abort();
        match end {
            End::Lost | End::UnpairedByDesktop | End::NotPaired => sender.abort(),
            End::UnpairedByUs | End::Shutdown => sender.close().await,
        }
        // Only now: dropping an unfinished reader tells the desktop to stop
        // sending, which would fail its reply to an in-flight ping and make it
        // drop the link before reading our last message.
        reader_task.abort();
        end
    }
}
