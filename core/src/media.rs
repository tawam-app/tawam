//! Media streams (screen mirroring; the camera later): the rules both sides
//! share. See docs/mirroring.md.
//!
//! The phone encodes frames and puts them in a [`FrameQueue`]; a task writes
//! them on a media stream ([`send`]). The desktop reads them ([`receive`]) into
//! another queue for its decoder. Live video must not lag: when a queue backs up,
//! the frames waiting are stale, so frames are dropped until the next keyframe
//! (which the receiver asks for) rather than queued.

use std::collections::VecDeque;
use std::sync::Mutex;

pub use quinn::RecvStream;
use quinn::SendStream;
use tokio::sync::Notify;

use crate::files::{self, BulkError};
use crate::protocol::v1;
use crate::transport::framing::{self, FrameError, MAX_FRAME};

/// Session IDs are this long.
pub const SESSION_ID_LEN: usize = 16;

/// Most bytes in one packet's data, so the packet fits in a frame.
pub const MAX_PACKET_DATA: usize = MAX_FRAME - 64;

/// The longest side the desktop asks for by default: 1080p's width.
pub const DEFAULT_MAX_SIZE: u32 = 1920;

/// The same for a camera: 720p, what most webcams send.
pub const CAMERA_MAX_SIZE: u32 = 1280;

/// Frames waiting before the queue counts as backed up: about 100 ms at 60
/// frames a second.
pub const QUEUE_LIMIT: usize = 6;

/// Config packets waiting at most. A new one comes only with a new encoder (a
/// new picture size), so when more wait the oldest is stale and goes; without
/// a limit, a peer sending nothing but config would grow the queue forever.
const MAX_CONFIG: usize = 4;

/// A new random session ID.
pub fn new_session_id() -> Vec<u8> {
    let mut id = vec![0u8; SESSION_ID_LEN];
    crate::pairing::random_bytes(&mut id);
    id
}

/// The size to encode a `width` × `height` screen at so its longer side is at
/// most `max_size` (0: no limit): aspect kept, both sides multiples of 8, as
/// hardware encoders want.
pub fn fit(width: u32, height: u32, max_size: u32) -> (u32, u32) {
    let longer = width.max(height);
    let (w, h) = if max_size == 0 || longer <= max_size {
        (width, height)
    } else {
        let scale = max_size as f64 / longer as f64;
        (
            (width as f64 * scale).round() as u32,
            (height as f64 * scale).round() as u32,
        )
    };
    ((w / 8 * 8).max(8), (h / 8 * 8).max(8))
}

/// What happened to a packet offered to a [`FrameQueue`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pushed {
    Queued,
    /// Dropped while waiting for a keyframe (one was asked for already).
    Dropped,
    /// The queue backed up: dropped, and the next frame should be a keyframe.
    WantKeyframe,
    /// The queue is closed: the session is over.
    Closed,
}

/// Frames on their way, oldest first, dropping stale ones (see the module
/// docs). Config packets are never dropped for backing up: the decoder needs
/// them. Only the newest few (`MAX_CONFIG`) wait, though.
pub struct FrameQueue {
    inner: Mutex<Inner>,
    /// A packet came in.
    ready: Notify,
    /// The queue closed.
    ended: Notify,
    limit: usize,
}

#[derive(Default)]
struct Inner {
    packets: VecDeque<v1::MediaPacket>,
    waiting_for_key: bool,
    closed: bool,
    stats: Stats,
}

/// What went through a [`FrameQueue`], for the log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Frames (not codec config) queued.
    pub frames: u64,
    /// Frames dropped because the queue backed up.
    pub dropped: u64,
}

