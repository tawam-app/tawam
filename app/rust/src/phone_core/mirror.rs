//! Screen mirroring, the phone's side (docs/mirroring.md): the desktop asks
//! with `MediaStart`; Android asks the user (MediaProjection) and encodes the
//! screen; the core sends the encoded frames on a media stream. With control
//! on, the desktop's input goes to Android's accessibility service for Tawam,
//! which taps and types. What's playing goes on a media stream of its own.

#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use tawam_core::identity::DeviceId;
use tawam_core::media::{self, FrameQueue, Pushed, RateControl, QUEUE_LIMIT, SOUND_QUEUE_LIMIT};
use tawam_core::protocol::{v1, Body};
use tawam_core::settings::Settings;
use tokio::sync::watch;

use super::{send_to, CurrentLink, Links, PhoneCore, Source, MAX_COMMANDS};

/// What the core asks of the Android side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorCommand {
    /// A desktop asks to show the screen: ask the user (MediaProjection),
    /// then call [`PhoneCore::mirror_started`]. If it's capturing already,
    /// just call that again: the new session takes over.
    Ask {
        desktop_id: String,
        /// Its name, to show.
        desktop: String,
        /// The longest side to encode at, in pixels.
        max_size: u32,
    },
    /// Stop capturing.
    Stop,
}

/// What [`PhoneCore::mirror_frame`] says to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameAnswer {
    Sent = 0,
    /// Make the next frame a keyframe (the desktop missed some).
    Keyframe = 1,
    /// The session is over: stop capturing.
    Stop = 2,
    /// Go on at 60 frames a second at most: the desktop can't keep up.
    Slower = 3,
}

/// A video session's bitrate, following the desktop's reports.
#[derive(Default)]
pub(super) struct Rate {
    control: Mutex<RateControl>,
    /// A percentage for the encoder to take up, or 0.
    pending: AtomicU32,
}

impl Rate {
    /// The desktop's report; the new percentage if it changed.
    pub(super) fn report(&self, late_ms: u32) -> Option<u32> {
        let percent = self
            .control
            .lock()
            .expect("lock")
            .report(late_ms, std::time::Instant::now())?;
        self.pending.store(percent, Ordering::Relaxed);
        Some(percent)
    }

    /// The bitrate the encoder should change to, in percent of its full one;
    /// 0 to leave it.
    pub(super) fn take(&self) -> u32 {
        self.pending.swap(0, Ordering::Relaxed)
    }
}

/// Input from the desktop for the accessibility service; x and y are
/// fractions (0..1) of the screen.
#[derive(Clone, Debug, PartialEq)]
pub enum MirrorInput {
    Pointer {
        action: v1::PointerAction,
        x: f32,
        y: f32,
    },
    Scroll {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
    Button(v1::InputButton),
    Text(String),
    Key(v1::InputKey),
    /// The backlight to its lowest, or back.
    Dim(bool),
}

/// Commands for the Android side, oldest first; [`MIRROR_WAKE`] is bumped.
static MIRROR_COMMANDS: Mutex<VecDeque<MirrorCommand>> = Mutex::new(VecDeque::new());
/// Input, oldest first; bumps [`MIRROR_WAKE`] too.
static MIRROR_INPUT: Mutex<VecDeque<MirrorInput>> = Mutex::new(VecDeque::new());
static MIRROR_WAKE: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);
/// Android's accessibility service for Tawam is running.
static CONTROL_SERVICE: AtomicBool = AtomicBool::new(false);
/// The service has the backlight at its lowest.
static DIMMED: AtomicBool = AtomicBool::new(false);

/// At most this much input waits for Android (a stalled listener drops the
/// oldest).
const MAX_INPUT: usize = 512;

pub fn subscribe_mirror() -> watch::Receiver<u64> {
    MIRROR_WAKE.subscribe()
}

pub fn take_mirror_commands() -> Vec<MirrorCommand> {
    MIRROR_COMMANDS.lock().expect("lock").drain(..).collect()
}

pub fn take_mirror_input() -> Vec<MirrorInput> {
    MIRROR_INPUT.lock().expect("lock").drain(..).collect()
}

/// Android's accessibility service for Tawam started (`true`) or stopped.
pub fn set_control_service(running: bool) {
    CONTROL_SERVICE.store(running, Ordering::SeqCst);
    if let Ok(core) = super::get() {
        core.mirror_send_control(&core.lock_links());
    }
}

