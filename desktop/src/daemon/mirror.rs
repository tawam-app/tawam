//! Screen mirroring (docs/mirroring.md) and the phone as a webcam
//! (docs/webcam.md), the desktop's side. A window of its own (`tawam --mirror
//! ID` or `tawam --camera ID`) calls `StartMirror` or `StartCamera`, which asks
//! the phone and hands the window a pipe; the phone's frames go into it as an
//! H.264 byte stream (Annex B) for the window's decoder. One session of each
//! kind at a time. A screen session's sound comes on a stream of its own and
//! goes into a second pipe, as AAC with ADTS headers, when the window asks.
//!
//! An iPhone's screen comes over a helper connection instead (docs/protocol.md,
//! "Helper connections"): the phone names a key for it, the hub grants it,
//! and its streams go into the same pipes. Such a session goes on when the
//! phone's own link drops, and takes no input.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tawam_core::identity::DeviceId;
use tawam_core::media::{
    self, FrameQueue, Meter, QUEUE_LIMIT, Reading, SOUND_QUEUE_LIMIT, SoundConfig,
};
use tawam_core::mp4::{self, Config, Mp4Writer};
use tawam_core::protocol::{Body, v1};
use tawam_core::transport::media_helper::{
    HelperConnection, HelperControls, HelperEnd, HelperEvent,
};

use std::sync::atomic::Ordering;

use super::{Daemon, DaemonError, parse_id};
use crate::dbus::Mirror;

use v1::MediaKind::{Camera, Screen, ScreenSound};

/// The window's end of a session's pipe: a file descriptor to pass on
/// Linux, a named pipe's name on Windows ([`crate::pipe`]).
#[cfg(unix)]
pub type PipeEnd = std::io::PipeReader;
#[cfg(windows)]
pub type PipeEnd = String;

/// Written after each frame on Linux: two access unit delimiters. The pipe is
/// a plain byte stream, so the window's parser finds where a frame ends only
/// from what comes after it, and would hold each one back until the next two
/// came (33 ms at 60 a second, more when the screen is still). The first ends
/// the frame and the second ends the first; decoders skip them. Windows' pipe
/// keeps frames apart itself.
#[cfg(unix)]
const FRAME_END: &[u8] = &[0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1, 0x09, 0xf0];
#[cfg(windows)]
const FRAME_END: &[u8] = &[];

/// A pipe for a session's video: the window's end, and `tawamd`'s.
fn new_pipe() -> std::io::Result<(PipeEnd, impl Write + Send + 'static)> {
    #[cfg(unix)]
    return std::io::pipe();
    #[cfg(windows)]
    return crate::pipe::new();
}

/// A session, while it runs and after it ended (so the window can say why).
pub(super) struct Session {
    peer: DeviceId,
    id: Vec<u8>,
    /// What the window shows ([`Mirror`]).
    info: Mirror,
    /// Frames for the window's pipe.
    queue: Arc<FrameQueue>,
    /// When the phone's video started.
    started: Option<Instant>,
    /// How the video is arriving.
    meter: Arc<Mutex<Meter>>,
    /// Saving the frames to a file, while asked to.
    recorder: Arc<Mutex<Recorder>>,
    /// Screen sessions: the sound's frames, for the window's other pipe and
    /// the recording.
    sound: Arc<FrameQueue>,
    sound_pipe: Arc<SoundPipe>,
    /// The sound's stream came (there's only one).
    sound_started: bool,
    /// Screen sessions: whether a helper sends it.
    helper: Helper,
}

/// A screen session's helper connection.
#[derive(Default)]
enum Helper {
    /// The phone sends it itself.
    #[default]
    None,
    /// Granted; not connected yet.
    Granted,
    /// Connected: controls go to it, not to the phone.
    Connected(HelperControls),
}

/// `tawamd`'s end of the pipe for the window's sound, once the window asked.
type SoundPipe = Mutex<Option<Box<dyn Write + Send>>>;

/// Saves a session's frames to an MP4 in the folder for received files.
#[derive(Default)]
struct Recorder {
    /// Where the next file goes and what it's called; `None` while not
    /// recording.
    target: Option<(PathBuf, String)>,
    /// A picture that changes shape (the phone turned) starts a new file.
    part: u32,
    /// The stream's latest parameters.
    config: Option<Config>,
    /// The sound's latest parameters.
    sound: Option<SoundConfig>,
    writer: Option<Mp4Writer<BufWriter<File>>>,
    /// The open file's journal, deleted once the file is finished.
    journal: Option<PathBuf>,
    /// The first file of this recording.
    first_path: Option<PathBuf>,
}

impl Recorder {
    fn start(&mut self, dir: PathBuf, name: String) {
        self.target = Some((dir, name));
        self.part = 0;
        self.first_path = None;
    }

    /// A packet of the stream; an error stops the recording.
    fn push(&mut self, packet: &v1::MediaPacket) -> std::io::Result<()> {
        if packet.config {
            let config = Config::parse(&packet.data, packet.width, packet.height);
            if config.is_some() && config != self.config {
                self.close()?;
                self.config = config;
            }
            return Ok(());
        }
        if self.target.is_none() {
            return Ok(());
        }
        if self.writer.is_none() {
            // A file has to start where it can be decoded from.
            if !packet.keyframe {
                return Ok(());
            }
            self.open()?;
        }
        if let Some(writer) = &mut self.writer {
            writer.add_frame(&packet.data, packet.pts_us, packet.keyframe)?;
        }
        Ok(())
    }

    /// A packet of the sound's stream; an error stops the recording.
    fn push_sound(&mut self, packet: &v1::MediaPacket) -> std::io::Result<()> {
        if packet.config {
            self.sound = SoundConfig::parse(&packet.data).or(self.sound.take());
            return Ok(());
        }
        match (&mut self.writer, &self.sound) {
            (Some(writer), Some(sound)) => writer.add_sound(sound, &packet.data, packet.pts_us),
            _ => Ok(()),
        }
    }