impl FrameQueue {
    pub fn new(limit: usize) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            ready: Notify::new(),
            ended: Notify::new(),
            limit,
        }
    }

    pub fn push(&self, packet: v1::MediaPacket) -> Pushed {
        let mut inner = self.inner.lock().expect("lock");
        if inner.closed {
            return Pushed::Closed;
        }
        let backed_up = inner.packets.iter().filter(|p| !p.config).count() >= self.limit;
        if !packet.config {
            inner.stats.frames += 1;
        }
        let pushed = if packet.config {
            if inner.packets.iter().filter(|p| p.config).count() >= MAX_CONFIG
                && let Some(oldest) = inner.packets.iter().position(|p| p.config)
            {
                inner.packets.remove(oldest);
            }
            Pushed::Queued
        } else if packet.keyframe {
            if backed_up {
                // Everything waiting is older than this picture.
                inner.packets.retain(|p| p.config);
            }
            inner.waiting_for_key = false;
            Pushed::Queued
        } else if inner.waiting_for_key {
            inner.stats.dropped += 1;
            return Pushed::Dropped;
        } else if backed_up {
            inner.waiting_for_key = true;
            inner.stats.dropped += 1;
            return Pushed::WantKeyframe;
        } else {
            Pushed::Queued
        };
        inner.packets.push_back(packet);
        drop(inner);
        self.ready.notify_one();
        pushed
    }

    /// The oldest packet, waiting for one; `None` once closed.
    pub async fn pop(&self) -> Option<v1::MediaPacket> {
        loop {
            let ready = self.ready.notified();
            {
                let mut inner = self.inner.lock().expect("lock");
                if inner.closed {
                    return None;
                }
                if let Some(packet) = inner.packets.pop_front() {
                    return Some(packet);
                }
            }
            ready.await;
        }
    }

    /// Ends the session: pushes are refused and [`Self::pop`] returns `None`.
    pub fn close(&self) {
        let mut inner = self.inner.lock().expect("lock");
        inner.closed = true;
        inner.packets.clear();
        drop(inner);
        self.ready.notify_waiters();
        self.ended.notify_waiters();
    }

    pub fn stats(&self) -> Stats {
        self.inner.lock().expect("lock").stats
    }

    pub fn is_closed(&self) -> bool {
        self.inner.lock().expect("lock").closed
    }
}

/// Writes `header` on a media stream just opened to the peer, then the
/// packets from `queue` until it closes, then finishes the stream. Fails if
/// the peer stops reading (it ended the session).
pub async fn send(
    mut stream: SendStream,
    header: v1::MediaHeader,
    queue: &FrameQueue,
) -> Result<(), BulkError> {
    let header = v1::BulkHeader {
        media: Some(header),
        ..Default::default()
    };
    files::write_header(&mut stream, &header).await?;
    while let Some(packet) = queue.pop().await {
        if packet.data.len() > MAX_PACKET_DATA {
            continue;
        }
        framing::write_frame(&mut stream, &packet).await?;
    }
    stream.finish().map_err(|e| BulkError::Io(e.into()))?;
    Ok(())
}

/// Whether a media header from the peer is one this side can show.
pub fn supported(header: &v1::MediaHeader) -> bool {
    header.session_id.len() == SESSION_ID_LEN
        && matches!(header.kind(), v1::MediaKind::Screen | v1::MediaKind::Camera)
        && header.codec() == v1::MediaCodec::H264
}

/// Reads packets from a media stream (its header already read) into `queue`
/// until the sender finishes it or `queue` closes. `want_keyframe` is called
/// when the queue backs up. Ok when the sender finished cleanly.
pub async fn receive(
    mut stream: RecvStream,
    queue: &FrameQueue,
    mut want_keyframe: impl FnMut(),
) -> Result<(), FrameError> {
    loop {
        let packet: v1::MediaPacket = tokio::select! {
            packet = framing::read_frame(&mut stream) => match packet? {
                Some(packet) => packet,
                None => return Ok(()),
            },
            () = closed(queue) => {
                let _ = stream.stop(quinn::VarInt::from_u32(0));
                return Ok(());
            }
        };
        match queue.push(packet) {
            Pushed::WantKeyframe => want_keyframe(),
            Pushed::Closed => {
                let _ = stream.stop(quinn::VarInt::from_u32(0));
                return Ok(());
            }
            Pushed::Queued | Pushed::Dropped => {}
        }
    }
}