/// The service dimmed the backlight (`true`) or turned it back (the desktop
/// asked, the phone's user tapped Brighten, or the session ended).
pub fn set_dimmed(dimmed: bool) {
    DIMMED.store(dimmed, Ordering::SeqCst);
    if let Ok(core) = super::get() {
        core.mirror_send_control(&core.lock_links());
    }
}

fn input(input: MirrorInput) {
    let mut queue = MIRROR_INPUT.lock().expect("lock");
    if queue.len() >= MAX_INPUT {
        queue.pop_front();
    }
    queue.push_back(input);
    drop(queue);
    MIRROR_WAKE.send_modify(|n| *n += 1);
}

fn command(command: MirrorCommand) {
    let mut queue = MIRROR_COMMANDS.lock().expect("lock");
    if queue.len() >= MAX_COMMANDS {
        queue.pop_front();
    }
    queue.push_back(command);
    drop(queue);
    wake();
}

/// Wakes the Android listener for mirroring and camera commands and input.
pub(super) fn wake() {
    MIRROR_WAKE.send_modify(|n| *n += 1);
}

/// Queues one encoded unit from an Android encoder (Annex B) for a media
/// stream, with `MediaCodec.BufferInfo`'s time, whether it's a keyframe or
/// the codec config, and the picture's size; says what the encoder does next.
pub(super) fn push_frame(
    queue: &FrameQueue,
    want_key: &AtomicBool,
    data: &[u8],
    pts_us: i64,
    keyframe: bool,
    config: bool,
    size: (u32, u32),
) -> FrameAnswer {
    let mut packet = v1::MediaPacket {
        pts_us,
        keyframe,
        config,
        data: data.to_vec(),
        ..Default::default()
    };
    if config {
        (packet.width, packet.height) = size;
    }
    if data.len() > media::MAX_PACKET_DATA {
        // Can't be sent; a smaller keyframe will do.
        return FrameAnswer::Keyframe;
    }
    match queue.push(packet) {
        Pushed::Closed => FrameAnswer::Stop,
        Pushed::WantKeyframe => FrameAnswer::Keyframe,
        Pushed::Queued | Pushed::Dropped => {
            if want_key.swap(false, Ordering::Relaxed) {
                FrameAnswer::Keyframe
            } else {
                FrameAnswer::Sent
            }
        }
    }
}

/// The one session there can be.
pub(super) struct MirrorSession {
    /// The desktop that asked: only it is sent to and listened to.
    desktop: DeviceId,
    id: Vec<u8>,
    max_size: u32,
    /// Frames for the stream; `None` until Android started capturing.
    queue: Option<Arc<FrameQueue>>,
    /// The desktop asked for a keyframe.
    want_key: Arc<AtomicBool>,
    rate: Arc<Rate>,
    /// The desktop asked for fewer frames.
    slower: Arc<AtomicBool>,
    /// What the desktop was last told about control, dimming and sound, once
    /// the video started.
    control_sent: Option<(v1::InputControl, bool, v1::MediaSound)>,
    /// The sound's frames, once Android captures it.
    sound_queue: Option<Arc<FrameQueue>>,
    /// Whether the sound is coming, once Android says.
    sound: v1::MediaSound,
}

impl MirrorSession {
    fn close(&self) {
        for queue in [&self.queue, &self.sound_queue].into_iter().flatten() {
            queue.close();
        }
    }
}

impl PhoneCore {
    /// A media message the link `from` delivered.
    pub(super) fn mirror_message(&'static self, links: &Links, from: Source, body: &Body) {
        let desktop = from.desktop;
        if self.camera_message(links, desktop, body)
            || (self.helper_screen && self.screen_message(links, desktop, body))
        {
            return;
        }
        match body {
            Body::MediaStart(start) => self.mirror_asked(links, desktop, start),
            Body::MediaStop(stop) => {
                let ours = self
                    .mirror_of(desktop)
                    .is_some_and(|id| id == stop.session_id);
                if ours && self.end_mirror(&stop.session_id).is_some() {
                    self.log("screen mirroring stopped on the desktop");
                    command(MirrorCommand::Stop);
                }
            }
            Body::MediaControl(control) => {
                let mirror = self.mirror.lock().expect("lock");
                let Some(s) = mirror
                    .as_ref()
                    .filter(|s| s.desktop == desktop && s.id == control.session_id)
                else {
                    return;
                };
                if control.request_keyframe {
                    s.want_key.store(true, Ordering::Relaxed);
                }
                if (1..=60).contains(&control.max_fps) {
                    s.slower.store(true, Ordering::Relaxed);
                }
                if let Some(late_ms) = control.late_ms {
                    s.rate.report(late_ms);
                }
            }
            Body::MediaInput(msg) => {
                let Some(current) = links.get(&desktop) else {
                    return;
                };
                self.mirror_input(current, desktop, msg);
            }
            _ => {}
        }
    }

