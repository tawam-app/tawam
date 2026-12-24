//! Helper connections (docs/protocol.md, "Helper connections"): one screen
//! session's video from a key made for that session, for a phone whose app
//! can't send it itself (an iPhone's broadcast extension runs apart from the
//! app, which iOS suspends once the user leaves it).
//!
//! Same UDP port and certificate as the desktop's normal connections, ALPN
//! [`MEDIA_ALPN`]. The desktop admits a helper only on a live grant for its
//! exact key ([`super::grants`]); it never gets a [`super::session::Session`],
//! pairing, the hub or the bulk acceptor.
//!
//! On the connection: one bidirectional control stream that the helper opens,
//! saying `MediaInfo` first and then only `MediaInfo` or `MediaStop`; the
//! desktop answers with `MediaControl` (the first, asking for a keyframe, says
//! it was admitted) and `MediaStop`. Then one unidirectional `SCREEN`/H.264
//! stream and at most one `SCREEN_SOUND`/AAC stream, framed as on a normal
//! connection. Anything else closes the connection.
//!
//! - [`HelperConnection`]: the desktop's half.
//! - [`HelperLink`]: the helper's half.

use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use quinn::crypto::rustls::QuicClientConfig;
use quinn::{Connection, RecvStream, SendStream, VarInt};
use tokio::sync::mpsc;

use super::framing::{self, FrameError};
use super::grants::Claim;
use super::tls::helper_client_config;
use super::{
    HANDSHAKE_TIMEOUT, MEDIA_ALPN, SERVER_NAME, TransportError, alpn, close_code, peer_id,
};
use crate::files;
use crate::identity::{DeviceId, DeviceIdentity};
use crate::media::{self, FrameQueue};
use crate::protocol::v1::{self, MediaKind, MediaStopReason};
use crate::protocol::{Body, Envelope, ErrorCode};

/// Time the helper has, once connected, to open its control stream and say
/// `MediaInfo`; and the helper, to hear it was admitted.
const ADMIT_TIMEOUT: Duration = Duration::from_secs(10);

/// Time a media stream's header has to arrive.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);

/// Longest a control message waits for a helper that doesn't read, so it
/// can't put off a stop or the end of its grant.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Longest a graceful close waits for the other side to read the last
/// message and hang up.
const LINGER: Duration = Duration::from_millis(500);

/// Silence after which a helper connection is dead. The helper keeps it
/// alive with QUIC pings, as a still screen may send no frames.
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const KEEP_ALIVE: Duration = Duration::from_secs(2);

/// Frames' bytes the helper keeps waiting before its queue counts as backed
/// up: a broadcast extension has little memory.
pub const VIDEO_QUEUE_BYTES: usize = 4 * 1024 * 1024;
pub const SOUND_QUEUE_BYTES: usize = 256 * 1024;

/// Bytes the helper's QUIC stack keeps unacknowledged at most.
const SEND_WINDOW: u64 = 2 * 1024 * 1024;

/// Closes a connection when dropped, so a helper that is given up on at any
/// await doesn't keep its connection.
struct Closer {
    connection: Connection,
    code: VarInt,
}

impl Drop for Closer {
    fn drop(&mut self) {
        self.connection.close(self.code, b"");
    }
}

fn closer(connection: &Connection) -> Closer {
    Closer {
        connection: connection.clone(),
        code: VarInt::from_u32(0),
    }
}

fn envelope(body: Body) -> Envelope {
    Envelope {
        body: Some(body),
        ..Default::default()
    }
}

// The desktop's half.

/// A helper the desktop admitted: its grant claimed and its first `MediaInfo`
/// read. Dropping it closes the connection; [`Self::start`] runs it.
pub struct HelperConnection {
    guard: Closer,
    send: SendStream,
    recv: RecvStream,
    helper: DeviceId,
    claim: Claim,
    first: v1::MediaInfo,
}

impl std::fmt::Debug for HelperConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelperConnection")
            .field("owner", &self.claim.owner)
            .field("helper", &self.helper)
            .finish_non_exhaustive()
    }
}