/// Turns down a media stream from the peer: it stops sending.
pub fn refuse(mut stream: RecvStream) {
    let _ = stream.stop(quinn::VarInt::from_u32(v1::ErrorCode::Rejected as u32));
}

/// Resolves once `queue` is closed.
async fn closed(queue: &FrameQueue) {
    loop {
        let ended = queue.ended.notified();
        if queue.is_closed() {
            return;
        }
        ended.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(n: i64) -> v1::MediaPacket {
        v1::MediaPacket {
            pts_us: n,
            data: vec![n as u8],
            ..Default::default()
        }
    }

    fn key(n: i64) -> v1::MediaPacket {
        v1::MediaPacket {
            keyframe: true,
            ..frame(n)
        }
    }

    fn config(n: i64) -> v1::MediaPacket {
        v1::MediaPacket {
            config: true,
            ..frame(n)
        }
    }

    fn drain(queue: &FrameQueue) -> Vec<i64> {
        let mut inner = queue.inner.lock().unwrap();
        inner.packets.drain(..).map(|p| p.pts_us).collect()
    }

    #[test]
    fn fits_the_longer_side_in_multiples_of_8() {
        assert_eq!(fit(1080, 2400, 1920), (864, 1920));
        assert_eq!(fit(2400, 1080, 1920), (1920, 864));
        assert_eq!(fit(720, 1280, 1920), (720, 1280));
        assert_eq!(fit(1080, 2340, 0), (1080, 2336));
        assert_eq!(fit(4, 4, 0), (8, 8));
    }

    #[test]
    fn drops_to_the_next_keyframe_when_backed_up() {
        let queue = FrameQueue::new(3);
        assert_eq!(queue.push(config(0)), Pushed::Queued);
        assert_eq!(queue.push(key(1)), Pushed::Queued);
        assert_eq!(queue.push(frame(2)), Pushed::Queued);
        assert_eq!(queue.push(frame(3)), Pushed::Queued);
        // Three frames waiting: backed up.
        assert_eq!(queue.push(frame(8)), Pushed::WantKeyframe);
        assert_eq!(queue.push(frame(4)), Pushed::Dropped);
        // Config always goes in; the keyframe replaces the stale frames.
        assert_eq!(queue.push(config(5)), Pushed::Queued);
        assert_eq!(queue.push(key(6)), Pushed::Queued);
        assert_eq!(queue.push(frame(7)), Pushed::Queued);
        assert_eq!(drain(&queue), [0, 5, 6, 7]);
    }

    #[test]
    fn only_the_newest_configs_wait() {
        let queue = FrameQueue::new(3);
        queue.push(config(0));
        queue.push(key(1));
        for n in 2..100 {
            assert_eq!(queue.push(config(n)), Pushed::Queued);
        }
        assert_eq!(drain(&queue), [1, 96, 97, 98, 99]);
    }

    #[test]
    fn a_keyframe_on_a_short_queue_keeps_what_waits() {
        let queue = FrameQueue::new(3);
        queue.push(key(1));
        queue.push(key(2));
        assert_eq!(drain(&queue), [1, 2]);
    }

    #[tokio::test]
    async fn pop_waits_and_ends_on_close() {
        let queue = std::sync::Arc::new(FrameQueue::new(3));
        let popper = {
            let queue = queue.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                while let Some(p) = queue.pop().await {
                    got.push(p.pts_us);
                }
                got
            })
        };
        tokio::task::yield_now().await;
        queue.push(key(1));
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        queue.close();
        assert_eq!(queue.push(key(2)), Pushed::Closed);
        assert_eq!(popper.await.unwrap(), [1]);
    }
}