    /// The ID of the session `desktop` runs, if it runs one.
    fn mirror_of(&self, desktop: DeviceId) -> Option<Vec<u8>> {
        self.mirror
            .lock()
            .expect("lock")
            .as_ref()
            .filter(|s| s.desktop == desktop)
            .map(|s| s.id.clone())
    }

    fn mirror_input(&self, current: &CurrentLink, desktop: DeviceId, msg: &v1::MediaInput) {
        let ours =
            self.mirror.lock().expect("lock").as_ref().is_some_and(|s| {
                s.desktop == desktop && s.id == msg.session_id && s.queue.is_some()
            });
        if !ours || control(&current.settings) != v1::InputControl::Ready {
            return;
        }
        use v1::media_input::Event;
        let Some(event) = msg.event.as_ref() else {
            return;
        };
        input(match event {
            Event::Pointer(p) => MirrorInput::Pointer {
                action: p.action(),
                x: p.x.clamp(0.0, 1.0),
                y: p.y.clamp(0.0, 1.0),
            },
            Event::Scroll(s) => MirrorInput::Scroll {
                x: s.x.clamp(0.0, 1.0),
                y: s.y.clamp(0.0, 1.0),
                dx: s.dx.clamp(-20.0, 20.0),
                dy: s.dy.clamp(-20.0, 20.0),
            },
            Event::Button(b) => match v1::InputButton::try_from(*b) {
                Ok(v1::InputButton::Unspecified) | Err(_) => return,
                Ok(b) => MirrorInput::Button(b),
            },
            Event::Text(t) if !t.is_empty() => MirrorInput::Text(t.clone()),
            Event::Text(_) => return,
            Event::Key(k) => match v1::InputKey::try_from(*k) {
                Ok(v1::InputKey::Unspecified) | Err(_) => return,
                Ok(k) => MirrorInput::Key(k),
            },
            Event::Dim(on) => MirrorInput::Dim(*on),
        });
    }

    /// Tells the session's desktop whether it can control the screen, if a
    /// session runs and that changed.
    pub(super) fn mirror_send_control(&self, links: &Links) {
        let dimmed = DIMMED.load(Ordering::SeqCst);
        let mut mirror = self.mirror.lock().expect("lock");
        let Some(s) = mirror.as_mut().filter(|s| s.queue.is_some()) else {
            return;
        };
        let Some(current) = links.get(&s.desktop) else {
            return;
        };
        let control = control(&current.settings);
        if s.control_sent == Some((control, dimmed, s.sound)) {
            return;
        }
        s.control_sent = Some((control, dimmed, s.sound));
        let mut info = v1::MediaInfo {
            session_id: s.id.clone(),
            dimmed,
            ..Default::default()
        };
        info.set_control(control);
        info.set_sound(s.sound);
        current.link.send(Body::MediaInfo(info));
    }

    fn mirror_asked(&self, links: &Links, desktop: DeviceId, start: &v1::MediaStart) {
        let Some(current) = links.get(&desktop) else {
            return;
        };
        let refuse = |reason: v1::MediaStopReason| {
            current.link.send(stop_body(&start.session_id, reason));
        };
        if start.session_id.len() != media::SESSION_ID_LEN {
            return;
        }
        if start.kind() != v1::MediaKind::Screen {
            return refuse(v1::MediaStopReason::Failed);
        }
        if !current.settings.screen_mirror {
            self.log("screen mirroring asked for, but it's off");
            return refuse(v1::MediaStopReason::Off);
        }
        let max_size = match start.max_size {
            0 => media::DEFAULT_MAX_SIZE,
            n => n.clamp(320, 4096),
        };
        let mut mirror = self.mirror.lock().expect("lock");
        if mirror.as_ref().is_some_and(|s| s.desktop != desktop) {
            drop(mirror);
            self.log("screen mirroring asked for while another desktop has the screen");
            return refuse(v1::MediaStopReason::Failed);
        }
        let old = mirror.replace(MirrorSession {
            desktop,
            id: start.session_id.clone(),
            max_size,
            queue: None,
            want_key: Arc::new(AtomicBool::new(false)),
            rate: Arc::default(),
            slower: Arc::default(),
            control_sent: None,
            sound_queue: None,
            sound: v1::MediaSound::Unspecified,
        });
        drop(mirror);
        if let Some(old) = old {
            old.close();
        }
        self.log("screen mirroring asked for by the desktop");
        command(MirrorCommand::Ask {
            desktop_id: desktop.to_hex(),
            desktop: current.name().to_owned(),
            max_size,
        });
    }

