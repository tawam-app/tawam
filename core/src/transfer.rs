//! File transfers with one peer, both ways (docs/files.md). One task per peer
//! owns the state; each file's bytes go on a worker task of their own. The app
//! feeds it what the link reports (connects, file messages, bulk streams) and
//! gets [`TransferEvent`]s back for its progress UI and notifications.
//!
//! Resume: the sender offers every unfinished transfer again on each new
//! connection; the receiver answers with what it already has. Incoming state
//! is saved to a file, so the receiver can restart in the middle too; so is
//! outgoing state, for files on disk, when the app gives it a file for that
//! ([`Transfers::spawn_keeping_sends`]).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quinn::{RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncSeekExt;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::files::{self, BulkError, TransferId};
use crate::fsutil;
use crate::identity::DeviceId;
use crate::link::OpenBulkError;
use crate::link::desktop::DesktopHub;
use crate::protocol::Body;
use crate::protocol::v1::{self, FileRefusal};

/// How long the receiver waits for a bulk stream's header.
pub(crate) const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// At most this often per file, a progress event.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
/// A file that arrives damaged this many times is skipped.
const STRIKES: u8 = 2;
/// Transfers cancelled lately, so a late offer of one is refused.
const REMEMBER_CANCELLED: usize = 100;

/// How the engine reaches the peer: control messages and bulk streams.
pub trait Wire: Send + Sync + 'static {
    /// Sends a control message if connected; false if not.
    fn send(&self, body: Body) -> bool;
    fn open_bulk(&self) -> impl Future<Output = Result<SendStream, OpenBulkError>> + Send;
}

/// One phone, through the desktop's hub.
pub struct DesktopWire {
    pub hub: Arc<DesktopHub>,
    pub peer: DeviceId,
}

impl Wire for DesktopWire {
    fn send(&self, body: Body) -> bool {
        self.hub.send(&self.peer, body)
    }

    async fn open_bulk(&self) -> Result<SendStream, OpenBulkError> {
        self.hub.open_bulk(&self.peer).await
    }
}

/// Opens a file to send, from its start. Called again on each resume.
pub type Opener = Arc<dyn Fn() -> io::Result<std::fs::File> + Send + Sync>;

/// A file to send.
#[derive(Clone)]
pub struct LocalFile {
    /// Relative path the receiver saves it under ("/" between folders).
    pub name: String,
    pub size: u64,
    pub open: Opener,
    /// Where it is on disk, if it's a file there: only such transfers can be
    /// kept across a restart.
    pub path: Option<PathBuf>,
}

impl LocalFile {
    /// A file on disk, sent as `name`.
    pub fn from_path(path: impl Into<PathBuf>, name: impl Into<String>) -> io::Result<Self> {
        let path = path.into();
        let size = std::fs::metadata(&path)?.len();
        Ok(Self::on_disk(path, name.into(), size))
    }