/// Lets in the helper that just claimed `claim`: waits for its control
/// stream and first `MediaInfo`, then tells it it's in.
pub(super) async fn admit(
    connection: Connection,
    helper: DeviceId,
    claim: Claim,
) -> Result<HelperConnection, TransportError> {
    let mut guard = closer(&connection);
    let (mut send, mut recv) = tokio::time::timeout(ADMIT_TIMEOUT, connection.accept_bi())
        .await
        .map_err(|_| TransportError::Timeout)??;
    // One control stream, two media streams: no more credit than that.
    connection.set_max_concurrent_bi_streams(VarInt::from_u32(0));
    connection.set_max_concurrent_uni_streams(VarInt::from_u32(2));
    let first = tokio::time::timeout(ADMIT_TIMEOUT, framing::read_frame::<_, Envelope>(&mut recv))
        .await
        .map_err(|_| TransportError::Timeout)?;
    let first = match first {
        Ok(Some(Envelope {
            body: Some(Body::MediaInfo(info)),
            ..
        })) if info.session_id == claim.session_id => info,
        Ok(_) => {
            guard.code = close_code(ErrorCode::Malformed);
            return Err(TransportError::Unexpected("expected MediaInfo"));
        }
        Err(e) => {
            guard.code = close_code(ErrorCode::Malformed);
            return Err(e.into());
        }
    };
    let hello = v1::MediaControl {
        session_id: claim.session_id.clone(),
        request_keyframe: true,
        ..Default::default()
    };
    let hello = envelope(Body::MediaControl(hello));
    tokio::time::timeout(WRITE_TIMEOUT, framing::write_frame(&mut send, &hello))
        .await
        .map_err(|_| TransportError::Timeout)??;
    Ok(HelperConnection {
        guard,
        send,
        recv,
        helper,
        claim,
        first,
    })
}

/// What a running helper connection reports.
#[derive(Debug)]
pub enum HelperEvent {
    /// The helper's `MediaInfo`; the first comes at once.
    Info(v1::MediaInfo),
    /// The screen's stream, its header read and checked.
    Video(v1::MediaHeader, RecvStream),
    /// The sound's stream, the same way.
    Sound(v1::MediaHeader, RecvStream),
    /// The connection is over; nothing follows.
    Ended(HelperEnd),
}

/// Why a helper connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperEnd {
    /// The helper sent `MediaStop`.
    Stopped(MediaStopReason),
    /// The helper hung up without one.
    Closed,
    /// Nothing came from it for too long, or the network failed.
    Lost,
    /// Its grant ran out (4 hours).
    Expired,
    /// It sent something it may not; it was cut off.
    Broken(&'static str),
    /// Ended here: [`HelperControls::stop`], the grant revoked, or nobody
    /// listening any more.
    Ended,
}

enum Command {
    Control(v1::MediaControl),
    Stop(MediaStopReason),
}

/// Sends to a running helper. Once every copy is dropped, the connection
/// ends as if [`Self::stop`] had been called.
#[derive(Clone, Debug)]
pub struct HelperControls {
    commands: mpsc::UnboundedSender<Command>,
}

impl HelperControls {
    /// `MediaControl` for the session; the session ID is filled in. False
    /// once the connection is over.
    pub fn control(&self, control: v1::MediaControl) -> bool {
        self.commands.send(Command::Control(control)).is_ok()
    }

    /// Ends the session: `MediaStop`, then the connection closes.
    pub fn stop(&self, reason: MediaStopReason) {
        let _ = self.commands.send(Command::Stop(reason));
    }
}

impl HelperConnection {
    /// The paired phone the helper sends for.
    pub fn owner(&self) -> DeviceId {
        self.claim.owner
    }

    /// The helper's key, made for this session.
    pub fn helper(&self) -> DeviceId {
        self.helper
    }

    pub fn session_id(&self) -> &[u8] {
        &self.claim.session_id
    }

    /// Runs the connection on a task of its own.
    pub fn start(self) -> (HelperControls, mpsc::Receiver<HelperEvent>) {
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let (events_tx, events) = mpsc::channel(16);
        tokio::spawn(self.serve(commands, events_tx));
        (
            HelperControls {
                commands: commands_tx,
            },
            events,
        )
    }

