//! Records H.264 from a media stream into an MP4 file, with AAC from another
//! if there's sound, as they arrive and without decoding them. The frames go
//! straight into the file; the index (`moov`) goes after them when the
//! recording finishes.
//!
//! A writer can also keep a journal: each frame's size and time, in a file of
//! its own. If the program dies before [`Mp4Writer::finish`], [`recover`]
//! rebuilds the index from it, and the file plays up to the last frame that
//! reached the disk.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::media::SoundConfig;

/// What the index counts time in: the usual clock for video.
const TIMESCALE: u32 = 90_000;

/// The delta given to a frame with no later one to measure from: 30 a second.
const DEFAULT_DELTA: u32 = TIMESCALE / 30;

/// Samples in an AAC frame.
const AAC_FRAME: u32 = 1024;

/// The NAL units in an Annex B byte stream, without their start codes.
pub fn nal_units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i..i + 3] == [0, 0, 1] {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let ends: Vec<usize> = starts
        .iter()
        .skip(1)
        .map(|&next| {
            // A four-byte start code's extra zero isn't part of the unit.
            let code = next - 3;
            if code > 0 && data[code - 1] == 0 {
                code - 1
            } else {
                code
            }
        })
        .chain([data.len()])
        .collect();
    starts
        .into_iter()
        .zip(ends)
        .map(move |(start, end)| &data[start..end])
        .filter(|unit| !unit.is_empty())
}

fn nal_type(unit: &[u8]) -> u8 {
    unit[0] & 0x1f
}

const NAL_SPS: u8 = 7;
const NAL_PPS: u8 = 8;
const NAL_AUD: u8 = 9;

/// Where `mdat`'s 64-bit size is: after `ftyp` (32 bytes) and `mdat`'s own
/// first 8.
const MDAT_SIZE_AT: u64 = 40;
/// Where the frames start.
const FIRST_DATA_AT: u64 = 48;

/// The journal's first bytes, with its version.
const JOURNAL_MAGIC: &[u8; 9] = b"TAWAMIDX1";
const JOURNAL_FRAME: u8 = b'V';
const JOURNAL_SOUND_CONFIG: u8 = b'S';
const JOURNAL_SOUND: u8 = b'A';

/// The journal and the file are flushed at least this often, in the stream's
/// time, so dying loses about this much.
const FLUSH_EVERY_US: i64 = 1_000_000;

/// The stream's parameters, from a config packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    sps: Vec<u8>,
    pps: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl Config {
    /// From a config packet's bytes; `None` without an SPS and a PPS, or if
    /// the SPS is too short to say its profile.
    pub fn parse(data: &[u8], width: u32, height: u32) -> Option<Self> {
        let mut sps = None;
        let mut pps = None;
        for unit in nal_units(data) {
            match nal_type(unit) {
                NAL_SPS => sps = Some(unit.to_vec()),
                NAL_PPS => pps = Some(unit.to_vec()),
                _ => {}
            }
        }
        let (sps, pps) = (sps?, pps?);
        let fits = sps.len() >= 4
            && sps.len() <= u16::MAX as usize
            && pps.len() <= u16::MAX as usize
            && width > 0
            && width <= u16::MAX as u32
            && height > 0
            && height <= u16::MAX as u32;
        fits.then_some(Self {
            sps,
            pps,
            width,
            height,
        })
    }
}

/// What the index keeps for one track.
#[derive(Default)]
struct Track {
    sizes: Vec<u32>,
    /// Ticks from each frame to the next.
    deltas: Vec<u32>,
    /// Runs of frames in a row in the file, as (where, how many).
    chunks: Vec<(u64, u32)>,
    last_pts_us: Option<i64>,
}

impl Track {
    /// A frame of `size` bytes went in at `at`. `next_chunk`: the last one in
    /// the file was the other track's.
    fn add(&mut self, at: u64, size: u32, delta: Option<u32>, pts_us: i64, next_chunk: bool) {
        if let Some(delta) = delta {
            self.deltas.push(delta);
        }
        self.last_pts_us = Some(pts_us);
        self.sizes.push(size);
        match self.chunks.last_mut() {
            Some((_, frames)) if !next_chunk => *frames += 1,
            _ => self.chunks.push((at, 1)),
        }
    }

