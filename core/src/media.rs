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
use std::time::{Duration, Instant};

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

/// Frames waiting before the queue counts as backed up: about 100 ms at 120
/// frames a second.
pub const QUEUE_LIMIT: usize = 12;

/// The same for sound, whose frames are short (about 21 ms each) and go
/// steadily: about a third of a second. Every one is a keyframe, so backing up
/// drops what waits and goes on.
pub const SOUND_QUEUE_LIMIT: usize = 16;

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

/// AAC's sample rates, by the number its config and ADTS headers call them.
const AAC_RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

/// A sound stream's parameters, from its config packet (an
/// AudioSpecificConfig).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoundConfig {
    /// The AudioSpecificConfig, as it came.
    pub raw: Vec<u8>,
    object_type: u8,
    rate_index: u8,
    pub channels: u8,
}

impl SoundConfig {
    /// `None` unless it's AAC at a rate and layout ADTS can say.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let [first, second, ..] = *data else {
            return None;
        };
        let object_type = first >> 3;
        let rate_index = (first & 0x07) << 1 | second >> 7;
        let channels = second >> 3 & 0x0f;
        let fits = (1..=4).contains(&object_type)
            && (rate_index as usize) < AAC_RATES.len()
            && (1..=7).contains(&channels)
            && data.len() <= 64;
        fits.then(|| Self {
            raw: data.to_vec(),
            object_type,
            rate_index,
            channels,
        })
    }

    pub fn rate(&self) -> u32 {
        AAC_RATES[self.rate_index as usize]
    }

    /// The ADTS header for a raw frame of `len` bytes: with it, the frames in a
    /// pipe need nothing else to be decoded. `None` if the frame is too long
    /// to be one.
    pub fn adts_header(&self, len: usize) -> Option<[u8; 7]> {
        let total = len.checked_add(7).filter(|&total| total < 1 << 13)? as u16;
        Some([
            0xff,
            0xf1, // MPEG-4, no checksum
            (self.object_type - 1) << 6 | self.rate_index << 2 | self.channels >> 2,
            (self.channels & 3) << 6 | (total >> 11) as u8,
            (total >> 3) as u8,
            ((total & 7) as u8) << 5 | 0x1f,
            0xfc,
        ])
    }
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
    /// Bytes of frames waiting before it counts as backed up too.
    byte_limit: usize,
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
        Self::with_byte_limit(limit, usize::MAX)
    }

    /// Backed up at `limit` frames or `byte_limit` bytes of them, whichever
    /// comes first: for senders with little memory.
    pub fn with_byte_limit(limit: usize, byte_limit: usize) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            ready: Notify::new(),
            ended: Notify::new(),
            limit,
            byte_limit,
        }
    }

    pub fn push(&self, packet: v1::MediaPacket) -> Pushed {
        let mut inner = self.inner.lock().expect("lock");
        if inner.closed {
            return Pushed::Closed;
        }
        let frames = || inner.packets.iter().filter(|p| !p.config);
        let backed_up = frames().count() >= self.limit
            || frames().map(|p| p.data.len()).sum::<usize>() >= self.byte_limit;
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

/// How often a [`Meter`] says how the video is doing.
pub const REPORT_EVERY: Duration = Duration::from_millis(250);

/// Measures a video stream as it arrives. The two clocks aren't the same, so
/// a frame's delay can't be known, but how much later it comes than the
/// quickest of the last while can: that's what has piled up on the way.
#[derive(Debug, Default)]
pub struct Meter {
    /// The clock everything here counts from.
    start: Option<Instant>,
    /// The least of arrival less capture time, µs, in this stretch and the one
    /// before: the clocks drift apart, so it isn't kept forever.
    least: Option<i64>,
    least_before: Option<i64>,
    stretch: Duration,
    /// The same since the last report.
    window: Option<i64>,
    reported: Duration,
    /// Arrivals in the last second, with their sizes.
    recent: VecDeque<(Duration, usize)>,
    late_ms: u32,
}

/// What a [`Meter`] reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    /// Frames in the last second.
    pub fps: u32,
    /// Kilobits in the last second.
    pub kbps: u32,
    /// How far behind the quickest frames the latest ones came.
    pub late_ms: u32,
}

impl Meter {
    /// How long the quickest frame counts, at least.
    const STRETCH: Duration = Duration::from_secs(20);

    /// A frame captured at `pts_us` arrived at `now`. Every
    /// [`REPORT_EVERY`], how late the frames since the last report came: the
    /// least late of them, since one late frame is only a hiccup.
    pub fn frame(&mut self, pts_us: i64, size: usize, now: Instant) -> Option<u32> {
        let at = now.duration_since(*self.start.get_or_insert(now));
        self.recent.push_back((at, size));
        self.forget(at);
        let transit = (at.as_micros() as i64).saturating_sub(pts_us);
        if at.saturating_sub(self.stretch) > Self::STRETCH {
            self.stretch = at;
            self.least_before = self.least.take();
        }
        let least = |a: Option<i64>| Some(a.map_or(transit, |a| a.min(transit)));
        self.least = least(self.least);
        self.window = least(self.window);
        if at.saturating_sub(self.reported) < REPORT_EVERY {
            return None;
        }
        self.reported = at;
        let quickest = self.least.into_iter().chain(self.least_before).min()?;
        let late = self.window.take()?.saturating_sub(quickest).max(0) / 1000;
        self.late_ms = u32::try_from(late).unwrap_or(u32::MAX);
        Some(self.late_ms)
    }