    fn open(&mut self) -> std::io::Result<()> {
        let (Some((dir, name)), Some(config)) = (&self.target, &self.config) else {
            return Ok(());
        };
        std::fs::create_dir_all(dir)?;
        self.part += 1;
        let file_name = match self.part {
            1 => format!("{name}.mp4"),
            part => format!("{name} part {part}.mp4"),
        };
        let path = dir.join(file_name);
        // Never over something already there.
        let file = File::create_new(&path)?;
        // Kept beside it until it's finished, so a recording cut off by
        // `tawamd` dying can be made playable when it starts again.
        let journal_path = journal_for(&path);
        let journal = File::create(&journal_path)?;
        self.writer = Some(Mp4Writer::with_journal(
            BufWriter::new(file),
            config.clone(),
            Box::new(BufWriter::new(journal)),
        )?);
        self.journal = Some(journal_path);
        self.first_path.get_or_insert(path);
        Ok(())
    }

    fn close(&mut self) -> std::io::Result<()> {
        if let Some(writer) = self.writer.take() {
            writer.finish()?;
        }
        // Left there if finishing failed, for the next start to try.
        if let Some(journal) = self.journal.take() {
            let _ = std::fs::remove_file(journal);
        }
        Ok(())
    }

    /// Ends the recording; the file it started, if any frames went in.
    fn stop(&mut self) -> std::io::Result<Option<PathBuf>> {
        self.target = None;
        let closed = self.close();
        let path = self.first_path.take();
        closed.map(|()| path)
    }
}

/// A recording's journal: hidden, beside it.
fn journal_for(recording: &Path) -> PathBuf {
    let name = recording
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    recording.with_file_name(format!(".{name}.index"))
}

/// The recording a journal in `dir` belongs to, if `name` is one's.
fn recording_for(dir: &Path, name: &str) -> Option<PathBuf> {
    let recording = name.strip_prefix('.')?.strip_suffix(".index")?;
    (recording.ends_with(".mp4") && !recording.contains(['/', '\\'])).then(|| dir.join(recording))
}

/// Makes playable the recordings in `dir` that `tawamd` didn't get to
/// finish, from their journals. Returns those it saved.
fn recover_recordings(dir: &Path) -> Vec<(PathBuf, Result<usize, std::io::Error>)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut done = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(recording) = recording_for(dir, &name) else {
            continue;
        };
        let journal = entry.path();
        if recording.exists() {
            let result = File::options()
                .read(true)
                .write(true)
                .open(&recording)
                .and_then(|file| mp4::recover(file, File::open(&journal)?));
            if let Ok(0) = result {
                // Nothing in it to keep.
                let _ = std::fs::remove_file(&recording);
            }
            done.push((recording, result));
        }
        let _ = std::fs::remove_file(&journal);
    }
    done
}

/// Whether `stamp` is safe in a file name: the window's date and time.
fn valid_stamp(stamp: &str) -> bool {
    !stamp.is_empty()
        && stamp.len() <= 40
        && stamp
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'.' | b' '))
        && !stamp.starts_with('.')
}

/// For the log.
fn what(kind: v1::MediaKind) -> &'static str {
    match kind {
        Camera => "the camera",
        _ => "screen mirroring",
    }
}

/// Whether a session with `helper` takes a stream from the phone itself or
/// from a helper (`via_helper`).
fn from_sender(helper: &Helper, via_helper: bool) -> bool {
    match helper {
        Helper::None => !via_helper,
        Helper::Granted => false,
        Helper::Connected(_) => via_helper,
    }
}

/// Why a session stopped, in words, from the phone's `MediaStop`.
fn stop_detail(kind: v1::MediaKind, reason: v1::MediaStopReason) -> &'static str {
    match (kind, reason) {
        (_, v1::MediaStopReason::Denied) => "The phone said no",
        (Camera, v1::MediaStopReason::Off) => "The camera is off in the phone’s settings",
        (_, v1::MediaStopReason::Off) => "Screen mirroring is off in the phone’s settings",
        (Camera, v1::MediaStopReason::Failed) => "The phone couldn’t start its camera",
        (_, v1::MediaStopReason::Failed) => "The phone couldn’t record its screen",
        (_, v1::MediaStopReason::Background) => {
            "Tawam isn’t open on the phone. Open it there, then try again"
        }
        _ => "Stopped on the phone",
    }
}

/// Why a helper's session stopped, in words.
fn helper_detail(end: HelperEnd) -> &'static str {
    match end {
        HelperEnd::Stopped(reason) => stop_detail(Screen, reason),
        HelperEnd::Closed => "Stopped on the phone",
        HelperEnd::Lost => "The connection to the phone’s screen was lost",
        HelperEnd::Expired => "Mirroring stops after 4 hours. Start it again to go on",
        HelperEnd::Broken(_) => "The phone’s screen sent something it shouldn’t",
        HelperEnd::Ended => "Stopped",
    }
}

/// How long a helper session's end waits for a better reason to come first.
const HELPER_GRACE: Duration = Duration::from_secs(1);

/// Frames a second to ask for when the window can't show more.
const SLOWER_FPS: u32 = 60;

/// Tells a window that can't decode fast enough from one that was busy once.
#[derive(Default)]
struct SlowWindow {
    since: Option<Instant>,
    times: u32,
}

impl SlowWindow {
    /// Its queue backed up at `now`; true the third time in 10 seconds.
    fn backed_up(&mut self, now: Instant) -> bool {
        match self.since {
            Some(since) if now.duration_since(since) < Duration::from_secs(10) => self.times += 1,
            _ => (self.since, self.times) = (Some(now), 1),
        }
        self.times == 3
    }
}

/// The D-Bus name of a camera (`StartCamera`, `State.camera.facing`).
pub fn facing_name(facing: v1::CameraFacing) -> &'static str {
    match facing {
        v1::CameraFacing::Back => "back",
        v1::CameraFacing::Front => "front",
        v1::CameraFacing::Unspecified => "",
    }
}

pub fn parse_facing(name: &str) -> Result<v1::CameraFacing, DaemonError> {
    match name {
        "" => Ok(v1::CameraFacing::Unspecified),
        "back" => Ok(v1::CameraFacing::Back),
        "front" => Ok(v1::CameraFacing::Front),
        _ => Err(DaemonError::Failed(format!("no such camera: {name}"))),
    }
}