    async fn serve(
        self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        events: mpsc::Sender<HelperEvent>,
    ) {
        let HelperConnection {
            mut guard,
            mut send,
            recv,
            claim,
            first,
            ..
        } = self;
        let connection = guard.connection.clone();
        let session_id = claim.session_id;
        let (mut frames, reader) = spawn_frames(recv);
        let (mut streams, acceptor) = spawn_media_streams(connection.clone());
        let (mut video, mut sound) = (false, false);
        let expires_at = tokio::time::Instant::from_std(claim.expires_at);
        let write = async |send: &mut SendStream, body: Body| {
            matches!(
                tokio::time::timeout(WRITE_TIMEOUT, framing::write_frame(send, &envelope(body)))
                    .await,
                Ok(Ok(()))
            )
        };

        let mut next = Some(HelperEvent::Info(first));
        let end = loop {
            if let Some(event) = next.take()
                && events.send(event).await.is_err()
            {
                break HelperEnd::Ended;
            }
            tokio::select! {
                frame = frames.recv() => match frame {
                    Some(Ok(envelope)) => match envelope.body {
                        Some(Body::MediaInfo(info)) if info.session_id == session_id => {
                            next = Some(HelperEvent::Info(info));
                        }
                        Some(Body::MediaStop(stop)) if stop.session_id == session_id => {
                            break HelperEnd::Stopped(stop.reason());
                        }
                        _ => break HelperEnd::Broken("a message a helper may not send"),
                    },
                    Some(Err(FrameError::Io(_))) => break ended(&connection),
                    Some(Err(_)) => break HelperEnd::Broken("a control frame that didn't decode"),
                    None => break HelperEnd::Closed,
                },
                stream = streams.recv() => match stream {
                    Some(Ok((header, stream))) => match media_header(header, &session_id) {
                        Some(header) if header.kind() == MediaKind::Screen && !video => {
                            video = true;
                            next = Some(HelperEvent::Video(header, stream));
                        }
                        Some(header) if header.kind() == MediaKind::ScreenSound && !sound => {
                            sound = true;
                            next = Some(HelperEvent::Sound(header, stream));
                        }
                        _ => break HelperEnd::Broken("a media stream a helper may not send"),
                    },
                    Some(Err(why)) => break HelperEnd::Broken(why),
                    None => break ended(&connection),
                },
                bi = connection.accept_bi() => break match bi {
                    Ok(_) => HelperEnd::Broken("a second control stream"),
                    Err(_) => ended(&connection),
                },
                command = commands.recv() => match command {
                    Some(Command::Control(control)) => {
                        let control = v1::MediaControl {
                            session_id: session_id.clone(),
                            ..control
                        };
                        if !write(&mut send, Body::MediaControl(control)).await {
                            break ended(&connection);
                        }
                    }
                    Some(Command::Stop(reason)) => {
                        let mut stop = v1::MediaStop {
                            session_id: session_id.clone(),
                            ..Default::default()
                        };
                        stop.set_reason(reason);
                        write(&mut send, Body::MediaStop(stop)).await;
                        break HelperEnd::Ended;
                    }
                    None => break HelperEnd::Ended,
                },
                () = tokio::time::sleep_until(expires_at) => {
                    let mut stop = v1::MediaStop {
                        session_id: session_id.clone(),
                        ..Default::default()
                    };
                    stop.set_reason(MediaStopReason::User);
                    write(&mut send, Body::MediaStop(stop)).await;
                    break HelperEnd::Expired;
                }
            }
        };
        match end {
            // We said why: let the helper read it, and hang up first.
            HelperEnd::Ended | HelperEnd::Expired => {
                let _ = send.finish();
                let _ = tokio::time::timeout(LINGER, connection.closed()).await;
            }
            HelperEnd::Broken(_) => guard.code = close_code(ErrorCode::Malformed),
            _ => {}
        }
        drop(guard);
        reader.abort();
        acceptor.abort();
        let _ = events.send(HelperEvent::Ended(end)).await;
    }
}

/// Why the connection is over, once it is.
fn ended(connection: &Connection) -> HelperEnd {
    use quinn::ConnectionError::{ApplicationClosed, LocallyClosed};
    match connection.close_reason() {
        Some(ApplicationClosed(_)) => HelperEnd::Closed,
        Some(LocallyClosed) => HelperEnd::Ended,
        _ => HelperEnd::Lost,
    }
}

/// The media header of a stream's `BulkHeader`, if it has only that, for
/// this session, of a kind and codec that go together.
fn media_header(header: v1::BulkHeader, session_id: &[u8]) -> Option<v1::MediaHeader> {
    let v1::BulkHeader {
        transfer_id,
        index,
        offset,
        clipboard_image,
        media,
    } = header;
    let media = media?;
    let only_media =
        transfer_id.is_empty() && index == 0 && offset == 0 && clipboard_image.is_none();
    (only_media && media.session_id == session_id && media::supported(&media)).then_some(media)
}