    fn forget(&mut self, at: Duration) {
        while (self.recent.front()).is_some_and(|(t, _)| at.saturating_sub(*t) >= SECOND) {
            self.recent.pop_front();
        }
    }

    pub fn read(&mut self, now: Instant) -> Reading {
        let Some(start) = self.start else {
            return Reading::default();
        };
        self.forget(now.saturating_duration_since(start));
        let bytes: usize = self.recent.iter().map(|(_, size)| size).sum();
        Reading {
            fps: self.recent.len() as u32,
            kbps: (bytes * 8 / 1000) as u32,
            late_ms: self.late_ms,
        }
    }
}

const SECOND: Duration = Duration::from_secs(1);

/// The encoder's bitrate, as a percentage of its full one, from how late the
/// desktop says frames come: down at once when they pile up, up again slowly
/// once they've kept up for a while.
#[derive(Debug)]
pub struct RateControl {
    percent: u32,
    lowered: Option<Instant>,
    /// Since when frames have kept up.
    steady: Option<Instant>,
}

impl Default for RateControl {
    fn default() -> Self {
        Self {
            percent: 100,
            lowered: None,
            steady: None,
        }
    }
}

impl RateControl {
    /// Later than this and frames are piling up; a Wi-Fi hiccup is less.
    const LATE_MS: u32 = 80;
    /// Earlier than this and they're keeping up.
    const FINE_MS: u32 = 40;
    const LEAST: u32 = 10;
    /// What piled up needs this long to go through before lowering again.
    const SETTLE: Duration = Duration::from_millis(700);
    const STEADY: Duration = Duration::from_secs(2);