    /// Android is capturing at `width` × `height`: opens the media stream for
    /// the session, or keeps the open one when the phone turned. False if
    /// there's no session (or it ended): stop capturing.
    pub fn mirror_started(&'static self, width: u32, height: u32) -> bool {
        let links = self.lock_links();
        let mut mirror = self.mirror.lock().expect("lock");
        let Some(session) = mirror.as_mut() else {
            return false;
        };
        // The phone turned: the new encoder's config packet tells the desktop
        // the new size on the stream already open (a second stream it refuses).
        if session.queue.as_ref().is_some_and(|q| !q.is_closed()) {
            drop(mirror);
            self.log(format!("screen mirroring resized ({width}×{height})"));
            return true;
        }
        // The stream goes to the desktop that asked, on the link it asked on.
        let Some(current) = links.get(&session.desktop) else {
            return false;
        };
        let wire = current.link.wire();
        let queue = Arc::new(FrameQueue::new(QUEUE_LIMIT));
        session.queue = Some(queue.clone());
        session.control_sent = None;
        let id = session.id.clone();
        drop(mirror);
        self.mirror_send_control(&links);
        let mut header = v1::MediaHeader {
            session_id: id.clone(),
            width,
            height,
            ..Default::default()
        };
        header.set_kind(v1::MediaKind::Screen);
        header.set_codec(v1::MediaCodec::H264);
        self.log(format!("screen mirroring started ({width}×{height})"));
        self.runtime.spawn(async move {
            let result = match tawam_core::transfer::Wire::open_bulk(&wire).await {
                Ok(stream) => media::send(stream, header, &queue)
                    .await
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            // Ended here (not by a stop from either side): tell Android.
            if let Err(e) = result {
                if self.end_mirror(&id).is_some() {
                    self.log(format!("screen mirroring ended: {e}"));
                    command(MirrorCommand::Stop);
                }
            }
        });
        true
    }

    /// Whether Android should capture what's playing.
    pub fn mirror_sound_wanted(&self) -> bool {
        let links = self.lock_links();
        let desktop = self
            .mirror
            .lock()
            .expect("lock")
            .as_ref()
            .map(|s| s.desktop);
        desktop
            .and_then(|d| links.get(&d))
            .is_some_and(|c| c.settings.screen_sound)
    }

    /// Android says whether the session's sound is coming; the desktop is
    /// told. With [`v1::MediaSound::On`], opens its stream: false if there's no
    /// session, so stop capturing.
    pub fn mirror_sound_state(&'static self, sound: v1::MediaSound) -> bool {
        let links = self.lock_links();
        let mut mirror = self.mirror.lock().expect("lock");
        let Some(session) = mirror.as_mut() else {
            return false;
        };
        let Some(current) = links.get(&session.desktop) else {
            return false;
        };
        let wire = current.link.wire();
        session.sound = sound;
        let opened = (sound == v1::MediaSound::On).then(|| {
            let queue = Arc::new(FrameQueue::new(SOUND_QUEUE_LIMIT));
            if let Some(old) = session.sound_queue.replace(queue.clone()) {
                old.close();
            }
            (queue, session.id.clone())
        });
        drop(mirror);
        self.mirror_send_control(&links);
        let Some((queue, id)) = opened else {
            return true;
        };
        let mut header = v1::MediaHeader {
            session_id: id,
            ..Default::default()
        };
        header.set_kind(v1::MediaKind::ScreenSound);
        header.set_codec(v1::MediaCodec::Aac);
        self.log("the phone's sound is going along");
        self.runtime.spawn(async move {
            let result = match tawam_core::transfer::Wire::open_bulk(&wire).await {
                Ok(stream) => media::send(stream, header, &queue)
                    .await
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            // The picture goes on without it.
            if let Err(e) = result {
                queue.close();
                self.log(format!("the phone's sound stopped: {e}"));
            }
        });
        true
    }

    /// One encoded unit of sound from Android's encoder, with its
    /// `MediaCodec.BufferInfo` time and whether it's the codec config.
    pub fn mirror_sound_frame(&self, data: &[u8], pts_us: i64, config: bool) -> FrameAnswer {
        let queue = self
            .mirror
            .lock()
            .expect("lock")
            .as_ref()
            .and_then(|s| s.sound_queue.clone());
        let Some(queue) = queue else {
            return FrameAnswer::Stop;
        };
        if data.len() > media::MAX_PACKET_DATA {
            return FrameAnswer::Sent;
        }
        let packet = v1::MediaPacket {
            pts_us,
            keyframe: !config,
            config,
            data: data.to_vec(),
            ..Default::default()
        };
        match queue.push(packet) {
            Pushed::Closed => FrameAnswer::Stop,
            _ => FrameAnswer::Sent,
        }
    }

    /// The longest side the desktop asked for, while a session waits or runs.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub fn mirror_max_size(&self) -> Option<u32> {
        self.mirror
            .lock()
            .expect("lock")
            .as_ref()
            .map(|s| s.max_size)
    }

    /// One encoded unit from Android's encoder (Annex B), with its
    /// `MediaCodec.BufferInfo` time and whether it's a keyframe or the codec
    /// config. Also the bitrate to change to, in percent of the full one, or 0.
    pub fn mirror_frame(
        &self,
        data: &[u8],
        pts_us: i64,
        keyframe: bool,
        config: bool,
        size: (u32, u32),
    ) -> (FrameAnswer, u32) {
        let mirror = self.mirror.lock().expect("lock");
        let Some((queue, want_key, rate, slower)) = mirror.as_ref().and_then(|s| {
            Some((
                s.queue.clone()?,
                s.want_key.clone(),
                s.rate.clone(),
                s.slower.clone(),
            ))
        }) else {
            return (FrameAnswer::Stop, 0);
        };
        drop(mirror);
        let answer = push_frame(&queue, &want_key, data, pts_us, keyframe, config, size);
        // The new encoder this makes starts with a keyframe.
        if answer != FrameAnswer::Stop && slower.swap(false, Ordering::Relaxed) {
            return (FrameAnswer::Slower, rate.take());
        }
        (answer, rate.take())
    }

    /// Android stopped (the user stopped it, said no, or capture failed).
    pub fn mirror_stopped(&self, reason: v1::MediaStopReason) {
        let links = self.lock_links();
        let Some((desktop, id)) = self
            .mirror
            .lock()
            .expect("lock")
            .as_ref()
            .map(|s| (s.desktop, s.id.clone()))
        else {
            return;
        };
        self.end_mirror(&id);
        send_to(&links, &desktop, stop_body(&id, reason));
        self.log(match reason {
            v1::MediaStopReason::Denied => "screen mirroring refused on the phone",
            v1::MediaStopReason::Failed => "screen mirroring failed on the phone",
            _ => "screen mirroring stopped on the phone",
        });
    }

    /// The connection to `desktop` dropped or the pairing ended: its sessions
    /// are over.
    pub(super) fn mirror_link_lost(&self, desktop: DeviceId) {
        self.camera_link_lost(desktop);
        if let Some(id) = self.mirror_of(desktop) {
            self.end_mirror(&id);
            self.log("screen mirroring ended: lost the connection");
            command(MirrorCommand::Stop);
        }
    }

    /// Ends session `id` if it's the current one.
    fn end_mirror(&self, id: &[u8]) -> Option<()> {
        let mut mirror = self.mirror.lock().expect("lock");
        if mirror.as_ref()?.id != id {
            return None;
        }
        mirror.take()?.close();
        Some(())
    }
}

/// Whether input from a desktop with `settings` is acted on.
fn control(settings: &Settings) -> v1::InputControl {
    if !settings.screen_control {
        v1::InputControl::Off
    } else if !CONTROL_SERVICE.load(Ordering::SeqCst) {
        v1::InputControl::NotEnabled
    } else {
        v1::InputControl::Ready
    }
}

pub(super) fn stop_body(session_id: &[u8], reason: v1::MediaStopReason) -> Body {
    let mut stop = v1::MediaStop {
        session_id: session_id.to_vec(),
        ..Default::default()
    };
    stop.set_reason(reason);
    Body::MediaStop(stop)
}
