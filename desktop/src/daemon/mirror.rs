//! Screen mirroring (docs/mirroring.md) and the phone as a webcam
//! (docs/webcam.md), the desktop's side. A window of its own (`tawam --mirror
//! ID` or `tawam --camera ID`) calls `StartMirror` or `StartCamera`, which asks
//! the phone and hands the window a pipe; the phone's frames go into it as an
//! H.264 byte stream (Annex B) for the window's decoder. One session of each
//! kind at a time.

use std::io::Write;
use std::sync::{Arc, Mutex};

use tawam_core::identity::DeviceId;
use tawam_core::media::{self, FrameQueue, QUEUE_LIMIT};
use tawam_core::protocol::{Body, v1};

use super::{Daemon, DaemonError, parse_id};
use crate::dbus::Mirror;

use v1::MediaKind::{Camera, Screen};

/// The window's end of a session's pipe: a file descriptor to pass on
/// Linux, a named pipe's name on Windows ([`crate::pipe`]).
#[cfg(unix)]
pub type PipeEnd = std::io::PipeReader;
#[cfg(windows)]
pub type PipeEnd = String;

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
    started: Option<std::time::Instant>,
}

/// For the log.
fn what(kind: v1::MediaKind) -> &'static str {
    match kind {
        Camera => "the camera",
        _ => "screen mirroring",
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
        self.stop_media(kind);
        let (reader, writer) = new_pipe().map_err(|e| DaemonError::Failed(format!("pipe: {e}")))?;
        let session_id = media::new_session_id();
        let queue = Arc::new(FrameQueue::new(QUEUE_LIMIT));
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
        });
        self.spawn_pipe_writer(kind, writer, queue, session_id);
        self.log(format!("{} asked of {}", what(kind), peer.short()));
        self.changed();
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

    pub(super) fn mirror_message(&self, peer: DeviceId, body: &Body) {
        if let Body::MediaInfo(info) = body {
            return self.media_info_from(peer, info);
        }
        let Body::MediaStop(stop) = body else {
            return;
        };
        let Some(kind) = self.media_kind(peer, &stop.session_id) else {
            return;
        };
        let detail = match (kind, stop.reason()) {
            (_, v1::MediaStopReason::Denied) => "The phone said no",
            (Camera, v1::MediaStopReason::Off) => "The camera is off in the phone’s settings",
            (_, v1::MediaStopReason::Off) => "Screen mirroring is off in the phone’s settings",
            (Camera, v1::MediaStopReason::Failed) => "The phone couldn’t start its camera",
            (_, v1::MediaStopReason::Failed) => "The phone couldn’t record its screen",
            _ => "Stopped on the phone",
        };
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
        let mut slot = self.media(kind).lock().expect("lock");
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
        let kind = header.kind();
        if !matches!(kind, Screen | Camera) {
            return media::refuse(stream);
        }
        let queue = {
            let mut slot = self.media(kind).lock().expect("lock");
            match slot.as_mut() {
                Some(s)
                    if s.peer == peer
                        && s.id == header.session_id
                        && s.info.state == "asking"
                        && media::supported(&header) =>
                {
                    s.info.state = "running".into();
                    s.info.width = header.width;
                    s.info.height = header.height;
                    s.started = Some(std::time::Instant::now());
                    s.queue.clone()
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
            let want_keyframe = || {
                daemon.hub.send(
                    &peer,
                    Body::MediaControl(v1::MediaControl {
                        session_id: id.clone(),
                        request_keyframe: true,
                        ..Default::default()
                    }),
                );
            };
            let result = media::receive(stream, &queue, want_keyframe).await;
            let detail = match result {
                Ok(()) => "Stopped on the phone",
                Err(_) => "The connection to the phone was lost",
            };
            daemon.end_media(kind, Some((peer, &id)), detail);
        });
    }

    /// `peer` disconnected: its sessions are over.
    pub(super) fn mirror_disconnected(&self, peer: DeviceId) {
        for kind in [Screen, Camera] {
            let running = matches!(self.media(kind).lock().expect("lock").as_ref(),
                Some(s) if s.peer == peer && matches!(s.info.state.as_str(), "asking" | "running"));
            if running {
                self.end_media(kind, None, "The phone disconnected");
            }
        }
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
        let peer = s.peer;
        let stats = s.queue.stats();
        let started = s.started;
        drop(slot);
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

    /// Writes the session's frames into the window's pipe on a thread of its
    /// own, until the session ends or the window closes the pipe.
    fn spawn_pipe_writer(
        self: &Arc<Self>,
        kind: v1::MediaKind,
        mut writer: impl Write + Send + 'static,
        queue: Arc<FrameQueue>,
        session_id: Vec<u8>,
    ) {
        let daemon = Arc::downgrade(self);
        let runtime = tokio::runtime::Handle::current();
        std::thread::Builder::new()
            .name("media-pipe".into())
            .spawn(move || {
                while let Some(packet) = runtime.block_on(queue.pop()) {
                    if writer.write_all(&packet.data).is_err() {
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