    /// `stsc`, `stsz` and `co64`, which say where each frame is.
    fn places(&self) -> Vec<u8> {
        let mut stsc = vec![0; 4];
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for (number, &(_, frames)) in self.chunks.iter().enumerate() {
            if runs.last().is_none_or(|&(_, last)| last != frames) {
                runs.push((number as u32 + 1, frames));
            }
        }
        put32(&mut stsc, &[runs.len() as u32]);
        for (first, frames) in runs {
            put32(&mut stsc, &[first, frames, 1]);
        }
        let mut stsz = vec![0; 8];
        put32(&mut stsz, &[self.sizes.len() as u32]);
        put32(&mut stsz, &self.sizes);
        let mut co64 = vec![0; 4];
        put32(&mut co64, &[self.chunks.len() as u32]);
        for (at, _) in &self.chunks {
            co64.extend_from_slice(&at.to_be_bytes());
        }
        [
            boxed(b"stsc", &stsc),
            boxed(b"stsz", &stsz),
            boxed(b"co64", &co64),
        ]
        .concat()
    }
}

/// The sound's track.
struct Sound {
    config: SoundConfig,
    track: Track,
    /// When its first frame plays, from the picture's first.
    starts_after_us: i64,
}

/// An MP4 being written. Frames are added in order; [`Self::finish`] makes it
/// playable.
pub struct Mp4Writer<W: Write + Seek> {
    out: W,
    config: Config,
    /// Where `mdat`'s 64-bit size is.
    mdat_size_at: u64,
    /// Bytes of frames so far.
    written: u64,
    first_data_at: u64,
    video: Track,
    /// 1-based numbers of the frames that can start playback.
    keyframes: Vec<u32>,
    first_pts_us: Option<i64>,
    sound: Option<Sound>,
    /// The last frame in the file was the sound's.
    last_was_sound: bool,
    journal: Option<Box<dyn Write + Send>>,
    flushed_at_us: Option<i64>,
}

impl<W: Write + Seek> Mp4Writer<W> {
    pub fn new(mut out: W, config: Config) -> io::Result<Self> {
        // ftyp
        let mut ftyp = Vec::new();
        ftyp.extend_from_slice(b"isom");
        ftyp.extend_from_slice(&0x200u32.to_be_bytes());
        ftyp.extend_from_slice(b"isomiso2avc1mp41");
        out.write_all(&boxed(b"ftyp", &ftyp))?;
        // mdat with a 64-bit size, patched at the end.
        out.write_all(&1u32.to_be_bytes())?;
        out.write_all(b"mdat")?;
        let mdat_size_at = out.stream_position()?;
        out.write_all(&0u64.to_be_bytes())?;
        let first_data_at = out.stream_position()?;
        debug_assert_eq!((mdat_size_at, first_data_at), (MDAT_SIZE_AT, FIRST_DATA_AT));
        Ok(Self::resumed(out, config))
    }

    /// Like [`Self::new`], and keeps a journal in `journal` that [`recover`]
    /// can rebuild the index from. The caller deletes it after
    /// [`Self::finish`].
    pub fn with_journal(
        out: W,
        config: Config,
        mut journal: Box<dyn Write + Send>,
    ) -> io::Result<Self> {
        let mut head = JOURNAL_MAGIC.to_vec();
        head.extend_from_slice(&config.width.to_be_bytes());
        head.extend_from_slice(&config.height.to_be_bytes());
        for set in [&config.sps, &config.pps] {
            head.extend_from_slice(&(set.len() as u16).to_be_bytes());
            head.extend_from_slice(set);
        }
        journal.write_all(&head)?;
        journal.flush()?;
        let mut writer = Self::new(out, config)?;
        writer.journal = Some(journal);
        Ok(writer)
    }

    /// The state for a file whose header is already written.
    fn resumed(out: W, config: Config) -> Self {
        Self {
            out,
            config,
            mdat_size_at: MDAT_SIZE_AT,
            written: 0,
            first_data_at: FIRST_DATA_AT,
            video: Track::default(),
            keyframes: Vec::new(),
            first_pts_us: None,
            sound: None,
            last_was_sound: false,
            journal: None,
            flushed_at_us: None,
        }
    }