impl Daemon {
    /// At start: recordings cut off when `tawamd` last stopped are made
    /// playable, and the user told.
    pub(super) fn recover_recordings(&self) {
        let Some(dir) = self.receive_dir() else {
            return;
        };
        for (path, result) in recover_recordings(&dir) {
            let (icon, summary) = match result {
                Ok(0) => continue,
                Ok(frames) => {
                    self.log(format!("recovered a recording ({frames} frames)"));
                    ("video-x-generic", "A recording that was cut off was saved")
                }
                Err(e) => {
                    self.log(format!("couldn't recover a recording: {e}"));
                    (
                        "dialog-error",
                        "A recording that was cut off couldn't be saved",
                    )
                }
            };
            if let Some(notifier) = self.notifier.get() {
                let tag = self.next_tag.fetch_add(1, Ordering::Relaxed);
                notifier.show_local(
                    tag,
                    icon,
                    summary.to_string(),
                    path.display().to_string(),
                    Vec::new(),
                );
            }
        }
    }

    fn media(&self, kind: v1::MediaKind) -> &Mutex<Option<Session>> {
        match kind {
            Camera => &self.camera,
            _ => &self.mirror,
        }
    }

    /// The kind of session `id` is from `peer`, if it's one of ours.
    fn media_kind(&self, peer: DeviceId, id: &[u8]) -> Option<v1::MediaKind> {
        [Screen, Camera].into_iter().find(|&kind| {
            self.media(kind)
                .lock()
                .expect("lock")
                .as_ref()
                .is_some_and(|s| s.peer == peer && s.id == id)
        })
    }

    /// Opens the mirror window for phone `id` (it calls `StartMirror`).
    pub fn open_mirror(&self, id: &str) -> Result<(), DaemonError> {
        self.open_media_window("--mirror", id)
    }

    /// Opens the camera window for phone `id` (it calls `StartCamera`).
    pub fn open_camera(&self, id: &str) -> Result<(), DaemonError> {
        self.open_media_window("--camera", id)
    }

    /// Opens a small window for typing a link to send to phone `id` (the
    /// tray's "Send a link…"; it calls `SendLink`).
    pub fn open_send_link(&self, id: &str) -> Result<(), DaemonError> {
        self.open_media_window("--send-link", id)
    }

    /// Opens a small window for sending a number to call to phone `id` (the
    /// tray's "Call on phone…"; it calls `SendLink` with a tel: link).
    pub fn open_call(&self, id: &str) -> Result<(), DaemonError> {
        self.open_media_window("--call", id)
    }

    fn open_media_window(&self, flag: &str, id: &str) -> Result<(), DaemonError> {
        let peer = parse_id(id)?;
        self.check_phone(&peer)?;
        self.run_app(&[flag, id], None);
        Ok(())
    }

    /// Asks phone `id` to show its screen; returns the pipe its video comes
    /// out of. A session already running ends.
    pub fn start_mirror(self: &Arc<Self>, id: &str) -> Result<PipeEnd, DaemonError> {
        self.start_media(Screen, id, v1::CameraFacing::Unspecified)
    }

    /// Asks phone `id` to send its camera (`facing`, or the phone's choice);
    /// returns the pipe its video comes out of. A session already running
    /// ends.
    pub fn start_camera(
        self: &Arc<Self>,
        id: &str,
        facing: v1::CameraFacing,
    ) -> Result<PipeEnd, DaemonError> {
        self.start_media(Camera, id, facing)
    }

    fn start_media(
        self: &Arc<Self>,
        kind: v1::MediaKind,
        id: &str,
        facing: v1::CameraFacing,
    ) -> Result<PipeEnd, DaemonError> {
        let peer = parse_id(id)?;
        self.check_phone(&peer)?;
        if !self.connected.lock().expect("lock").contains(&peer) {
            return Err(DaemonError::Failed("the phone isn't connected".into()));
        }
        let cap = if kind == Camera {
            tawam_core::capabilities::WEBCAM
        } else {
            tawam_core::capabilities::MIRROR
        };
        if self.hub.refuses(&peer, cap) {
            return Err(DaemonError::Failed(
                if kind == Camera {
                    "the phone can't be used as a camera"
                } else {
                    "the phone can't share its screen"
                }
                .into(),
            ));
        }
        self.stop_media(kind);
        let (reader, writer) = new_pipe().map_err(|e| DaemonError::Failed(format!("pipe: {e}")))?;
        let session_id = media::new_session_id();
        let queue = Arc::new(FrameQueue::new(QUEUE_LIMIT));
        let recorder = Arc::new(Mutex::new(Recorder::default()));
        let sound = Arc::new(FrameQueue::new(SOUND_QUEUE_LIMIT));
        let sound_pipe = Arc::new(SoundPipe::default());
        let mut start = v1::MediaStart {
            session_id: session_id.clone(),
            ..Default::default()
        };
        start.set_kind(kind);
        if kind == Camera {
            start.max_size = media::CAMERA_MAX_SIZE;
            start.set_facing(facing);
        }
        if !self.hub.send(&peer, Body::MediaStart(start)) {
            return Err(DaemonError::Failed("the phone isn't connected".into()));
        }
        *self.media(kind).lock().expect("lock") = Some(Session {
            peer,
            id: session_id.clone(),
            info: Mirror {
                device: peer.to_hex(),
                state: "asking".into(),
                ..Default::default()
            },
            queue: queue.clone(),
            started: None,
            meter: Arc::default(),
            recorder: recorder.clone(),
            sound: sound.clone(),
            sound_pipe: sound_pipe.clone(),
            sound_started: false,
            helper: Helper::None,
        });
        if kind == Screen {
            self.spawn_sound_writer(sound, sound_pipe, session_id.clone(), recorder.clone());
        }
        self.spawn_pipe_writer(kind, writer, queue, session_id, recorder);
        self.log(format!("{} asked of {}", what(kind), peer.short()));
        self.changed();
        Ok(reader)
    }

    /// How the running screen session's video arrives; zeros without one.
    pub fn mirror_stats(&self) -> Reading {
        let mirror = self.mirror.lock().expect("lock");
        let Some(s) = mirror.as_ref().filter(|s| s.info.state == "running") else {
            return Reading::default();
        };
        s.meter.lock().expect("lock").read(Instant::now())
    }