    /// The desktop's report; the new percentage if it changed.
    pub fn report(&mut self, late_ms: u32, now: Instant) -> Option<u32> {
        let before = self.percent;
        if late_ms > Self::LATE_MS {
            self.steady = None;
            if (self.lowered).is_none_or(|t| now.duration_since(t) >= Self::SETTLE) {
                let keep = if late_ms > 300 { 50 } else { 75 };
                self.percent = (self.percent * keep / 100).max(Self::LEAST);
                self.lowered = Some(now);
            }
        } else if late_ms < Self::FINE_MS {
            let since = *self.steady.get_or_insert(now);
            if now.duration_since(since) >= Self::STEADY {
                self.percent = (self.percent + self.percent / 8 + 1).min(100);
                // Half as long before the next step.
                self.steady = now.checked_sub(Self::STEADY / 2);
            }
        } else {
            self.steady = None;
        }
        (self.percent != before).then_some(self.percent)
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
    // A late picture is dropped and hardly seen; a gap in the sound is heard.
    if header.kind() == v1::MediaKind::ScreenSound {
        let _ = stream.set_priority(1);
    }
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
        && match header.kind() {
            v1::MediaKind::Screen | v1::MediaKind::Camera => header.codec() == v1::MediaCodec::H264,
            v1::MediaKind::ScreenSound => header.codec() == v1::MediaCodec::Aac,
            v1::MediaKind::Unspecified => false,
        }
}

/// Reads packets from a media stream (its header already read) into `queue`
/// until the sender finishes it or `queue` closes. `want_keyframe` is called
/// when the queue backs up, `arrived` for each packet. Ok when the sender
/// finished cleanly.
pub async fn receive(
    mut stream: RecvStream,
    queue: &FrameQueue,
    mut want_keyframe: impl FnMut(),
    mut arrived: impl FnMut(&v1::MediaPacket),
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
        arrived(&packet);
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

    #[test]
    fn the_meter_reads_what_piles_up_whatever_the_clocks_say() {
        let mut meter = Meter::default();
        let start = Instant::now();
        // The phone's clock is far ahead; a frame every 10 ms, 1250 bytes.
        let pts = |i: u64| 9_000_000_000 + i as i64 * 10_000;
        let mut reports = Vec::new();
        for i in 0..200 {
            let now = start + Duration::from_millis(i * 10 + 5);
            reports.extend(meter.frame(pts(i), 1250, now));
        }
        assert!(reports.len() >= 7 && reports.iter().all(|&ms| ms == 0));
        let now = start + Duration::from_millis(1999);
        let reading = meter.read(now);
        assert_eq!((reading.fps, reading.kbps), (100, 1000));
        // Each frame now comes 1 ms later than the one before.
        for i in 200..400 {
            let now = start + Duration::from_millis(i * 10 + 5 + (i - 200));
            reports.extend(meter.frame(pts(i), 1250, now));
        }
        assert!((150..200).contains(reports.last().unwrap()), "{reports:?}");
        // One quick frame among late ones isn't keeping up for long, but one
        // late frame among quick ones is nothing.
        let mut meter = Meter::default();
        let late: Vec<_> = (0..100)
            .filter_map(|i| {
                let held = if i == 50 { 90 } else { 0 };
                let now = start + Duration::from_millis(i * 10 + held.min(9));
                meter.frame(pts(i), 1, now)
            })
            .collect();
        assert!(late.iter().all(|&ms| ms == 0), "{late:?}");
        // Nothing for a second: it stopped.
        assert_eq!(meter.read(start + Duration::from_secs(9)).fps, 0);
    }

    #[test]
    fn the_bitrate_follows_the_network() {
        let mut rate = RateControl::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(rate.report(0, at(0)), None);
        // Behind: down, then time for it to help.
        assert_eq!(rate.report(120, at(250)), Some(75));
        assert_eq!(rate.report(150, at(500)), None);
        assert_eq!(rate.report(400, at(1000)), Some(37));
        // Never to nothing.
        for i in 2..20 {
            rate.report(400, at(i * 1000));
        }
        assert_eq!(rate.percent, RateControl::LEAST);
        // Neither: it stays.
        assert_eq!(rate.report(60, at(20_000)), None);
        // Keeping up: up in steps, after a while, to full.
        assert_eq!(rate.report(5, at(21_000)), None);
        assert_eq!(rate.report(5, at(22_900)), None);
        assert_eq!(rate.report(5, at(23_100)), Some(12));
        assert_eq!(rate.report(5, at(23_350)), None);
        for i in 0..200 {
            rate.report(5, at(24_000 + i * 250));
        }
        assert_eq!(rate.percent, 100);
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
    fn a_queue_backs_up_at_its_bytes_too() {
        let big = |n: i64, keyframe: bool| v1::MediaPacket {
            pts_us: n,
            keyframe,
            data: vec![0; 400],
            ..Default::default()
        };
        let queue = FrameQueue::with_byte_limit(100, 1000);
        assert_eq!(queue.push(config(0)), Pushed::Queued);
        assert_eq!(queue.push(big(1, true)), Pushed::Queued);
        assert_eq!(queue.push(big(2, false)), Pushed::Queued);
        assert_eq!(queue.push(big(3, false)), Pushed::Queued);
        // 1200 bytes waiting, far fewer than 100 frames.
        assert_eq!(queue.push(big(4, false)), Pushed::WantKeyframe);
        assert_eq!(queue.push(big(5, false)), Pushed::Dropped);
        // A keyframe replaces what waits; the config stays.
        assert_eq!(queue.push(big(6, true)), Pushed::Queued);
        assert_eq!(drain(&queue), [0, 6]);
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
    fn sound_config_reads_what_android_sends() {
        // AAC-LC, 48 kHz, stereo.
        let config = SoundConfig::parse(&[0x11, 0x90]).unwrap();
        assert_eq!((config.rate(), config.channels), (48_000, 2));
        // 373 bytes in all, as ffmpeg's adts muxer writes it.
        assert_eq!(
            config.adts_header(366).unwrap(),
            [0xff, 0xf1, 0x4c, 0x80, 0x2e, 0xbf, 0xfc]
        );
        assert!(config.adts_header(8_184).is_some());
        assert!(config.adts_header(8_185).is_none());
        assert!(config.adts_header(usize::MAX).is_none());
    }

    #[test]
    fn sound_config_refuses_what_adts_cant_say() {
        assert!(SoundConfig::parse(&[]).is_none());
        assert!(SoundConfig::parse(&[0x11]).is_none());
        // Object type 0, rate 15 (given outright), no channel layout.
        assert!(SoundConfig::parse(&[0x01, 0x90]).is_none());
        assert!(SoundConfig::parse(&[0x17, 0x80]).is_none());
        assert!(SoundConfig::parse(&[0x11, 0x80]).is_none());
        assert!(SoundConfig::parse(&[0x11; 65]).is_none());
    }

    #[test]
    fn only_the_right_codec_for_the_kind() {
        let header = |kind, codec| {
            let mut header = v1::MediaHeader {
                session_id: vec![0; SESSION_ID_LEN],
                ..Default::default()
            };
            header.set_kind(kind);
            header.set_codec(codec);
            header
        };
        use v1::MediaCodec::{Aac, H264};
        use v1::MediaKind::{Screen, ScreenSound, Unspecified};
        assert!(supported(&header(Screen, H264)));
        assert!(supported(&header(ScreenSound, Aac)));
        assert!(!supported(&header(Screen, Aac)));
        assert!(!supported(&header(ScreenSound, H264)));
        assert!(!supported(&header(Unspecified, H264)));
    }

    #[test]
    fn sound_backing_up_drops_what_waits() {
        let queue = FrameQueue::new(3);
        queue.push(config(0));
        for n in 1..=4 {
            assert_eq!(queue.push(key(n)), Pushed::Queued);
        }
        assert_eq!(drain(&queue), [0, 4]);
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