    fn journal(&mut self, record: &[u8]) -> io::Result<()> {
        match &mut self.journal {
            Some(journal) => journal.write_all(record),
            None => Ok(()),
        }
    }

    /// Now and then, the frames and then the journal go to the disk, so the
    /// journal never says more than the file holds for long.
    fn maybe_flush(&mut self, pts_us: i64) -> io::Result<()> {
        if self.journal.is_none() {
            return Ok(());
        }
        let due = self
            .flushed_at_us
            .is_none_or(|at| pts_us.saturating_sub(at) >= FLUSH_EVERY_US || pts_us < at);
        if due {
            self.out.flush()?;
            if let Some(journal) = &mut self.journal {
                journal.flush()?;
            }
            self.flushed_at_us = Some(pts_us);
        }
        Ok(())
    }

    /// Adds one frame (Annex B). The first must be a keyframe, which the
    /// caller waits for.
    pub fn add_frame(&mut self, data: &[u8], pts_us: i64, keyframe: bool) -> io::Result<()> {
        let mut size = 0u32;
        for unit in nal_units(data) {
            if matches!(nal_type(unit), NAL_SPS | NAL_PPS | NAL_AUD) {
                continue;
            }
            let length = u32::try_from(unit.len())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "NAL unit too long"))?;
            self.out.write_all(&length.to_be_bytes())?;
            self.out.write_all(unit)?;
            size = size.saturating_add(4).saturating_add(length);
        }
        if size == 0 {
            return Ok(());
        }
        self.index_frame(size, pts_us, keyframe);
        let mut record = vec![JOURNAL_FRAME];
        record.extend_from_slice(&size.to_be_bytes());
        record.extend_from_slice(&pts_us.to_be_bytes());
        record.push(keyframe as u8);
        self.journal(&record)?;
        self.maybe_flush(pts_us)
    }

    /// A frame of `size` bytes went in after the others.
    fn index_frame(&mut self, size: u32, pts_us: i64, keyframe: bool) {
        let at = self.first_data_at + self.written;
        let delta = self.video.last_pts_us.map(|last| {
            // Dropped frames only stretch this; a clock going back mustn't
            // make a negative one.
            let ticks = pts_us.saturating_sub(last).max(1) as i128 * TIMESCALE as i128 / 1_000_000;
            ticks.clamp(1, u32::MAX as i128) as u32
        });
        self.first_pts_us.get_or_insert(pts_us);
        self.video.add(at, size, delta, pts_us, self.last_was_sound);
        self.last_was_sound = false;
        if keyframe {
            self.keyframes.push(self.video.sizes.len() as u32);
        }
        self.written += size as u64;
    }

    /// Adds one raw AAC frame, on the same clock as the picture's. Sound from
    /// before the file's first picture has nothing to go with, and is left
    /// out. The file has one sound format: another one's frames are too.
    pub fn add_sound(&mut self, config: &SoundConfig, data: &[u8], pts_us: i64) -> io::Result<()> {
        let started = self.sound.is_some();
        if !self.takes_sound(config, pts_us) {
            return Ok(());
        }
        if !started {
            let mut record = vec![JOURNAL_SOUND_CONFIG, config.raw.len() as u8];
            record.extend_from_slice(&config.raw);
            self.journal(&record)?;
        }
        let size = u32::try_from(data.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "sound frame too long"))?;
        self.out.write_all(data)?;
        self.index_sound(size, pts_us);
        let mut record = vec![JOURNAL_SOUND];
        record.extend_from_slice(&size.to_be_bytes());
        record.extend_from_slice(&pts_us.to_be_bytes());
        self.journal(&record)?;
        self.maybe_flush(pts_us)
    }

    /// Whether a sound frame belongs in the file; the first one starts the
    /// sound's track.
    fn takes_sound(&mut self, config: &SoundConfig, pts_us: i64) -> bool {
        let Some(first_pts_us) = self.first_pts_us.filter(|&first| pts_us >= first) else {
            return false;
        };
        let sound = self.sound.get_or_insert_with(|| Sound {
            config: config.clone(),
            track: Track::default(),
            starts_after_us: pts_us.saturating_sub(first_pts_us),
        });
        sound.config == *config
    }

    /// A sound frame of `size` bytes went in after the others.
    fn index_sound(&mut self, size: u32, pts_us: i64) {
        let Some(sound) = &mut self.sound else {
            return;
        };
        let rate = sound.config.rate() as i128;
        let delta = sound.track.last_pts_us.map(|last| {
            let ticks = pts_us.saturating_sub(last) as i128 * rate / 1_000_000;
            // Frames play one after the other; only a real gap (frames dropped)
            // leaves one, so the sound stays with the picture.
            if ticks < (AAC_FRAME + AAC_FRAME / 2) as i128 {
                AAC_FRAME
            } else {
                ticks.min(u32::MAX as i128) as u32
            }
        });
        let at = self.first_data_at + self.written;
        sound
            .track
            .add(at, size, delta, pts_us, !self.last_was_sound);
        self.last_was_sound = true;
        self.written += size as u64;
    }

    /// How many frames of picture are in it.
    pub fn frames(&self) -> usize {
        self.video.sizes.len()
    }

    /// Writes the index and hands back the output.
    pub fn finish(mut self) -> io::Result<W> {
        if let Some(journal) = &mut self.journal {
            journal.flush()?;
        }
        self.out.flush()?;
        let moov = self.moov();
        self.out.write_all(&moov)?;
        let end = self.out.stream_position()?;
        self.out.seek(SeekFrom::Start(self.mdat_size_at))?;
        // The size counts mdat's own 16-byte header.
        self.out.write_all(&(self.written + 16).to_be_bytes())?;
        self.out.seek(SeekFrom::Start(end))?;
        self.out.flush()?;
        Ok(self.out)
    }

    fn moov(&self) -> Vec<u8> {
        let mut deltas = self.video.deltas.clone();
        if !self.video.sizes.is_empty() {
            deltas.push(deltas.last().copied().unwrap_or(DEFAULT_DELTA));
        }
        let duration: u64 = deltas.iter().map(|&d| d as u64).sum();
        let (width, height) = (self.config.width, self.config.height);
        let sound = self.sound.as_ref().map(|sound| self.sound_trak(sound));
        let longest = duration.max(sound.as_ref().map_or(0, |(_, duration)| *duration));

        let mut mvhd = vec![0; 4]; // version, flags
        put32(&mut mvhd, &[0, 0, TIMESCALE]);
        put32(
            &mut mvhd,
            &[longest.min(u32::MAX as u64) as u32, 0x0001_0000],
        );
        mvhd.extend_from_slice(&[0x01, 0x00, 0, 0]); // volume, reserved
        mvhd.extend_from_slice(&[0; 8]);
        mvhd.extend_from_slice(&MATRIX);
        mvhd.extend_from_slice(&[0; 24]);
        put32(&mut mvhd, &[3]); // next track

        let mut tkhd = vec![0, 0, 0, 3]; // enabled, in the movie
        put32(&mut tkhd, &[0, 0, 1, 0]);
        put32(&mut tkhd, &[duration.min(u32::MAX as u64) as u32]);
        tkhd.extend_from_slice(&[0; 16]);
        tkhd.extend_from_slice(&MATRIX);
        put32(&mut tkhd, &[width << 16, height << 16]);

        let mut mdhd = vec![0; 4];
        put32(&mut mdhd, &[0, 0, TIMESCALE]);
        put32(&mut mdhd, &[duration.min(u32::MAX as u64) as u32]);
        mdhd.extend_from_slice(&[0x55, 0xc4, 0, 0]); // language undetermined

        let mut hdlr = vec![0; 8];
        hdlr.extend_from_slice(b"vide");
        hdlr.extend_from_slice(&[0; 12]);
        hdlr.extend_from_slice(b"Tawam\0");

        let mut vmhd = vec![0, 0, 0, 1];
        vmhd.extend_from_slice(&[0; 8]);

        let stbl = [
            boxed(b"stsd", &self.stsd()),
            boxed(b"stts", &run_lengths(&deltas)),
            boxed(b"stss", &counted(&self.keyframes)),
            self.video.places(),
        ]
        .concat();

        let minf = [boxed(b"vmhd", &vmhd), dinf(), boxed(b"stbl", &stbl)].concat();
        let mdia = [
            boxed(b"mdhd", &mdhd),
            boxed(b"hdlr", &hdlr),
            boxed(b"minf", &minf),
        ]
        .concat();
        let trak = [boxed(b"tkhd", &tkhd), boxed(b"mdia", &mdia)].concat();
        let mut moov = [boxed(b"mvhd", &mvhd), boxed(b"trak", &trak)].concat();
        if let Some((trak, _)) = sound {
            moov.extend_from_slice(&trak);
        }
        boxed(b"moov", &moov)
    }

    /// The sound's `trak`, and how long it lasts in the movie's ticks.
    fn sound_trak(&self, sound: &Sound) -> (Vec<u8>, u64) {
        let rate = sound.config.rate();
        let mut deltas = sound.track.deltas.clone();
        deltas.push(AAC_FRAME);
        let samples: u64 = deltas.iter().map(|&d| d as u64).sum();
        let plays = samples * TIMESCALE as u64 / rate as u64;
        let wait =
            sound.starts_after_us.clamp(0, u32::MAX as i64) as u64 * TIMESCALE as u64 / 1_000_000;
        let duration = (wait + plays).min(u32::MAX as u64) as u32;

        let mut tkhd = vec![0, 0, 0, 3]; // enabled, in the movie
        put32(&mut tkhd, &[0, 0, 2, 0]);
        put32(&mut tkhd, &[duration]);
        tkhd.extend_from_slice(&[0; 12]);
        tkhd.extend_from_slice(&[0x01, 0x00, 0, 0]); // volume
        tkhd.extend_from_slice(&MATRIX);
        put32(&mut tkhd, &[0, 0]);

        // Nothing until its first frame: an empty stretch, then all of it.
        let mut elst = vec![0; 4];
        if wait > 0 {
            put32(
                &mut elst,
                &[2, wait.min(u32::MAX as u64) as u32, u32::MAX, 0x0001_0000],
            );
        } else {
            put32(&mut elst, &[1]);
        }
        put32(
            &mut elst,
            &[plays.min(u32::MAX as u64) as u32, 0, 0x0001_0000],
        );
        let edts = boxed(b"edts", &boxed(b"elst", &elst));

        let mut mdhd = vec![0; 4];
        put32(&mut mdhd, &[0, 0, rate]);
        put32(&mut mdhd, &[samples.min(u32::MAX as u64) as u32]);
        mdhd.extend_from_slice(&[0x55, 0xc4, 0, 0]); // language undetermined

        let mut hdlr = vec![0; 8];
        hdlr.extend_from_slice(b"soun");
        hdlr.extend_from_slice(&[0; 12]);
        hdlr.extend_from_slice(b"Tawam\0");

        let stbl = [
            boxed(b"stsd", &sound_stsd(&sound.config)),
            boxed(b"stts", &run_lengths(&deltas)),
            sound.track.places(),
        ]
        .concat();
        let minf = [boxed(b"smhd", &[0; 8]), dinf(), boxed(b"stbl", &stbl)].concat();
        let mdia = [
            boxed(b"mdhd", &mdhd),
            boxed(b"hdlr", &hdlr),
            boxed(b"minf", &minf),
        ]
        .concat();
        let trak = [boxed(b"tkhd", &tkhd), edts, boxed(b"mdia", &mdia)].concat();
        (boxed(b"trak", &trak), duration as u64)
    }

    fn stsd(&self) -> Vec<u8> {
        let Config {
            sps,
            pps,
            width,
            height,
        } = &self.config;
        let mut avcc = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1];
        avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(sps);
        avcc.push(1);
        avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(pps);

        let mut avc1 = vec![0; 6];
        avc1.extend_from_slice(&[0, 1]); // data reference
        avc1.extend_from_slice(&[0; 16]);
        avc1.extend_from_slice(&(*width as u16).to_be_bytes());
        avc1.extend_from_slice(&(*height as u16).to_be_bytes());
        put32(&mut avc1, &[0x0048_0000, 0x0048_0000, 0]); // 72 dpi
        avc1.extend_from_slice(&[0, 1]); // a frame per sample
        avc1.extend_from_slice(&[0; 32]); // compressor's name
        avc1.extend_from_slice(&[0, 0x18, 0xff, 0xff]); // depth, no color table
        avc1.extend_from_slice(&boxed(b"avcC", &avcc));

        let mut stsd = vec![0; 4];
        put32(&mut stsd, &[1]);
        stsd.extend_from_slice(&boxed(b"avc1", &avc1));
        stsd
    }
}