    /// A file on disk offered at `size`. If it has changed since, the
    /// transfer fails (shorter) or the receiver's hash check does (otherwise).
    fn on_disk(path: PathBuf, name: String, size: u64) -> Self {
        let opened = path.clone();
        Self {
            name,
            size,
            open: Arc::new(move || std::fs::File::open(&opened)),
            path: Some(path),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Incoming,
    Outgoing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// The receiver turned it down.
    Refused(FileRefusal),
    CancelledHere,
    CancelledThere,
    /// Unfinished after [`files::GIVE_UP_AFTER`].
    GaveUp,
    /// A file to send couldn't be read any more.
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferEvent {
    Started {
        id: TransferId,
        direction: Direction,
        files: usize,
        total: u64,
        /// The first file's name, for "Sending photo.jpg and 3 more".
        first: String,
    },
    /// Bytes done of the whole transfer.
    Progress {
        id: TransferId,
        direction: Direction,
        done: u64,
        total: u64,
    },
    /// Incoming: one file is in, checked, under `path`. `name` is where the
    /// sender meant it to go (relative, cleaned): `path` ends in "name (1)"
    /// when that was taken, which a phone moving it elsewhere shouldn't copy.
    Saved {
        id: TransferId,
        path: PathBuf,
        name: PathBuf,
    },
    /// All done; `failed` files arrived damaged twice and were skipped.
    Finished {
        id: TransferId,
        direction: Direction,
        failed: usize,
    },
    Stopped {
        id: TransferId,
        direction: Direction,
        reason: StopReason,
    },
}

/// Free bytes on the disk holding a path, if the platform can tell.
pub type FreeSpace = Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

/// Where and whether to receive.
#[derive(Clone)]
pub struct ReceiveConfig {
    /// Download folder (e.g. `~/Downloads/Tawam`).
    pub dir: PathBuf,
    /// File for unfinished incoming transfers.
    pub state: PathBuf,
    /// Whether receiving is turned on right now.
    pub enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Free bytes where `dir` is, if known.
    pub free_space: FreeSpace,
}

/// Whether the engine handles this message.
pub fn is_file_message(body: &Body) -> bool {
    matches!(
        body,
        Body::FileOffer(_) | Body::FileAnswer(_) | Body::FileDone(_) | Body::FileCancel(_)
    )
}

/// Handle to one peer's transfer task. Dropping the last clone stops the task.
#[derive(Clone)]
pub struct Transfers {
    inbox: mpsc::UnboundedSender<Input>,
}

impl Transfers {
    pub fn spawn<W: Wire>(
        wire: W,
        receive: ReceiveConfig,
    ) -> (Self, mpsc::UnboundedReceiver<TransferEvent>) {
        Self::start(wire, receive, None)
    }

    /// Like [`Self::spawn`], and keeps unfinished outgoing transfers of files
    /// on disk in `sending`, so they carry on after a restart: they're loaded
    /// here (each reported as `Started` again) and offered on the next connect.
    pub fn spawn_keeping_sends<W: Wire>(
        wire: W,
        receive: ReceiveConfig,
        sending: PathBuf,
    ) -> (Self, mpsc::UnboundedReceiver<TransferEvent>) {
        Self::start(wire, receive, Some(sending))
    }

    fn start<W: Wire>(
        wire: W,
        receive: ReceiveConfig,
        sending: Option<PathBuf>,
    ) -> (Self, mpsc::UnboundedReceiver<TransferEvent>) {
        let (inbox, rx) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        let mut actor = Actor {
            wire: Arc::new(wire),
            incoming: load(&receive),
            receive,
            outgoing: sending.as_deref().map(load_sending).unwrap_or_default(),
            sending,
            events,
            inbox: inbox.downgrade(),
            connected: false,
            cancelled: VecDeque::new(),
        };
        for (id, out) in &actor.outgoing {
            actor.emit(started_event(*id, out));
        }
        actor.give_up_stale();
        actor.save();
        actor.save_sending();
        tokio::spawn(actor.run(rx));
        (Self { inbox }, event_rx)
    }

    pub fn connected(&self) {
        let _ = self.inbox.send(Input::Connected);
    }

    pub fn disconnected(&self) {
        let _ = self.inbox.send(Input::Disconnected);
    }

    /// A file message from the peer (see [`is_file_message`]).
    pub fn message(&self, body: Body) {
        let _ = self.inbox.send(Input::Message(body));
    }

    /// A bulk stream from the peer.
    pub fn bulk(&self, stream: RecvStream) {
        let _ = self.inbox.send(Input::Bulk(stream));
    }

    /// A bulk stream from the peer whose header was already read (by
    /// [`clipboard::read_bulk`](crate::clipboard::read_bulk)).
    pub fn header(&self, header: v1::BulkHeader, stream: RecvStream) {
        let _ = self.inbox.send(Input::Header(header, stream));
    }

    /// Sends files (as one or more transfers). Returns their IDs.
    pub fn send(&self, files: Vec<LocalFile>) -> Vec<TransferId> {
        let entries = files
            .iter()
            .map(|f| v1::FileEntry {
                name: f.name.clone(),
                size: f.size,
            })
            .collect();
        let mut rest = files.into_iter();
        let mut ids = Vec::new();
        for offer in files::offers(entries) {
            let these: Vec<LocalFile> = rest.by_ref().take(offer.files.len()).collect();
            ids.push(id_of(&offer.transfer_id));
            let _ = self.inbox.send(Input::Send(offer, these));
        }
        ids
    }

    pub fn cancel(&self, id: TransferId) {
        let _ = self.inbox.send(Input::Cancel(id));
    }

    /// Received files go to `dir` from now on. Transfers already coming
    /// finish where they started.
    pub fn set_receive_dir(&self, dir: PathBuf) {
        let _ = self.inbox.send(Input::ReceiveDir(dir));
    }
}

enum Input {
    Connected,
    Disconnected,
    Message(Body),
    Bulk(RecvStream),
    Send(v1::FileOffer, Vec<LocalFile>),
    Cancel(TransferId),
    ReceiveDir(PathBuf),
    /// A bulk stream's header was read.
    Header(v1::BulkHeader, RecvStream),
    /// A send worker ended (the receiver's `FileDone` says if it arrived).
    Sent {
        id: TransferId,
        result: Result<(), SendFailure>,
    },
    /// A receive worker ended.
    Received {
        id: TransferId,
        index: usize,
        result: Result<PathBuf, ReceiveFailure>,
    },
}

/// How a worker reports back. It holds the actor's inbox weakly: a running
/// worker mustn't keep the actor alive once the handle is dropped, or the
/// actor never stops its workers (an old engine would go on sending, and
/// offering again, beside the one that replaced it).
struct Post(mpsc::WeakUnboundedSender<Input>);

impl Post {
    fn send(&self, input: Input) {
        if let Some(inbox) = self.0.upgrade() {
            let _ = inbox.send(input);
        }
    }
}

enum SendFailure {
    /// The stream or connection broke; offer again to find where we are.
    Stream,
    /// The file couldn't be read.
    Source,
}

enum ReceiveFailure {
    /// The bytes didn't match the hash: delete and have it sent again.
    Damaged,
    /// The stream or connection broke: keep the part for resume.
    Lost,
    /// The stream starts past the end of the part, from a stale answer
    /// (two offers in flight): keep the part and answer again.
    OutOfStep,
    /// Couldn't write here (disk full, permissions).
    Local,
}

struct Outgoing {
    offer: v1::FileOffer,
    files: Vec<LocalFile>,
    /// Unix seconds.
    started: u64,
    total: u64,
    /// The file being sent (or next to).
    next: usize,
    /// From the receiver's answer on this connection.
    offsets: Option<Vec<u64>>,
    strikes: u8,
    failed: usize,
    worker: Option<JoinHandle<()>>,
}

#[derive(Serialize, Deserialize)]
struct Incoming {
    #[serde(with = "hex_id")]
    id: TransferId,
    files: Vec<(PathBuf, u64)>,
    done: Vec<bool>,
    strikes: Vec<u8>,
    failed: usize,
    /// Unix seconds.
    started: u64,
    /// The download folder when it was accepted (empty in state saved
    /// before folders could change: the configured one).
    #[serde(default)]
    dir: PathBuf,
    #[serde(skip)]
    worker: Option<JoinHandle<()>>,
}

impl Incoming {
    fn total(&self) -> u64 {
        self.files.iter().map(|(_, size)| size).sum()
    }

    fn before(&self, index: usize) -> u64 {
        self.files[..index].iter().map(|(_, size)| size).sum()
    }
}

struct Actor<W> {
    wire: Arc<W>,
    receive: ReceiveConfig,
    /// File for unfinished outgoing transfers, if they're kept.
    sending: Option<PathBuf>,
    events: mpsc::UnboundedSender<TransferEvent>,
    inbox: mpsc::WeakUnboundedSender<Input>,
    connected: bool,
    outgoing: HashMap<TransferId, Outgoing>,
    incoming: HashMap<TransferId, Incoming>,
    cancelled: VecDeque<TransferId>,
}

impl<W: Wire> Actor<W> {
    async fn run(mut self, mut inbox: mpsc::UnboundedReceiver<Input>) {
        while let Some(input) = inbox.recv().await {
            match input {
                Input::Connected => self.on_connect(),
                Input::Disconnected => self.on_disconnect(),
                Input::Message(Body::FileOffer(offer)) => self.on_offer(offer),
                Input::Message(Body::FileAnswer(answer)) => self.on_answer(answer),
                Input::Message(Body::FileDone(done)) => self.on_done(done),
                Input::Message(Body::FileCancel(cancel)) => {
                    if let Ok(id) = cancel.transfer_id.as_slice().try_into() {
                        self.stop(id, StopReason::CancelledThere);
                    }
                }
                Input::Message(_) => {}
                Input::Bulk(stream) => self.read_header(stream),
                Input::Send(offer, files) => self.on_send(offer, files),
                Input::Cancel(id) => {
                    if self.outgoing.contains_key(&id) || self.incoming.contains_key(&id) {
                        self.wire.send(Body::FileCancel(v1::FileCancel {
                            transfer_id: id.to_vec(),
                        }));
                    }
                    self.stop(id, StopReason::CancelledHere);
                }
                Input::ReceiveDir(dir) => self.receive.dir = dir,
                Input::Header(header, stream) => self.on_header(header, stream),
                Input::Sent { id, result } => self.on_sent(id, result),
                Input::Received { id, index, result } => self.on_received(id, index, result),
            }
        }
        // The handle is gone: stop the workers too.
        for out in self.outgoing.values_mut() {
            abort(&mut out.worker);
        }
        for inc in self.incoming.values_mut() {
            abort(&mut inc.worker);
        }
    }

    fn emit(&self, event: TransferEvent) {
        let _ = self.events.send(event);
    }

    /// A sender for workers to report back on; `None` once the handle is
    /// gone (the actor is winding down, so nothing new starts).
    fn post(&self) -> Option<Post> {
        self.inbox.upgrade().map(|_| Post(self.inbox.clone()))
    }

    // ---- Connection

    fn on_connect(&mut self) {
        self.connected = true;
        self.give_up_stale();
        for out in self.outgoing.values_mut() {
            out.offsets = None;
            self.wire.send(Body::FileOffer(out.offer.clone()));
        }
    }

    fn on_disconnect(&mut self) {
        self.connected = false;
        for out in self.outgoing.values_mut() {
            abort(&mut out.worker);
            out.offsets = None;
        }
        // A worker cut off mid-write leaves a shorter part; resume picks it up.
        for inc in self.incoming.values_mut() {
            abort(&mut inc.worker);
        }
    }

    /// Stops outgoing transfers older than [`files::GIVE_UP_AFTER`].
    fn give_up_stale(&mut self) {
        let now = now_secs();
        let stale: Vec<TransferId> = self
            .outgoing
            .iter()
            .filter(|(_, o)| now.saturating_sub(o.started) > files::GIVE_UP_AFTER.as_secs())
            .map(|(id, _)| *id)
            .collect();
        for id in stale {
            self.stop(id, StopReason::GaveUp);
        }
    }

    /// Ends a transfer either way, deleting what's partly received.
    fn stop(&mut self, id: TransferId, reason: StopReason) {
        if let Some(mut out) = self.outgoing.remove(&id) {
            abort(&mut out.worker);
            self.save_sending();
            self.emit(TransferEvent::Stopped {
                id,
                direction: Direction::Outgoing,
                reason,
            });
        }
        if let Some(mut inc) = self.incoming.remove(&id) {
            abort(&mut inc.worker);
            for (i, (rel, _)) in inc.files.iter().enumerate() {
                if !inc.done[i] {
                    let _ = std::fs::remove_file(files::part_path(&inc.dir, rel, &id));
                }
            }
            self.save();
            self.emit(TransferEvent::Stopped {
                id,
                direction: Direction::Incoming,
                reason,
            });
        }
        if matches!(
            reason,
            StopReason::CancelledHere | StopReason::CancelledThere
        ) {
            if self.cancelled.len() >= REMEMBER_CANCELLED {
                self.cancelled.pop_front();
            }
            self.cancelled.push_back(id);
        }
    }

    // ---- Sending

    fn on_send(&mut self, offer: v1::FileOffer, files: Vec<LocalFile>) {
        let id = id_of(&offer.transfer_id);
        let total = files.iter().map(|f| f.size).sum();
        if self.connected {
            self.wire.send(Body::FileOffer(offer.clone()));
        }
        let out = Outgoing {
            offer,
            files,
            started: now_secs(),
            total,
            next: 0,
            offsets: None,
            strikes: 0,
            failed: 0,
            worker: None,
        };
        self.emit(started_event(id, &out));
        self.outgoing.insert(id, out);
        self.save_sending();
    }

    fn on_answer(&mut self, answer: v1::FileAnswer) {
        let Ok(id) = answer.transfer_id.as_slice().try_into() else {
            return;
        };
        let Some(out) = self.outgoing.get_mut(&id) else {
            return;
        };
        let n = out.files.len();
        if !answer.accept || answer.offsets.len() != n || answer.finished.len() != n {
            let refusal = if answer.accept {
                FileRefusal::Invalid
            } else {
                answer.refusal()
            };
            return self.stop(id, StopReason::Refused(refusal));
        }
        // Skip what the receiver already has (its FileDone may have been lost).
        while out.next < n && answer.finished[out.next] {
            out.next += 1;
            out.strikes = 0;
        }
        out.offsets = Some(answer.offsets);
        abort(&mut out.worker);
        self.save_sending();
        self.send_next(id);
    }

    fn on_done(&mut self, done: v1::FileDone) {
        let Ok(id) = done.transfer_id.as_slice().try_into() else {
            return;
        };
        let Some(out) = self.outgoing.get_mut(&id) else {
            return;
        };
        if done.index as usize != out.next || out.offsets.is_none() {
            return;
        }
        if done.ok {
            out.next += 1;
            out.strikes = 0;
        } else {
            out.strikes += 1;
            if out.strikes >= STRIKES {
                out.failed += 1;
                out.next += 1;
                out.strikes = 0;
            } else if let Some(offsets) = &mut out.offsets {
                // The receiver dropped the damaged file: all of it again.
                offsets[out.next] = 0;
            }
        }
        abort(&mut out.worker);
        self.save_sending();
        self.send_next(id);
    }

    fn on_sent(&mut self, id: TransferId, result: Result<(), SendFailure>) {
        let Some(out) = self.outgoing.get_mut(&id) else {
            return;
        };
        out.worker = None;
        match result {
            Ok(()) => {} // waiting for FileDone
            Err(SendFailure::Source) => {
                self.wire.send(Body::FileCancel(v1::FileCancel {
                    transfer_id: id.to_vec(),
                }));
                self.stop(id, StopReason::Unreadable);
            }
            // Out of step (or the link broke): ask again where things stand.
            Err(SendFailure::Stream) if self.connected => {
                out.offsets = None;
                self.wire.send(Body::FileOffer(out.offer.clone()));
            }
            Err(SendFailure::Stream) => {}
        }
    }

    /// Starts sending the next file, or finishes.
    fn send_next(&mut self, id: TransferId) {
        let Some(post) = self.post() else {
            return;
        };
        let Some(out) = self.outgoing.get_mut(&id) else {
            return;
        };
        if out.next == out.files.len() {
            let failed = out.failed;
            self.outgoing.remove(&id);
            self.save_sending();
            return self.emit(TransferEvent::Finished {
                id,
                direction: Direction::Outgoing,
                failed,
            });
        }
        let Some(offsets) = &out.offsets else {
            return;
        };
        let index = out.next;
        let file = out.files[index].clone();
        let offset = offsets[index].min(file.size);
        let before: u64 = out.files[..index].iter().map(|f| f.size).sum();
        let total = out.total;
        let wire = self.wire.clone();
        let events = self.events.clone();
        out.worker = Some(tokio::spawn(async move {
            let mut progress = Progress::new(events, id, Direction::Outgoing, before, total);
            let result = send_one(&*wire, id, index, offset, &file, &mut progress).await;
            post.send(Input::Sent { id, result });
        }));
    }

    // ---- Receiving

    fn answer(&self, id: TransferId, refusal: Option<FileRefusal>) {
        let mut answer = v1::FileAnswer {
            transfer_id: id.to_vec(),
            accept: refusal.is_none(),
            ..Default::default()
        };
        match refusal {
            Some(r) => answer.set_refusal(r),
            None => {
                let inc = &self.incoming[&id];
                for (i, (rel, size)) in inc.files.iter().enumerate() {
                    let have = if inc.done[i] {
                        *size
                    } else {
                        std::fs::metadata(files::part_path(&inc.dir, rel, &id))
                            .map_or(0, |m| m.len().min(*size))
                    };
                    answer.offsets.push(have);
                    answer.finished.push(inc.done[i]);
                }
            }
        }
        self.wire.send(Body::FileAnswer(answer));
    }

    fn on_offer(&mut self, offer: v1::FileOffer) {
        let checked = files::check_offer(&offer);
        let Ok(id) = offer.transfer_id.as_slice().try_into() else {
            return;
        };
        let checked = match checked {
            Err(r) => return self.answer(id, Some(r)),
            Ok(_) if self.cancelled.contains(&id) => {
                return self.answer(id, Some(FileRefusal::Cancelled));
            }
            Ok(_) if !(self.receive.enabled)() => return self.answer(id, Some(FileRefusal::Off)),
            Ok(checked) => checked,
        };
        if let Some(inc) = self.incoming.get_mut(&id) {
            // Offered again after a reconnect: the worker's stream is gone.
            abort(&mut inc.worker);
            return self.answer(id, None);
        }
        let _ = std::fs::create_dir_all(&self.receive.dir);
        if let Some(free) = (self.receive.free_space)(&self.receive.dir)
            && !files::fits(checked.total, free)
        {
            return self.answer(id, Some(FileRefusal::NoSpace));
        }
        let n = checked.files.len();
        self.emit(TransferEvent::Started {
            id,
            direction: Direction::Incoming,
            files: n,
            total: checked.total,
            first: checked.files[0].0.display().to_string(),
        });
        self.incoming.insert(
            id,
            Incoming {
                id,
                files: checked.files,
                done: vec![false; n],
                strikes: vec![0; n],
                failed: 0,
                started: now_secs(),
                dir: self.receive.dir.clone(),
                worker: None,
            },
        );
        self.save();
        self.answer(id, None);
    }

    fn read_header(&self, mut stream: RecvStream) {
        let Some(post) = self.post() else {
            return refuse(stream);
        };
        tokio::spawn(async move {
            match tokio::time::timeout(HEADER_TIMEOUT, files::read_header(&mut stream)).await {
                Ok(Ok(header)) => {
                    post.send(Input::Header(header, stream));
                }
                _ => refuse(stream),
            }
        });
    }

    fn on_header(&mut self, header: v1::BulkHeader, stream: RecvStream) {
        let index = header.index as usize;
        let Some(post) = self.post() else {
            return refuse(stream);
        };
        let Ok(id) = header.transfer_id.as_slice().try_into() else {
            return refuse(stream);
        };
        let Some(inc) = self.incoming.get_mut(&id) else {
            return refuse(stream);
        };
        if index >= inc.files.len() || inc.done[index] {
            return refuse(stream);
        }
        abort(&mut inc.worker);
        let (rel, size) = inc.files[index].clone();
        let part = files::part_path(&inc.dir, &rel, &id);
        let dir = inc.dir.clone();
        let before = inc.before(index);
        let total = inc.total();
        let offset = header.offset;
        let events = self.events.clone();
        inc.worker = Some(tokio::spawn(async move {
            let mut progress = Progress::new(events, id, Direction::Incoming, before, total);
            let result = receive_one(stream, &dir, &rel, &part, offset, size, &mut progress).await;
            post.send(Input::Received { id, index, result });
        }));
    }

    fn on_received(
        &mut self,
        id: TransferId,
        index: usize,
        result: Result<PathBuf, ReceiveFailure>,
    ) {
        let Some(inc) = self.incoming.get_mut(&id) else {
            return;
        };
        inc.worker = None;
        let ok = match result {
            Ok(path) => {
                inc.done[index] = true;
                let name = inc.files[index].0.clone();
                self.emit(TransferEvent::Saved { id, path, name });
                true
            }
            Err(ReceiveFailure::Lost) => return,
            Err(ReceiveFailure::OutOfStep) => return self.answer(id, None),
            Err(ReceiveFailure::Damaged | ReceiveFailure::Local) => {
                inc.strikes[index] += 1;
                if inc.strikes[index] >= STRIKES {
                    // The sender skips it too.
                    inc.done[index] = true;
                    inc.failed += 1;
                }
                false
            }
        };
        self.wire.send(Body::FileDone(v1::FileDone {
            transfer_id: id.to_vec(),
            index: index as u32,
            ok,
        }));
        let inc = &self.incoming[&id];
        if inc.done.iter().all(|d| *d) {
            let failed = inc.failed;
            self.incoming.remove(&id);
            self.emit(TransferEvent::Finished {
                id,
                direction: Direction::Incoming,
                failed,
            });
        }
        self.save();
    }

    fn save(&self) {
        let stored: Vec<&Incoming> = self.incoming.values().collect();
        // Losing this only means a restart starts those transfers over.
        let _ = fsutil::write_private(
            &self.receive.state,
            &serde_json::to_vec(&stored).expect("transfers serialize"),
        );
    }
}

impl<W> Actor<W> {
    /// Saves the outgoing transfers that can be kept: those whose files are
    /// all on disk.
    fn save_sending(&self) {
        let Some(path) = &self.sending else {
            return;
        };
        let stored: Vec<StoredSend> = self
            .outgoing
            .iter()
            .filter_map(|(id, out)| StoredSend::of(*id, out))
            .collect();
        // Losing this only means a restart forgets those transfers.
        let _ = fsutil::write_private(
            path,
            &serde_json::to_vec(&stored).expect("transfers serialize"),
        );
    }
}

/// An outgoing transfer as kept on disk.
#[derive(Serialize, Deserialize)]
struct StoredSend {
    #[serde(with = "hex_id")]
    id: TransferId,
    /// Path on disk, name sent, size offered.
    files: Vec<(PathBuf, String, u64)>,
    next: usize,
    failed: usize,
    /// Unix seconds.
    started: u64,
}

impl StoredSend {
    fn of(id: TransferId, out: &Outgoing) -> Option<Self> {
        let files = out
            .files
            .iter()
            .map(|f| Some((f.path.clone()?, f.name.clone(), f.size)))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            id,
            files,
            next: out.next,
            failed: out.failed,
            started: out.started,
        })
    }

    fn into_outgoing(self) -> Option<Outgoing> {
        if self.files.is_empty() || self.next > self.files.len() {
            return None;
        }
        let offer = v1::FileOffer {
            transfer_id: self.id.to_vec(),
            files: self
                .files
                .iter()
                .map(|(_, name, size)| v1::FileEntry {
                    name: name.clone(),
                    size: *size,
                })
                .collect(),
        };
        let files: Vec<LocalFile> = self
            .files
            .into_iter()
            .map(|(path, name, size)| LocalFile::on_disk(path, name, size))
            .collect();
        Some(Outgoing {
            offer,
            total: files.iter().map(|f| f.size).sum(),
            files,
            started: self.started,
            next: self.next,
            offsets: None,
            strikes: 0,
            failed: self.failed,
            worker: None,
        })
    }
}

/// Loads kept outgoing transfers (expired ones too: the engine gives up on
/// those as it starts, so the app hears about it).
fn load_sending(path: &Path) -> HashMap<TransferId, Outgoing> {
    let stored: Vec<StoredSend> = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    stored
        .into_iter()
        .filter_map(|s| Some((s.id, s.into_outgoing()?)))
        .collect()
}

fn started_event(id: TransferId, out: &Outgoing) -> TransferEvent {
    TransferEvent::Started {
        id,
        direction: Direction::Outgoing,
        files: out.files.len(),
        total: out.total,
        first: out
            .files
            .first()
            .map(|f| f.name.clone())
            .unwrap_or_default(),
    }
}

/// Loads unfinished incoming transfers, dropping (and cleaning up after)
/// those older than [`files::GIVE_UP_AFTER`].
fn load(receive: &ReceiveConfig) -> HashMap<TransferId, Incoming> {
    let stored: Vec<Incoming> = std::fs::read(&receive.state)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let now = now_secs();
    let mut out = HashMap::new();
    for mut inc in stored {
        if inc.dir.as_os_str().is_empty() {
            inc.dir = receive.dir.clone();
        }
        let n = inc.files.len();
        let sane = inc.done.len() == n && inc.strikes.len() == n;
        if sane && now.saturating_sub(inc.started) < files::GIVE_UP_AFTER.as_secs() {
            out.insert(inc.id, inc);
        } else if sane {
            for (i, (rel, _)) in inc.files.iter().enumerate() {
                if !inc.done[i] {
                    let _ = std::fs::remove_file(files::part_path(&inc.dir, rel, &inc.id));
                }
            }
        }
    }
    out
}

async fn send_one<W: Wire>(
    wire: &W,
    id: TransferId,
    index: usize,
    offset: u64,
    file: &LocalFile,
    progress: &mut Progress,
) -> Result<(), SendFailure> {
    let source = (file.open)().map_err(|_| SendFailure::Source)?;
    let mut source = tokio::fs::File::from_std(source);
    let mut stream = wire.open_bulk().await.map_err(|_| SendFailure::Stream)?;
    let header = v1::BulkHeader {
        transfer_id: id.to_vec(),
        index: index as u32,
        offset,
        ..Default::default()
    };
    files::write_header(&mut stream, &header)
        .await
        .map_err(|_| SendFailure::Stream)?;
    let sent = files::send_file(&mut stream, &mut source, offset, file.size, |n| {
        progress.update(n)
    })
    .await;
    match sent {
        Ok(()) => {}
        // Shorter than offered: it changed or went away.
        Err(BulkError::Short) => return Err(SendFailure::Source),
        Err(_) => return Err(SendFailure::Stream),
    }
    stream.finish().map_err(|_| SendFailure::Stream)?;
    Ok(())
}

async fn receive_one(
    mut stream: RecvStream,
    dir: &Path,
    rel: &Path,
    part: &Path,
    offset: u64,
    size: u64,
    progress: &mut Progress,
) -> Result<PathBuf, ReceiveFailure> {
    if let Some(folder) = part.parent() {
        tokio::fs::create_dir_all(folder)
            .await
            .map_err(|_| ReceiveFailure::Local)?;
    }
    let mut file = tokio::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(part)
        .await
        .map_err(|_| ReceiveFailure::Local)?;
    let have = file
        .metadata()
        .await
        .map_err(|_| ReceiveFailure::Local)?
        .len();
    if offset > size {
        refuse(stream);
        let _ = tokio::fs::remove_file(part).await;
        return Err(ReceiveFailure::Damaged);
    }
    if have < offset {
        // Behind the sender: what's here is still good, so say where it ends.
        refuse(stream);
        return Err(ReceiveFailure::OutOfStep);
    }
    file.set_len(offset)
        .await
        .map_err(|_| ReceiveFailure::Local)?;
    file.seek(io::SeekFrom::Start(offset))
        .await
        .map_err(|_| ReceiveFailure::Local)?;
    let received =
        files::receive_file(&mut stream, &mut file, offset, size, |n| progress.update(n)).await;
    match received {
        Ok(()) => {}
        Err(BulkError::Hash | BulkError::Long) => {
            drop(file);
            let _ = tokio::fs::remove_file(part).await;
            return Err(ReceiveFailure::Damaged);
        }
        Err(BulkError::Io(e)) if !is_stream_error(&e) => return Err(ReceiveFailure::Local),
        Err(_) => return Err(ReceiveFailure::Lost),
    }
    file.sync_all().await.map_err(|_| ReceiveFailure::Local)?;
    drop(file);
    // Before the rename (the stream moves with the file), so it never has
    // its name unmarked.
    #[cfg(any(windows, target_os = "macos"))]
    files::mark_from_internet(part).await;
    let path = files::unique_path(dir, rel);
    tokio::fs::rename(part, &path)
        .await
        .map_err(|_| ReceiveFailure::Local)?;
    Ok(path)
}

/// Whether an I/O error came from the QUIC stream (rather than the disk).
fn is_stream_error(e: &io::Error) -> bool {
    e.get_ref()
        .is_some_and(|inner| inner.is::<quinn::ReadError>())
        || matches!(
            e.kind(),
            io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::NotConnected
                | io::ErrorKind::UnexpectedEof
        )
}

/// Turns down a bulk stream so the peer stops sending it.
fn refuse(mut stream: RecvStream) {
    let _ = stream.stop(quinn::VarInt::from_u32(v1::ErrorCode::Rejected as u32));
}

fn abort(worker: &mut Option<JoinHandle<()>>) {
    if let Some(worker) = worker.take() {
        worker.abort();
    }
}

fn id_of(bytes: &[u8]) -> TransferId {
    bytes.try_into().expect("offers made here have a full ID")
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Throttled progress events for one file of a transfer.
struct Progress {
    events: mpsc::UnboundedSender<TransferEvent>,
    id: TransferId,
    direction: Direction,
    before: u64,
    total: u64,
    last: Option<Instant>,
}

impl Progress {
    fn new(
        events: mpsc::UnboundedSender<TransferEvent>,
        id: TransferId,
        direction: Direction,
        before: u64,
        total: u64,
    ) -> Self {
        Self {
            events,
            id,
            direction,
            before,
            total,
            last: None,
        }
    }

    /// `done` bytes of this file so far.
    fn update(&mut self, done: u64) {
        let done = self.before + done;
        if done < self.total && self.last.is_some_and(|at| at.elapsed() < PROGRESS_EVERY) {
            return;
        }
        self.last = Some(Instant::now());
        let _ = self.events.send(TransferEvent::Progress {
            id: self.id,
            direction: self.direction,
            done,
            total: self.total,
        });
    }
}

mod hex_id {
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::files::TransferId;

    pub fn serialize<S: Serializer>(id: &TransferId, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&data_encoding::HEXLOWER.encode(id))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<TransferId, D::Error> {
        let hex = String::deserialize(d)?;
        data_encoding::HEXLOWER
            .decode(hex.as_bytes())
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| serde::de::Error::custom("bad transfer ID"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn incoming(id: u8, started: u64) -> Incoming {
        Incoming {
            id: [id; 16],
            files: vec![(PathBuf::from("a.bin"), 10), (PathBuf::from("b.bin"), 10)],
            done: vec![true, false],
            strikes: vec![0, 1],
            failed: 0,
            started,
            // Saved before folders could change.
            dir: PathBuf::new(),
            worker: None,
        }
    }

    #[test]
    fn unfinished_transfers_survive_a_restart_until_they_expire() {
        let dir = tempfile::tempdir().unwrap();
        let receive = ReceiveConfig {
            dir: dir.path().join("Downloads"),
            state: dir.path().join("transfers.json"),
            enabled: Arc::new(|| true),
            free_space: Arc::new(|_| None),
        };
        let old = now_secs() - files::GIVE_UP_AFTER.as_secs() - 1;
        let stored = vec![incoming(1, now_secs()), incoming(2, old)];
        std::fs::write(&receive.state, serde_json::to_vec(&stored).unwrap()).unwrap();
        std::fs::create_dir_all(&receive.dir).unwrap();
        let stale_part = files::part_path(&receive.dir, Path::new("b.bin"), &[2; 16]);
        std::fs::write(&stale_part, b"12345").unwrap();

        let loaded = load(&receive);
        assert_eq!(loaded.len(), 1);
        let kept = &loaded[&[1; 16]];
        assert_eq!(
            (kept.done.clone(), kept.strikes.clone()),
            (vec![true, false], vec![0, 1])
        );
        assert_eq!(kept.dir, receive.dir);
        assert!(
            !stale_part.exists(),
            "an expired transfer's part is deleted"
        );

        std::fs::write(&receive.state, b"not json").unwrap();
        assert!(load(&receive).is_empty());
    }

    /// Never connected: messages go nowhere.
    struct Offline;

    impl Wire for Offline {
        fn send(&self, _: Body) -> bool {
            false
        }

        async fn open_bulk(&self) -> Result<SendStream, OpenBulkError> {
            Err(OpenBulkError::NotConnected)
        }
    }

    fn stored_send(id: u8, started: u64, path: &Path) -> StoredSend {
        StoredSend {
            id: [id; 16],
            files: vec![
                (path.join("a.bin"), "a.bin".into(), 10),
                (path.join("b.bin"), "Trip/b.bin".into(), 20),
            ],
            next: 1,
            failed: 0,
            started,
        }
    }

    #[tokio::test]
    async fn unfinished_sends_survive_a_restart_until_they_expire() {
        let dir = tempfile::tempdir().unwrap();
        let receive = ReceiveConfig {
            dir: dir.path().join("Downloads"),
            state: dir.path().join("transfers.json"),
            enabled: Arc::new(|| true),
            free_space: Arc::new(|_| None),
        };
        let sending = dir.path().join("sending.json");
        let old = now_secs() - files::GIVE_UP_AFTER.as_secs() - 1;
        let stored = vec![
            stored_send(1, now_secs(), dir.path()),
            stored_send(2, old, dir.path()),
        ];
        std::fs::write(&sending, serde_json::to_vec(&stored).unwrap()).unwrap();

        let (_engine, mut events) =
            Transfers::spawn_keeping_sends(Offline, receive, sending.clone());
        let mut seen = Vec::new();
        while let Ok(event) = events.try_recv() {
            seen.push(event);
        }
        for id in [[1; 16], [2; 16]] {
            assert!(seen.contains(&TransferEvent::Started {
                id,
                direction: Direction::Outgoing,
                files: 2,
                total: 30,
                first: "a.bin".into(),
            }));
        }
        assert!(seen.contains(&TransferEvent::Stopped {
            id: [2; 16],
            direction: Direction::Outgoing,
            reason: StopReason::GaveUp,
        }));
        let kept: Vec<StoredSend> =
            serde_json::from_slice(&std::fs::read(&sending).unwrap()).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!((kept[0].id, kept[0].next), ([1; 16], 1));
        assert_eq!(kept[0].files, stored[0].files);

        let out = kept.into_iter().next().unwrap().into_outgoing().unwrap();
        let names: Vec<&str> = out.offer.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["a.bin", "Trip/b.bin"]);
        assert_eq!(out.offer.transfer_id, vec![1; 16]);

        std::fs::write(&sending, b"not json").unwrap();
        assert!(load_sending(&sending).is_empty());
    }

    #[test]
    fn only_files_on_disk_are_kept() {
        let mut out = stored_send(1, now_secs(), Path::new("/x"))
            .into_outgoing()
            .unwrap();
        assert!(StoredSend::of([1; 16], &out).is_some());
        out.files[1].path = None; // e.g. a phone's shared file
        assert!(StoredSend::of([1; 16], &out).is_none());
    }
}