/// Reads control frames on a task of their own (reading isn't cancel-safe).
/// `None` once the helper finished the stream.
fn spawn_frames(
    mut recv: RecvStream,
) -> (
    mpsc::Receiver<Result<Envelope, FrameError>>,
    tokio::task::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::channel(16);
    let task = tokio::spawn(async move {
        loop {
            let frame = framing::read_frame(&mut recv).await;
            let item = match frame {
                Ok(Some(envelope)) => Ok(envelope),
                Ok(None) => return,
                Err(e) => Err(e),
            };
            let done = item.is_err();
            if tx.send(item).await.is_err() || done {
                return;
            }
        }
    });
    (rx, task)
}

type MediaStream = Result<(v1::BulkHeader, RecvStream), &'static str>;

/// Accepts the helper's media streams and reads their headers. A third
/// stream, or one whose header doesn't come in time, is an error.
fn spawn_media_streams(
    connection: Connection,
) -> (mpsc::Receiver<MediaStream>, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(2);
    let task = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok(mut stream) = connection.accept_uni().await else {
                return;
            };
            let header = tokio::time::timeout(HEADER_TIMEOUT, files::read_header(&mut stream));
            let item = match header.await {
                Ok(Ok(header)) => Ok((header, stream)),
                _ => Err("a media stream without its header"),
            };
            let done = item.is_err();
            if tx.send(item).await.is_err() || done {
                return;
            }
        }
        if connection.accept_uni().await.is_ok() {
            let _ = tx.send(Err("a third media stream")).await;
        }
    });
    (rx, task)
}

// The helper's half.

/// What the desktop sends a helper.
#[derive(Clone, Debug, PartialEq)]
pub enum HelperControl {
    Control(v1::MediaControl),
    Stop(MediaStopReason),
}

/// The helper's connection to the desktop, for one screen session. Works on
/// a current-thread runtime. Dropping it closes the connection.
pub struct HelperLink {
    endpoint: quinn::Endpoint,
    connection: Connection,
    send: tokio::sync::Mutex<SendStream>,
    /// The desktop's first message, read while connecting.
    first: Mutex<Option<HelperControl>>,
    controls: tokio::sync::Mutex<mpsc::Receiver<Result<HelperControl, TransportError>>>,
    reader: tokio::task::JoinHandle<()>,
    session_id: Vec<u8>,
    /// The queues of the streams opened, closed when the link ends.
    queues: Mutex<Vec<Arc<FrameQueue>>>,
}

impl std::fmt::Debug for HelperLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelperLink")
            .field("remote", &self.connection.remote_address())
            .finish_non_exhaustive()
    }
}

fn helper_transport() -> Arc<quinn::TransportConfig> {
    let mut config = quinn::TransportConfig::default();
    config
        .max_idle_timeout(Some(
            IDLE_TIMEOUT
                .try_into()
                .expect("idle timeout fits a QUIC varint"),
        ))
        .keep_alive_interval(Some(KEEP_ALIVE))
        // The desktop never opens a stream to a helper.
        .max_concurrent_bidi_streams(VarInt::from_u32(0))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        // It only sends the helper small control messages.
        .stream_receive_window(VarInt::from_u32(64 * 1024))
        .receive_window(VarInt::from_u32(128 * 1024))
        .send_window(SEND_WINDOW)
        .datagram_receive_buffer_size(None);
    Arc::new(config)
}