    /// The pipe the running screen session's sound comes out of, as AAC with
    /// ADTS headers, from when the phone sends it until the session ends.
    /// Asking again replaces it.
    pub fn mirror_sound_pipe(&self) -> Result<PipeEnd, DaemonError> {
        let mirror = self.mirror.lock().expect("lock");
        let Some(s) = mirror
            .as_ref()
            .filter(|s| matches!(s.info.state.as_str(), "asking" | "running"))
        else {
            return Err(DaemonError::Failed("the screen isn't showing".into()));
        };
        let (reader, writer) = new_pipe().map_err(|e| DaemonError::Failed(format!("pipe: {e}")))?;
        *s.sound_pipe.lock().expect("lock") = Some(Box::new(writer));
        Ok(reader)
    }

    /// Ends screen mirroring, if it runs (the window's Stop, or it closed).
    pub fn stop_mirror(&self) {
        self.stop_media(Screen);
    }

    /// Ends the camera session, if one runs.
    pub fn stop_camera(&self) {
        self.stop_media(Camera);
    }

    fn stop_media(&self, kind: v1::MediaKind) {
        if let Some(peer) = self.end_media(kind, None, "Stopped") {
            self.send_media_stop(kind, peer, v1::MediaStopReason::User);
            self.log(format!("{} of {} stopped", what(kind), peer.short()));
        }
    }

    /// Starts saving the running mirror session to an MP4, named with
    /// `stamp` (the window's date and time), from the next keyframe.
    pub fn start_mirror_recording(&self, stamp: &str) -> Result<(), DaemonError> {
        if !valid_stamp(stamp) {
            return Err(DaemonError::Failed("not a date and time".into()));
        }
        let dir = self
            .receive_dir()
            .ok_or_else(|| DaemonError::Failed("no folder to save in".into()))?;
        let mut mirror = self.mirror.lock().expect("lock");
        let Some(s) = mirror.as_mut().filter(|s| s.info.state == "running") else {
            return Err(DaemonError::Failed("the screen isn't showing".into()));
        };
        s.recorder
            .lock()
            .expect("lock")
            .start(dir, format!("Tawam recording {stamp}"));
        s.info.recording = true;
        let (peer, session_id) = (s.peer, s.id.clone());
        drop(mirror);
        self.media_control(
            Screen,
            peer,
            &session_id,
            v1::MediaControl {
                request_keyframe: true,
                ..Default::default()
            },
        );
        self.log(format!("recording {}'s screen", peer.short()));
        self.changed();
        Ok(())
    }

    /// Stops saving the mirror session; the file, if anything went in.
    pub fn stop_mirror_recording(&self) -> Result<String, DaemonError> {
        let mut mirror = self.mirror.lock().expect("lock");
        let Some(s) = mirror.as_mut() else {
            return Ok(String::new());
        };
        s.info.recording = false;
        let recorder = s.recorder.clone();
        drop(mirror);
        self.changed();
        let path = recorder
            .lock()
            .expect("lock")
            .stop()
            .map_err(|e| DaemonError::Failed(format!("saving the recording: {e}")))?;
        Ok(path.map(|p| p.display().to_string()).unwrap_or_default())
    }

    /// Asks the phone to switch to camera `facing`, while a camera session
    /// runs.
    pub fn camera_facing(&self, facing: v1::CameraFacing) {
        let camera = self.camera.lock().expect("lock");
        let Some(s) = camera.as_ref().filter(|s| s.info.state == "running") else {
            return;
        };
        let mut control = v1::MediaControl {
            session_id: s.id.clone(),
            ..Default::default()
        };
        control.set_facing(facing);
        self.hub.send(&s.peer, Body::MediaControl(control));
    }

    /// `MediaControl` for session `session_id` of `peer`: to its helper if it
    /// has one, else to the phone.
    fn media_control(
        &self,
        kind: v1::MediaKind,
        peer: DeviceId,
        session_id: &[u8],
        control: v1::MediaControl,
    ) {
        let control = v1::MediaControl {
            session_id: session_id.to_vec(),
            ..control
        };
        let helper = match self.media(kind).lock().expect("lock").as_ref() {
            Some(s) if s.peer == peer && s.id == session_id => match &s.helper {
                Helper::Connected(controls) => Some(controls.clone()),
                // Its frames come only from the helper.
                Helper::Granted => return,
                Helper::None => None,
            },
            _ => None,
        };
        match helper {
            Some(controls) => {
                controls.control(control);
            }
            None => {
                self.hub.send(&peer, Body::MediaControl(control));
            }
        }
    }

    /// The screen session, for the mirror window.
    pub(super) fn mirror_info(&self) -> Mirror {
        self.media_info(Screen)
    }

    /// The camera session, for the camera window.
    pub(super) fn camera_info(&self) -> Mirror {
        self.media_info(Camera)
    }

    fn media_info(&self, kind: v1::MediaKind) -> Mirror {
        self.media(kind)
            .lock()
            .expect("lock")
            .as_ref()
            .map(|s| s.info.clone())
            .unwrap_or_default()
    }

    /// Input for the phone; dropped unless the screen session runs and the
    /// phone takes it.
    pub fn mirror_input(&self, event: v1::media_input::Event) {
        let mirror = self.mirror.lock().expect("lock");
        let Some(s) = mirror
            .as_ref()
            .filter(|s| s.info.state == "running" && s.info.control == "ready")
        else {
            return;
        };
        self.hub.send(
            &s.peer,
            Body::MediaInput(v1::MediaInput {
                session_id: s.id.clone(),
                event: Some(event),
            }),
        );
    }

    pub(super) fn mirror_message(self: &Arc<Self>, peer: DeviceId, body: &Body) {
        if let Body::MediaInfo(info) = body {
            return self.media_info_from(peer, info);
        }
        if let Body::MediaHelper(helper) = body {
            return self.helper_offered(peer, helper);
        }
        let Body::MediaStop(stop) = body else {
            return;
        };
        let Some(kind) = self.media_kind(peer, &stop.session_id) else {
            return;
        };
        let detail = stop_detail(kind, stop.reason());
        if self
            .end_media(kind, Some((peer, &stop.session_id)), detail)
            .is_some()
        {
            self.log(format!("{} of {}: {detail}", what(kind), peer.short()));
        }
    }