/// `stsd`'s body for AAC.
fn sound_stsd(config: &SoundConfig) -> Vec<u8> {
    /// An MPEG-4 descriptor: its tag, its size in one byte, its body. Nothing
    /// here is near that long ([`SoundConfig`] is at most 64 bytes).
    fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
        [&[tag, body.len() as u8], body].concat()
    }
    let mut decoder = vec![0x40, 0x15]; // AAC, an audio stream
    decoder.extend_from_slice(&[0; 11]); // buffer size, bit rates: not said
    decoder.extend_from_slice(&descriptor(5, &config.raw));
    let mut es = vec![0, 0, 0]; // ID, flags
    es.extend_from_slice(&descriptor(4, &decoder));
    es.extend_from_slice(&descriptor(6, &[2])); // as MP4 files have it
    let esds = [&[0; 4][..], &descriptor(3, &es)].concat();

    let mut mp4a = vec![0; 6];
    mp4a.extend_from_slice(&[0, 1]); // data reference
    mp4a.extend_from_slice(&[0; 8]);
    mp4a.extend_from_slice(&[0, config.channels, 0, 16]); // 16 bits
    mp4a.extend_from_slice(&[0; 4]);
    // A 16.16 rate, too small for 96 kHz: readers go by the config.
    put32(&mut mp4a, &[(config.rate().min(65_535)) << 16]);
    mp4a.extend_from_slice(&boxed(b"esds", &esds));

    let mut stsd = vec![0; 4];
    put32(&mut stsd, &[1]);
    stsd.extend_from_slice(&boxed(b"mp4a", &mp4a));
    stsd
}