impl HelperLink {
    /// Connects to the desktop `desktop` at `addr` with `identity`, a key made
    /// for this one session, and says `info` (for session `info.session_id`).
    /// Returns once the desktop says it's in.
    pub async fn connect(
        identity: &DeviceIdentity,
        desktop: DeviceId,
        addr: SocketAddr,
        info: v1::MediaInfo,
    ) -> Result<Self, TransportError> {
        let socket = UdpSocket::bind("[::]:0").or_else(|_| UdpSocket::bind("0.0.0.0:0"))?;
        let runtime =
            quinn::default_runtime().ok_or_else(|| std::io::Error::other("no async runtime"))?;
        let endpoint =
            quinn::Endpoint::new(quinn::EndpointConfig::default(), None, socket, runtime)?;
        let tls = helper_client_config(identity, desktop)?;
        let quic = QuicClientConfig::try_from(tls)
            .map_err(|e| TransportError::QuicConfig(e.to_string()))?;
        let mut config = quinn::ClientConfig::new(Arc::new(quic));
        config.transport_config(helper_transport());
        let session_id = info.session_id.clone();
        let connect = async {
            let connection = endpoint.connect_with(config, addr, SERVER_NAME)?.await?;
            if peer_id(&connection)? != desktop || alpn(&connection).as_deref() != Some(MEDIA_ALPN)
            {
                return Err(TransportError::UnexpectedPeer);
            }
            let (mut send, recv) = connection.open_bi().await?;
            framing::write_frame(&mut send, &envelope(Body::MediaInfo(info))).await?;
            Ok((connection, send, recv))
        };
        let (connection, send, recv) = tokio::time::timeout(HANDSHAKE_TIMEOUT, connect)
            .await
            .map_err(|_| TransportError::Timeout)?
            .map_err(refused)?;
        let (mut controls, reader) = spawn_controls(connection.clone(), recv, session_id.clone());
        let link = Self {
            endpoint,
            connection,
            send: tokio::sync::Mutex::new(send),
            first: Mutex::new(None),
            controls: tokio::sync::Mutex::new(mpsc::channel(1).1),
            reader,
            session_id,
            queues: Mutex::new(Vec::new()),
        };
        // The desktop's first word says it let us in; kept for recv().
        let first = match tokio::time::timeout(ADMIT_TIMEOUT, controls.recv()).await {
            Ok(Some(Ok(control))) => control,
            Ok(Some(Err(e))) => return Err(refused(e)),
            Ok(None) => return Err(refused(TransportError::Closed)),
            Err(_) => return Err(TransportError::Timeout),
        };
        *link.first.lock().expect("lock") = Some(first);
        *link.controls.lock().await = controls;
        Ok(link)
    }

    /// The session this link sends.
    pub fn session_id(&self) -> &[u8] {
        &self.session_id
    }

    /// Says `MediaInfo` again (the sound started, say).
    pub async fn send_info(&self, info: v1::MediaInfo) -> Result<(), TransportError> {
        let info = v1::MediaInfo {
            session_id: self.session_id.clone(),
            ..info
        };
        let mut send = self.send.lock().await;
        framing::write_frame(&mut *send, &envelope(Body::MediaInfo(info))).await?;
        Ok(())
    }

    /// Opens the screen's stream; packets pushed into the queue it returns go
    /// out until it's closed. Only one per link.
    pub async fn open_video(
        &self,
        width: u32,
        height: u32,
    ) -> Result<Arc<FrameQueue>, TransportError> {
        let mut header = v1::MediaHeader {
            session_id: self.session_id.clone(),
            width,
            height,
            ..Default::default()
        };
        header.set_kind(MediaKind::Screen);
        header.set_codec(v1::MediaCodec::H264);
        let queue = FrameQueue::with_byte_limit(media::QUEUE_LIMIT, VIDEO_QUEUE_BYTES);
        self.open_stream(header, queue).await
    }

    /// Opens the sound's stream (AAC: a config packet, then raw frames), at
    /// most one per link.
    pub async fn open_sound(&self) -> Result<Arc<FrameQueue>, TransportError> {
        let mut header = v1::MediaHeader {
            session_id: self.session_id.clone(),
            ..Default::default()
        };
        header.set_kind(MediaKind::ScreenSound);
        header.set_codec(v1::MediaCodec::Aac);
        let queue = FrameQueue::with_byte_limit(media::SOUND_QUEUE_LIMIT, SOUND_QUEUE_BYTES);
        self.open_stream(header, queue).await
    }

    async fn open_stream(
        &self,
        header: v1::MediaHeader,
        queue: FrameQueue,
    ) -> Result<Arc<FrameQueue>, TransportError> {
        let stream = self.connection.open_uni().await?;
        let queue = Arc::new(queue);
        self.queues.lock().expect("lock").push(queue.clone());
        let sending = queue.clone();
        tokio::spawn(async move {
            let _ = media::send(stream, header, &sending).await;
            // The desktop stopped reading, or the link ended.
            sending.close();
        });
        Ok(queue)
    }

    /// The desktop's next `MediaControl` or `MediaStop`. Cancel-safe. An
    /// error once the link is over (and at once if the desktop sent what it
    /// may not; the link is closed then).
    pub async fn recv(&self) -> Result<HelperControl, TransportError> {
        if let Some(first) = self.first.lock().expect("lock").take() {
            return Ok(first);
        }
        let item = self.controls.lock().await.recv().await;
        let result = item.unwrap_or(Err(TransportError::Closed));
        if result.is_err() {
            self.close_queues();
        }
        result
    }