    fn media_info_from(&self, peer: DeviceId, info: &v1::MediaInfo) {
        let Some(kind) = self.media_kind(peer, &info.session_id) else {
            return;
        };
        let control = match info.control() {
            v1::InputControl::Unspecified => "",
            v1::InputControl::Off => "off",
            v1::InputControl::NotEnabled => "not-enabled",
            v1::InputControl::Ready => "ready",
        };
        let mut new = self.media_info(kind);
        new.control = control.into();
        new.dimmed = info.dimmed;
        new.facing = facing_name(info.facing()).into();
        new.can_switch = info.can_switch;
        new.rotation = info.rotation % 360 / 90 * 90;
        new.sound = match info.sound() {
            v1::MediaSound::Unspecified => "",
            v1::MediaSound::Off => "off",
            v1::MediaSound::NotAllowed => "not-allowed",
            v1::MediaSound::Unsupported => "unsupported",
            v1::MediaSound::Failed => "failed",
            v1::MediaSound::On => "on",
        }
        .into();
        let mut slot = self.media(kind).lock().expect("lock");
        if slot
            .as_ref()
            .is_some_and(|s| !matches!(s.helper, Helper::None))
        {
            // Nothing can act on input there.
            new.control = String::new();
            new.dimmed = false;
        }
        let Some(s) = slot
            .as_mut()
            .filter(|s| s.peer == peer && s.id == info.session_id && s.info != new)
        else {
            return;
        };
        let control_changed = s.info.control != new.control;
        s.info = new;
        drop(slot);
        self.changed();
        if kind != Screen || !control_changed {
            return;
        }
        self.log(format!(
            "control of {}'s screen: {}",
            peer.short(),
            if control.is_empty() {
                "not offered"
            } else {
                control
            }
        ));
    }

    /// A media stream from `peer`: a session's video, if it's one asked for.
    pub(super) fn mirror_stream(
        self: &Arc<Self>,
        peer: DeviceId,
        header: v1::MediaHeader,
        stream: media::RecvStream,
    ) {
        self.media_stream(peer, header, stream, false);
    }

    /// The same, from the phone itself or from its helper (`via_helper`):
    /// a session with a helper takes streams only from it.
    fn media_stream(
        self: &Arc<Self>,
        peer: DeviceId,
        header: v1::MediaHeader,
        stream: media::RecvStream,
        via_helper: bool,
    ) {
        let kind = header.kind();
        if kind == ScreenSound {
            return self.sound_stream(peer, header, stream, via_helper);
        }
        if !matches!(kind, Screen | Camera) {
            return media::refuse(stream);
        }
        let (queue, meter) = {
            let mut slot = self.media(kind).lock().expect("lock");
            match slot.as_mut() {
                Some(s)
                    if s.peer == peer
                        && s.id == header.session_id
                        && s.info.state == "asking"
                        && from_sender(&s.helper, via_helper)
                        && media::supported(&header) =>
                {
                    s.info.state = "running".into();
                    s.info.width = header.width;
                    s.info.height = header.height;
                    s.started = Some(Instant::now());
                    (s.queue.clone(), s.meter.clone())
                }
                _ => return media::refuse(stream),
            }
        };
        self.log(format!(
            "{} of {} started ({}×{})",
            what(kind),
            peer.short(),
            header.width,
            header.height
        ));
        self.changed();
        let daemon = self.clone();
        let id = header.session_id;
        tokio::spawn(async move {
            let control =
                |control: v1::MediaControl| daemon.media_control(kind, peer, &id, control);
            let mut slow = SlowWindow::default();
            let want_keyframe = || {
                // Frames that came in time and still backed up: it's the
                // window that can't keep up, not the network.
                let reading = meter.lock().expect("lock").read(Instant::now());
                let too_slow = kind == Screen
                    && reading.fps > SLOWER_FPS
                    && reading.late_ms < 40
                    && slow.backed_up(Instant::now());
                if too_slow {
                    daemon.log("the window can't keep up: asking for fewer frames");
                }
                control(v1::MediaControl {
                    request_keyframe: true,
                    max_fps: if too_slow { SLOWER_FPS } else { 0 },
                    ..Default::default()
                });
            };
            let arrived = |packet: &v1::MediaPacket| {
                if packet.config {
                    return;
                }
                let report = meter.lock().expect("lock").frame(
                    packet.pts_us,
                    packet.data.len(),
                    Instant::now(),
                );
                if report.is_some() {
                    control(v1::MediaControl {
                        late_ms: report,
                        ..Default::default()
                    });
                }
            };
            let result = media::receive(stream, &queue, want_keyframe, arrived).await;
            let detail = match result {
                Ok(()) => "Stopped on the phone",
                Err(_) => "The connection to the phone was lost",
            };
            if !via_helper {
                daemon.end_media(kind, Some((peer, &id)), detail);
                return;
            }
            // The helper's connection ending says better why; this is for a
            // helper that ends its stream and stays.
            tokio::time::sleep(HELPER_GRACE).await;
            if daemon.end_media(kind, Some((peer, &id)), detail).is_some() {
                daemon.send_media_stop(kind, peer, v1::MediaStopReason::User);
            }
        });
    }

    /// A screen session's sound. It ending doesn't end the session.
    fn sound_stream(
        self: &Arc<Self>,
        peer: DeviceId,
        header: v1::MediaHeader,
        stream: media::RecvStream,
        via_helper: bool,
    ) {
        let queue = {
            let mut mirror = self.mirror.lock().expect("lock");
            match mirror.as_mut() {
                Some(s)
                    if s.peer == peer
                        && s.id == header.session_id
                        && !s.sound_started
                        && matches!(s.info.state.as_str(), "asking" | "running")
                        && from_sender(&s.helper, via_helper)
                        && media::supported(&header) =>
                {
                    s.sound_started = true;
                    s.sound.clone()
                }
                _ => return media::refuse(stream),
            }
        };
        self.log(format!("sound of {} started", peer.short()));
        tokio::spawn(async move {
            let _ = media::receive(stream, &queue, || {}, |_| {}).await;
        });
    }

    /// `peer` disconnected: its sessions are over, but for a screen its
    /// helper sends (or is about to: it has the time its grant gives).
    pub(super) fn mirror_disconnected(&self, peer: DeviceId) {
        for kind in [Screen, Camera] {
            let (running, helped) = match self.media(kind).lock().expect("lock").as_ref() {
                Some(s)
                    if s.peer == peer && matches!(s.info.state.as_str(), "asking" | "running") =>
                {
                    (true, !matches!(s.helper, Helper::None))
                }
                _ => (false, false),
            };
            if helped {
                self.log(format!("{}'s screen goes on without it", peer.short()));
            } else if running {
                self.end_media(kind, None, "The phone disconnected");
            }
        }
    }