/// Every frame is in this file.
/// Makes a recording that was never finished playable, from its journal (see
/// [`Mp4Writer::with_journal`]): frames the journal names that are all in the
/// file are kept, anything after them is cut off, and the index goes after
/// them. Returns how many frames of picture it has; with none (or if it died
/// before anything reached the disk), the file is left as it was, for the
/// caller to delete.
pub fn recover(mut file: File, mut journal: impl Read) -> io::Result<usize> {
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_string());
    let mut journal_bytes = Vec::new();
    journal.read_to_end(&mut journal_bytes)?;
    // Died before anything reached the disk.
    if journal_bytes.is_empty() || file.metadata()?.len() < FIRST_DATA_AT {
        return Ok(0);
    }
    let mut j = Reader(&journal_bytes);
    if j.take(JOURNAL_MAGIC.len()) != Some(&JOURNAL_MAGIC[..]) {
        return Err(bad("not a recording's journal"));
    }
    let (Some(width), Some(height)) = (j.u32(), j.u32()) else {
        return Err(bad("the journal is cut short"));
    };
    let mut sets = Vec::new();
    for _ in 0..2 {
        let set = j.u16().and_then(|len| j.take(len as usize));
        sets.push(set.ok_or_else(|| bad("the journal is cut short"))?.to_vec());
    }
    let pps = sets.pop().unwrap_or_default();
    let sps = sets.pop().unwrap_or_default();
    let config = Config {
        sps,
        pps,
        width,
        height,
    };

    let mut head = [0u8; FIRST_DATA_AT as usize];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut head)
        .map_err(|_| bad("not a recording"))?;
    if &head[4..8] != b"ftyp" || &head[36..40] != b"mdat" {
        return Err(bad("not a recording"));
    }
    let data_len = file.metadata()?.len().saturating_sub(FIRST_DATA_AT);

    let mut writer = Mp4Writer::resumed(file, config);
    let mut sound_config = None;
    // Up to the first record that's cut short, or whose frame isn't all there.
    while let Some(kind) = j.u8() {
        match kind {
            JOURNAL_FRAME => {
                let (Some(size), Some(pts_us), Some(keyframe)) = (j.u32(), j.i64(), j.u8()) else {
                    break;
                };
                if writer.written + size as u64 > data_len {
                    break;
                }
                writer.index_frame(size, pts_us, keyframe != 0);
            }
            JOURNAL_SOUND_CONFIG => {
                let Some(raw) = j.u8().and_then(|len| j.take(len as usize)) else {
                    break;
                };
                sound_config = SoundConfig::parse(raw);
            }
            JOURNAL_SOUND => {
                let (Some(size), Some(pts_us)) = (j.u32(), j.i64()) else {
                    break;
                };
                if writer.written + size as u64 > data_len {
                    break;
                }
                let Some(config) = &sound_config else {
                    return Err(bad("sound in the journal without its format"));
                };
                if !writer.takes_sound(config, pts_us) {
                    return Err(bad("the journal doesn't match its recording"));
                }
                writer.index_sound(size, pts_us);
            }
            _ => return Err(bad("the journal doesn't match its recording")),
        }
    }
    let frames = writer.frames();
    if frames == 0 {
        return Ok(0);
    }
    let end = FIRST_DATA_AT + writer.written;
    writer.out.set_len(end)?;
    writer.out.seek(SeekFrom::Start(end))?;
    let file = writer.finish()?;
    file.sync_all()?;
    Ok(frames)
}