    /// Ends the session: `MediaStop`, then closes once the desktop read it.
    pub async fn stop(self, reason: MediaStopReason) {
        let mut stop = v1::MediaStop {
            session_id: self.session_id.clone(),
            ..Default::default()
        };
        stop.set_reason(reason);
        self.close_queues();
        {
            let mut send = self.send.lock().await;
            let _ = framing::write_frame(&mut *send, &envelope(Body::MediaStop(stop))).await;
            let _ = send.finish();
        }
        let _ = tokio::time::timeout(LINGER, self.connection.closed()).await;
        self.connection.close(VarInt::from_u32(0), b"bye");
    }

    /// Whether the connection is over.
    pub fn is_closed(&self) -> bool {
        self.connection.close_reason().is_some()
    }

    fn close_queues(&self) {
        for queue in self.queues.lock().expect("lock").iter() {
            queue.close();
        }
    }
}

impl Drop for HelperLink {
    fn drop(&mut self) {
        self.close_queues();
        self.reader.abort();
        self.connection.close(VarInt::from_u32(0), b"bye");
        self.endpoint.close(VarInt::from_u32(0), b"bye");
    }
}

/// A refusal as such: a TLS alert, or the desktop hanging up with
/// `UNKNOWN_PEER` right after the handshake (a stranger while pairing is open).
fn refused(e: TransportError) -> TransportError {
    match &e {
        TransportError::Connection(quinn::ConnectionError::ApplicationClosed(close))
            if close.error_code == close_code(ErrorCode::UnknownPeer) =>
        {
            TransportError::Refused
        }
        _ => e,
    }
}

/// Reads what the desktop sends: only `MediaControl` and `MediaStop` for this
/// session. Anything else closes the connection.
fn spawn_controls(
    connection: Connection,
    mut recv: RecvStream,
    session_id: Vec<u8>,
) -> (
    mpsc::Receiver<Result<HelperControl, TransportError>>,
    tokio::task::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::channel(16);
    let task = tokio::spawn(async move {
        loop {
            let item = match framing::read_frame::<_, Envelope>(&mut recv).await {
                Ok(Some(envelope)) => match envelope.body {
                    Some(Body::MediaControl(control)) if control.session_id == session_id => {
                        Ok(HelperControl::Control(control))
                    }
                    Some(Body::MediaStop(stop)) if stop.session_id == session_id => {
                        Ok(HelperControl::Stop(stop.reason()))
                    }
                    _ => {
                        connection.close(close_code(ErrorCode::Malformed), b"");
                        Err(TransportError::Unexpected(
                            "a message a desktop may not send",
                        ))
                    }
                },
                Ok(None) => Err(TransportError::Closed),
                Err(e) => {
                    if !matches!(e, FrameError::Io(_)) {
                        connection.close(close_code(ErrorCode::Malformed), b"");
                    }
                    Err(e.into())
                }
            };
            let done = item.is_err() || matches!(item, Ok(HelperControl::Stop(_)));
            if tx.send(item).await.is_err() || done {
                return;
            }
        }
    });
    (rx, task)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bulk(media: Option<v1::MediaHeader>) -> v1::BulkHeader {
        v1::BulkHeader {
            media,
            ..Default::default()
        }
    }

    fn header(kind: MediaKind, codec: v1::MediaCodec, session: &[u8]) -> v1::MediaHeader {
        let mut header = v1::MediaHeader {
            session_id: session.to_vec(),
            ..Default::default()
        };
        header.set_kind(kind);
        header.set_codec(codec);
        header
    }

    #[test]
    fn only_a_plain_media_header_for_the_session() {
        use v1::MediaCodec::{Aac, H264};
        let session = [3u8; 16];
        let screen = header(MediaKind::Screen, H264, &session);
        assert!(media_header(bulk(Some(screen.clone())), &session).is_some());
        let sound = header(MediaKind::ScreenSound, Aac, &session);
        assert!(media_header(bulk(Some(sound)), &session).is_some());
        assert!(media_header(bulk(Some(screen.clone())), &[4; 16]).is_none());
        assert!(
            media_header(
                bulk(Some(header(MediaKind::Screen, Aac, &session))),
                &session
            )
            .is_none()
        );
        assert!(media_header(bulk(None), &session).is_none());
        let with_file = v1::BulkHeader {
            transfer_id: vec![1],
            ..bulk(Some(screen.clone()))
        };
        assert!(media_header(with_file, &session).is_none());
        let with_offset = v1::BulkHeader {
            offset: 9,
            ..bulk(Some(screen))
        };
        assert!(media_header(with_offset, &session).is_none());
    }
}