    /// `peer` was unpaired: its sessions are over, helper or not.
    pub(super) fn mirror_unpaired(&self, peer: DeviceId) {
        for kind in [Screen, Camera] {
            let ours = matches!(self.media(kind).lock().expect("lock").as_ref(),
                Some(s) if s.peer == peer);
            if ours {
                self.end_media(kind, None, "Unpaired");
            }
        }
    }

    /// The phone's `MediaHelper`: its helper will send the screen session it
    /// names. Granted only for the screen session waiting for its video.
    fn helper_offered(self: &Arc<Self>, peer: DeviceId, offer: &v1::MediaHelper) {
        let waiting = matches!(self.mirror.lock().expect("lock").as_ref(),
            Some(s) if s.peer == peer
                && s.id == offer.session_id
                && s.info.state == "asking"
                && matches!(s.helper, Helper::None));
        if !waiting {
            self.log(format!(
                "{} offered a screen helper for no screen waiting: ignored",
                peer.short()
            ));
            return;
        }
        let id = offer.session_id.clone();
        let ttl = match self.hub.grant_helper(&peer, offer) {
            Ok(ttl) => ttl,
            Err(e) => {
                self.log(format!("{}'s screen helper refused: {e}", peer.short()));
                if self
                    .end_media(
                        Screen,
                        Some((peer, &id)),
                        "The phone’s screen couldn’t connect",
                    )
                    .is_some()
                {
                    self.send_media_stop(Screen, peer, v1::MediaStopReason::Failed);
                }
                return;
            }
        };
        if let Some(s) = self.mirror.lock().expect("lock").as_mut()
            && s.peer == peer
            && s.id == id
        {
            s.helper = Helper::Granted;
        }
        self.log(format!(
            "{}'s screen will come from a helper, within {} s",
            peer.short(),
            ttl.as_secs()
        ));
        let daemon = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(ttl).await;
            let Some(daemon) = daemon.upgrade() else {
                return;
            };
            let late = matches!(daemon.mirror.lock().expect("lock").as_ref(),
                Some(s) if s.id == id && matches!(s.helper, Helper::Granted));
            if late
                && daemon
                    .end_media(
                        Screen,
                        Some((peer, &id)),
                        "The phone’s screen didn’t connect in time",
                    )
                    .is_some()
            {
                daemon.send_media_stop(Screen, peer, v1::MediaStopReason::Failed);
                daemon.log(format!("{}'s screen helper didn't connect", peer.short()));
            }
        });
    }

    /// A helper connected on its grant: it sends the screen session.
    pub(super) fn mirror_helper(self: &Arc<Self>, helper: HelperConnection) {
        let (peer, id) = (helper.owner(), helper.session_id().to_vec());
        let events = {
            let mut mirror = self.mirror.lock().expect("lock");
            match mirror.as_mut() {
                Some(s)
                    if s.peer == peer
                        && s.id == id
                        && s.info.state == "asking"
                        && matches!(s.helper, Helper::Granted) =>
                {
                    let (controls, events) = helper.start();
                    s.helper = Helper::Connected(controls);
                    events
                }
                // Dropping it closes it.
                _ => {
                    self.hub.desktop().end_media_session(&peer, &id);
                    return;
                }
            }
        };
        self.log(format!("{}'s screen helper connected", peer.short()));
        let daemon = self.clone();
        tokio::spawn(async move {
            let mut events = events;
            while let Some(event) = events.recv().await {
                match event {
                    HelperEvent::Info(info) => daemon.media_info_from(peer, &info),
                    HelperEvent::Video(header, stream) => {
                        daemon.media_stream(peer, header, stream, true);
                    }
                    HelperEvent::Sound(header, stream) => {
                        daemon.sound_stream(peer, header, stream, true);
                    }
                    HelperEvent::Ended(end) => {
                        daemon.hub.desktop().end_media_session(&peer, &id);
                        if end == HelperEnd::Ended {
                            // Ended here (unpaired, say): that says why.
                            tokio::time::sleep(HELPER_GRACE).await;
                        }
                        let detail = helper_detail(end);
                        if daemon
                            .end_media(Screen, Some((peer, &id)), detail)
                            .is_some()
                        {
                            // The phone's app may not know its helper stopped.
                            daemon.send_media_stop(Screen, peer, v1::MediaStopReason::User);
                            daemon.log(match end {
                                HelperEnd::Broken(why) => {
                                    format!("{}'s screen helper cut off: {why}", peer.short())
                                }
                                _ => format!("screen mirroring of {}: {detail}", peer.short()),
                            });
                        }
                        return;
                    }
                }
            }
        });
    }

    /// Ends the session of `kind` (only session `which`, if given), keeping
    /// why for the window. The peer, if it was running.
    fn end_media(
        &self,
        kind: v1::MediaKind,
        which: Option<(DeviceId, &[u8])>,
        detail: &str,
    ) -> Option<DeviceId> {
        let mut slot = self.media(kind).lock().expect("lock");
        let s = slot.as_mut()?;
        if which.is_some_and(|(peer, id)| s.peer != peer || s.id != id)
            || !matches!(s.info.state.as_str(), "asking" | "running")
        {
            return None;
        }
        s.info.state = "stopped".into();
        s.info.detail = detail.into();
        s.queue.close();
        s.sound.close();
        s.info.recording = false;
        match std::mem::take(&mut s.helper) {
            // It's told why and hangs up; its task then ends the grant.
            Helper::Connected(controls) => controls.stop(v1::MediaStopReason::User),
            _ => self.hub.desktop().end_media_session(&s.peer, &s.id),
        }
        let peer = s.peer;
        let stats = s.queue.stats();
        let started = s.started;
        let recorder = s.recorder.clone();
        drop(slot);
        self.finish_recording(&recorder);
        if let Some(started) = started {
            let seconds = started.elapsed().as_secs_f64();
            self.log(format!(
                "{} of {}: {} frames in {seconds:.0} s ({:.1} a second), {} dropped",
                what(kind),
                peer.short(),
                stats.frames,
                stats.frames as f64 / seconds.max(1.0),
                stats.dropped
            ));
        }
        self.changed();
        Some(peer)
    }

    /// The session ended with a recording going: keep it, and say where.
    fn finish_recording(&self, recorder: &Mutex<Recorder>) {
        let (icon, summary, body) = match recorder.lock().expect("lock").stop() {
            Ok(Some(path)) => (
                "video-x-generic",
                "Recording saved".to_string(),
                path.display().to_string(),
            ),
            Ok(None) => return,
            Err(e) => (
                "dialog-error",
                "The recording couldn't be saved".to_string(),
                e.to_string(),
            ),
        };
        if let Some(notifier) = self.notifier.get() {
            let tag = self.next_tag.fetch_add(1, Ordering::Relaxed);
            notifier.show_local(tag, icon, summary, body, Vec::new());
        }
    }

    fn send_media_stop(&self, kind: v1::MediaKind, peer: DeviceId, reason: v1::MediaStopReason) {
        let Some(id) = self
            .media(kind)
            .lock()
            .expect("lock")
            .as_ref()
            .map(|s| s.id.clone())
        else {
            return;
        };
        let mut stop = v1::MediaStop {
            session_id: id,
            ..Default::default()
        };
        stop.set_reason(reason);
        self.hub.send(&peer, Body::MediaStop(stop));
    }

    fn check_phone(&self, peer: &DeviceId) -> Result<(), DaemonError> {
        if self.hub.desktop().is_confirmed(peer) {
            Ok(())
        } else {
            Err(DaemonError::Failed("no such phone".into()))
        }
    }

    /// Saving failed (the disk is full, say): the window stops showing it.
    fn mirror_recording_failed(&self, session_id: &[u8]) {
        let mut mirror = self.mirror.lock().expect("lock");
        if let Some(s) = mirror.as_mut().filter(|s| s.id == session_id) {
            s.info.recording = false;
            drop(mirror);
            self.changed();
        }
    }

    /// Saves the sound's frames and writes them into the window's pipe, once it
    /// has one, on a thread of its own, until the session ends. The window
    /// closing the pipe (it can't play them) doesn't stop the recording.
    fn spawn_sound_writer(
        self: &Arc<Self>,
        queue: Arc<FrameQueue>,
        pipe: Arc<SoundPipe>,
        session_id: Vec<u8>,
        recorder: Arc<Mutex<Recorder>>,
    ) {
        let daemon = Arc::downgrade(self);
        let runtime = tokio::runtime::Handle::current();
        std::thread::Builder::new()
            .name("sound-pipe".into())
            .spawn(move || {
                let mut config = None;
                while let Some(packet) = runtime.block_on(queue.pop()) {
                    let saved = recorder.lock().expect("lock").push_sound(&packet);
                    if let Err(e) = saved {
                        let _ = recorder.lock().expect("lock").stop();
                        if let Some(daemon) = daemon.upgrade() {
                            daemon.log(format!("recording stopped: {e}"));
                            daemon.mirror_recording_failed(&session_id);
                        }
                    }
                    if packet.config {
                        config = SoundConfig::parse(&packet.data).or(config);
                        continue;
                    }
                    let Some(header) = config
                        .as_ref()
                        .and_then(|c: &SoundConfig| c.adts_header(packet.data.len()))
                    else {
                        continue;
                    };
                    let mut pipe = pipe.lock().expect("lock");
                    if let Some(writer) = pipe.as_mut() {
                        // One write: on Windows, each comes out of one read.
                        let frame = [&header[..], &packet.data].concat();
                        if writer.write_all(&frame).is_err() {
                            *pipe = None;
                        }
                    }
                }
                // The window's read ends.
                *pipe.lock().expect("lock") = None;
            })
            .expect("spawn sound pipe thread");
    }

    /// Writes the session's frames into the window's pipe on a thread of its
    /// own, until the session ends or the window closes the pipe.
    fn spawn_pipe_writer(
        self: &Arc<Self>,
        kind: v1::MediaKind,
        mut writer: impl Write + Send + 'static,
        queue: Arc<FrameQueue>,
        session_id: Vec<u8>,
        recorder: Arc<Mutex<Recorder>>,
    ) {
        let daemon = Arc::downgrade(self);
        let runtime = tokio::runtime::Handle::current();
        std::thread::Builder::new()
            .name("media-pipe".into())
            .spawn(move || {
                while let Some(packet) = runtime.block_on(queue.pop()) {
                    let saved = recorder.lock().expect("lock").push(&packet);
                    if let Err(e) = saved {
                        let _ = recorder.lock().expect("lock").stop();
                        if let Some(daemon) = daemon.upgrade() {
                            daemon.log(format!("recording stopped: {e}"));
                            daemon.mirror_recording_failed(&session_id);
                        }
                    }
                    let end = if packet.config { &[] } else { FRAME_END };
                    if writer
                        .write_all(&packet.data)
                        .and_then(|()| writer.write_all(end))
                        .is_err()
                    {
                        // The window closed.
                        if let Some(daemon) = daemon.upgrade() {
                            let peer = daemon
                                .media(kind)
                                .lock()
                                .expect("lock")
                                .as_ref()
                                .filter(|s| s.id == session_id)
                                .map(|s| s.peer);
                            if let Some(peer) = peer {
                                daemon.send_media_stop(kind, peer, v1::MediaStopReason::User);
                                daemon.end_media(kind, Some((peer, &session_id)), "Stopped");
                                daemon.log(format!(
                                    "{} of {} stopped (window closed)",
                                    what(kind),
                                    peer.short()
                                ));
                            }
                        }
                        return;
                    }
                }
            })
            .expect("spawn media pipe thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_slow_when_it_backs_up_again_and_again() {
        let mut slow = SlowWindow::default();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        // Now and then is nothing.
        assert!((0..10).all(|i| !slow.backed_up(at(i * 11))));
        assert!(!slow.backed_up(at(200)));
        assert!(!slow.backed_up(at(201)));
        assert!(slow.backed_up(at(202)));
        // Asked once.
        assert!(!slow.backed_up(at(203)));
    }

    const CONFIG: &[u8] = &[
        0, 0, 0, 1, 0x67, 0x42, 0, 0x1f, 0xaa, 0, 0, 0, 1, 0x68, 0xce,
    ];

    fn config(width: u32) -> v1::MediaPacket {
        v1::MediaPacket {
            config: true,
            data: CONFIG.to_vec(),
            width,
            height: 640,
            ..Default::default()
        }
    }

    fn frame(keyframe: bool, pts_us: i64) -> v1::MediaPacket {
        v1::MediaPacket {
            keyframe,
            pts_us,
            data: vec![0, 0, 1, if keyframe { 0x65 } else { 0x41 }, 1, 2],
            ..Default::default()
        }
    }

    #[test]
    fn records_from_a_keyframe_and_splits_when_the_picture_turns() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = Recorder::default();
        recorder.push(&config(320)).unwrap();
        recorder.push(&frame(true, 0)).unwrap();
        recorder.start(dir.path().into(), "clip".into());
        // Nothing to start from yet.
        recorder.push(&frame(false, 1_000)).unwrap();
        assert!(!dir.path().join("clip.mp4").exists());
        recorder.push(&frame(true, 2_000)).unwrap();
        recorder.push(&frame(false, 3_000)).unwrap();
        assert!(dir.path().join("clip.mp4").exists());
        // The same parameters again change nothing.
        recorder.push(&config(320)).unwrap();
        recorder.push(&frame(false, 4_000)).unwrap();
        assert!(!dir.path().join("clip part 2.mp4").exists());
        recorder.push(&config(640)).unwrap();
        recorder.push(&frame(true, 5_000)).unwrap();
        assert!(dir.path().join("clip part 2.mp4").exists());
        assert!(dir.path().join(".clip part 2.mp4.index").exists());
        let first = recorder.stop().unwrap();
        assert_eq!(first, Some(dir.path().join("clip.mp4")));
        // Finished: no journals left.
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left.len(), 2, "{left:?}");
        // Stopped: nothing more goes in, and it's said only once.
        recorder.push(&frame(true, 6_000)).unwrap();
        assert_eq!(recorder.stop().unwrap(), None);
    }

    #[test]
    fn a_recording_cut_off_is_saved_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = Recorder::default();
        recorder.push(&config(320)).unwrap();
        recorder.start(dir.path().into(), "clip".into());
        for i in 0..10 {
            recorder.push(&frame(i % 5 == 0, i * 33_000)).unwrap();
        }
        // `tawamd` dies: never stopped, so no index.
        drop(recorder);
        let path = dir.path().join("clip.mp4");
        let moov = |path: &Path| {
            std::fs::read(path)
                .unwrap()
                .windows(4)
                .any(|w| w == b"moov")
        };
        assert!(!moov(&path));
        // Another that died before its first frame reached the disk.
        std::fs::write(dir.path().join("empty.mp4"), b"").unwrap();
        std::fs::write(dir.path().join(".empty.mp4.index"), b"").unwrap();
        // Not a journal of ours: left alone.
        std::fs::write(dir.path().join(".notes.index"), b"x").unwrap();

        let done = recover_recordings(dir.path());
        let saved: Vec<_> = done
            .iter()
            .filter_map(|(p, r)| r.as_ref().ok().filter(|n| **n > 0).map(|n| (p.clone(), *n)))
            .collect();
        assert_eq!(saved, [(path.clone(), 10)]);
        assert!(moov(&path));
        assert!(!dir.path().join(".clip.mp4.index").exists());
        assert!(!dir.path().join(".empty.mp4.index").exists());
        assert!(!dir.path().join("empty.mp4").exists());
        assert!(dir.path().join(".notes.index").exists());
        assert!(recover_recordings(dir.path()).is_empty());
    }

    #[test]
    fn journals_name_only_recordings_in_their_folder() {
        let dir = Path::new("/r");
        assert_eq!(
            recording_for(dir, ".Tawam recording 1.mp4.index"),
            Some(dir.join("Tawam recording 1.mp4"))
        );
        for name in [
            "clip.mp4.index",
            ".clip.mp4",
            ".clip.mkv.index",
            ".a/b.mp4.index",
        ] {
            assert_eq!(recording_for(dir, name), None, "{name}");
        }
        assert_eq!(
            journal_for(&dir.join("clip.mp4")),
            dir.join(".clip.mp4.index")
        );
    }

    #[test]
    fn never_writes_over_a_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("clip.mp4"), b"mine").unwrap();
        let mut recorder = Recorder::default();
        recorder.push(&config(320)).unwrap();
        recorder.start(dir.path().into(), "clip".into());
        assert!(recorder.push(&frame(true, 0)).is_err());
        assert_eq!(std::fs::read(dir.path().join("clip.mp4")).unwrap(), b"mine");
    }

    fn sound_packet(pts_us: i64) -> v1::MediaPacket {
        v1::MediaPacket {
            keyframe: true,
            pts_us,
            data: vec![1, 2, 3],
            ..Default::default()
        }
    }

    #[test]
    fn sound_goes_in_the_part_that_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = Recorder::default();
        let sound_config = v1::MediaPacket {
            config: true,
            data: vec![0x11, 0x90],
            ..Default::default()
        };
        recorder.push(&config(320)).unwrap();
        // Before anything is open, and before its config: nothing, no error.
        recorder.push_sound(&sound_packet(0)).unwrap();
        recorder.push_sound(&sound_config).unwrap();
        recorder.push_sound(&sound_packet(1)).unwrap();
        recorder.start(dir.path().into(), "clip".into());
        recorder.push(&frame(true, 1_000)).unwrap();
        recorder.push_sound(&sound_packet(21_000)).unwrap();
        // A broken config doesn't lose the one it has.
        let broken = v1::MediaPacket {
            config: true,
            data: vec![0],
            ..Default::default()
        };
        recorder.push_sound(&broken).unwrap();
        assert!(recorder.sound.is_some());
        recorder.push_sound(&sound_packet(42_000)).unwrap();
        recorder.stop().unwrap();
        let file = std::fs::read(dir.path().join("clip.mp4")).unwrap();
        assert!(file.windows(4).any(|w| w == b"mp4a"));
    }

    #[test]
    fn stamps_stay_in_the_folder() {
        assert!(valid_stamp("2026-11-02 05.35.12"));
        for bad in ["", "../x", "a/b", "a\\b", "..", ".1", "x"] {
            assert!(!valid_stamp(bad), "{bad}");
        }
    }
}