/// Reads a journal from the front.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(taken)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4)?.try_into().ok().map(u32::from_be_bytes)
    }

    fn i64(&mut self) -> Option<i64> {
        self.take(8)?.try_into().ok().map(i64::from_be_bytes)
    }
}

fn dinf() -> Vec<u8> {
    let url = boxed(b"url ", &[0, 0, 0, 1]);
    let mut dref = vec![0; 4];
    put32(&mut dref, &[1]);
    dref.extend_from_slice(&url);
    boxed(b"dinf", &boxed(b"dref", &dref))
}

/// The identity transform.
const MATRIX: [u8; 36] = [
    0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0x40, 0, 0, 0,
];

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn put32(out: &mut Vec<u8>, values: &[u32]) {
    for value in values {
        out.extend_from_slice(&value.to_be_bytes());
    }
}

/// A full box's body: version and flags, a count, the values.
fn counted(values: &[u32]) -> Vec<u8> {
    let mut out = vec![0; 4];
    put32(&mut out, &[values.len() as u32]);
    put32(&mut out, values);
    out
}

/// `stts`'s body: how many frames in a row have each delta.
fn run_lengths(deltas: &[u32]) -> Vec<u8> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &delta in deltas {
        match runs.last_mut() {
            Some((count, last)) if *last == delta => *count += 1,
            _ => runs.push((1, delta)),
        }
    }
    let mut out = vec![0; 4];
    put32(&mut out, &[runs.len() as u32]);
    for (count, delta) in runs {
        put32(&mut out, &[count, delta]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const CONFIG: &[u8] = &[
        0, 0, 0, 1, 0x67, 0x42, 0, 0x1f, 0xaa, 0, 0, 0, 1, 0x68, 0xce,
    ];

    fn config() -> Config {
        Config::parse(CONFIG, 720, 1440).unwrap()
    }

    #[test]
    fn finds_units_with_either_start_code() {
        let data = [
            0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 3, 4,
        ];
        let units: Vec<&[u8]> = nal_units(&data).collect();
        assert_eq!(units, [&[0x67, 1][..], &[0x68, 2], &[0x65, 3, 4]]);
        assert_eq!(nal_units(&[1, 2, 3]).count(), 0);
        assert_eq!(nal_units(&[0, 0, 1]).count(), 0);
    }

    #[test]
    fn config_needs_both_parameter_sets() {
        assert!(Config::parse(CONFIG, 720, 1440).is_some());
        assert!(Config::parse(&[0, 0, 1, 0x67, 0x42, 0, 0x1f], 720, 1440).is_none());
        assert!(Config::parse(&[0, 0, 1, 0x68, 0xce], 720, 1440).is_none());
        // Too short to carry a profile.
        assert!(Config::parse(&[0, 0, 1, 0x67, 0, 0, 1, 0x68, 0xce], 720, 1440).is_none());
        assert!(Config::parse(CONFIG, 0, 1440).is_none());
        assert!(Config::parse(CONFIG, 70_000, 1440).is_none());
    }

    #[test]
    fn frames_go_in_with_lengths_instead_of_start_codes() {
        let mut writer = Mp4Writer::new(Cursor::new(Vec::new()), config()).unwrap();
        // The parameter sets stay in the index, not the frames.
        let frame = [CONFIG, &[0, 0, 0, 1, 0x65, 9, 9]].concat();
        writer.add_frame(&frame, 1_000_000, true).unwrap();
        writer
            .add_frame(&[0, 0, 1, 0x41, 7], 1_033_000, false)
            .unwrap();
        writer
            .add_frame(&[0, 0, 1, 0x09, 0x10], 1_066_000, false)
            .unwrap();
        assert_eq!(writer.frames(), 2);
        let bytes = writer.finish().unwrap().into_inner();
        let needle = [0, 0, 0, 3, 0x65, 9, 9, 0, 0, 0, 2, 0x41, 7];
        assert!(bytes.windows(needle.len()).any(|w| w == needle));
        assert!(bytes.windows(4).any(|w| w == b"moov"));
    }

    #[test]
    fn repeated_deltas_share_a_run() {
        let body = run_lengths(&[10, 10, 20]);
        let mut want = vec![0; 4];
        put32(&mut want, &[2, 2, 10, 1, 20]);
        assert_eq!(body, want);
    }

    #[test]
    fn time_going_back_doesnt_wrap() {
        let mut writer = Mp4Writer::new(Cursor::new(Vec::new()), config()).unwrap();
        writer
            .add_frame(&[0, 0, 1, 0x65, 1], 5_000_000, true)
            .unwrap();
        writer.add_frame(&[0, 0, 1, 0x41, 1], 1_000, false).unwrap();
        assert_eq!(writer.video.deltas, [1]);
    }

    #[test]
    fn sound_starts_with_the_picture_and_interleaves() {
        let sound = SoundConfig::parse(&[0x11, 0x90]).unwrap();
        let mut writer = Mp4Writer::new(Cursor::new(Vec::new()), config()).unwrap();
        // No picture yet, then before the first picture: left out.
        writer.add_sound(&sound, &[1], 500).unwrap();
        writer.add_frame(&[0, 0, 1, 0x65, 1], 1_000, true).unwrap();
        writer.add_sound(&sound, &[2], 999).unwrap();
        assert!(writer.sound.is_none());
        writer.add_sound(&sound, &[3], 21_000).unwrap();
        writer.add_sound(&sound, &[4], 42_000).unwrap();
        writer
            .add_frame(&[0, 0, 1, 0x41, 2], 34_000, false)
            .unwrap();
        writer.add_sound(&sound, &[5], 64_000).unwrap();
        // A gap: frames were dropped.
        writer.add_sound(&sound, &[6], 164_000).unwrap();
        // Another format: not in this file.
        let other = SoundConfig::parse(&[0x12, 0x10]).unwrap();
        writer.add_sound(&other, &[7], 185_000).unwrap();
        let sound = writer.sound.as_ref().unwrap();
        assert_eq!(sound.starts_after_us, 20_000);
        assert_eq!(sound.track.sizes, [1, 1, 1, 1]);
        assert_eq!(sound.track.deltas, [1024, 1024, 4800]);
        let frames: Vec<u32> = sound.track.chunks.iter().map(|c| c.1).collect();
        assert_eq!(frames, [2, 2]);
        assert_eq!(writer.video.chunks.len(), 2);
        // The chunks are where the bytes are.
        let at = writer.video.chunks[1].0;
        let bytes = writer.finish().unwrap().into_inner();
        assert_eq!(&bytes[at as usize..at as usize + 6], [0, 0, 0, 2, 0x41, 2]);
    }

    #[test]
    fn chunks_of_the_same_size_share_a_run() {
        let mut track = Track::default();
        for (at, next) in [(0, true), (1, false), (2, true), (3, false), (4, true)] {
            track.add(at, 1, None, 0, next);
        }
        let places = track.places();
        let mut want = vec![0; 4];
        put32(&mut want, &[2, 1, 2, 1, 3, 1, 1]);
        assert_eq!(&places[8..8 + want.len()], want);
    }
}
