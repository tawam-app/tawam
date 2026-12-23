//! The phone as a webcam, the phone's side (docs/webcam.md): the desktop asks
//! with a camera `MediaStart`; the platform (Android, or the iOS app) asks
//! the user and encodes the camera; the core sends the encoded frames on a
//! media stream, as for the screen (mirror.rs). It can run while the screen
//! is mirrored.

#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tawam_core::media::{self, FrameQueue, QUEUE_LIMIT};
use tawam_core::protocol::{v1, Body};

use super::mirror::{push_frame, wake, Rate};
use super::{FrameAnswer, PhoneCore, MAX_COMMANDS};

/// What the core asks of the Android side for the camera.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CameraCommand {
    /// The desktop asks for the camera: ask the user, then open camera
    /// `facing` and call [`PhoneCore::camera_started`]. If it's sending
    /// already, the new session takes over.
    Ask {
        desktop: String,
        /// The longest side to encode at, in pixels.
        max_size: u32,
        facing: v1::CameraFacing,
    },
    /// Switch to camera `facing`, going on sending.
    Switch(v1::CameraFacing),
    /// Stop sending.
    Stop,
}

/// Commands for the Android side, oldest first; wakes the same listener as
/// mirroring.
static CAMERA_COMMANDS: Mutex<VecDeque<CameraCommand>> = Mutex::new(VecDeque::new());

pub fn take_camera_commands() -> Vec<CameraCommand> {
    CAMERA_COMMANDS.lock().expect("lock").drain(..).collect()
}

fn command(command: CameraCommand) {
    let mut queue = CAMERA_COMMANDS.lock().expect("lock");
    if queue.len() >= MAX_COMMANDS {
        queue.pop_front();
    }
    queue.push_back(command);
    drop(queue);
    wake();
}

/// The one camera session there can be.
pub(super) struct CameraSession {
    id: Vec<u8>,
    /// Frames for the stream; `None` until Android started the camera.
    queue: Option<Arc<FrameQueue>>,
    /// The desktop asked for a keyframe.
    want_key: Arc<AtomicBool>,
    rate: Arc<Rate>,
    /// What the desktop was last told ([`v1::MediaInfo`]).
    info_sent: Option<(v1::CameraFacing, bool, u32)>,
}

impl PhoneCore {
    /// Handles `body` if it's for the camera; false if it's for the screen
    /// (or nobody).
    pub(super) fn camera_message(&'static self, body: &Body) -> bool {
        let ours = |id: &[u8]| {
            self.camera
                .lock()
                .expect("lock")
                .as_ref()
                .is_some_and(|s| s.id == id)
        };
        match body {
            Body::MediaStart(start) if start.kind() == v1::MediaKind::Camera => {
                if start.session_id.len() == media::SESSION_ID_LEN {
                    self.camera_asked(start);
                }
                true
            }
            Body::MediaStop(stop) if ours(&stop.session_id) => {
                if self.end_camera(&stop.session_id).is_some() {
                    self.log("the camera stopped on the desktop");
                    command(CameraCommand::Stop);
                }
                true
            }
            Body::MediaControl(control) if ours(&control.session_id) => {
                if let Some(s) = self.camera.lock().expect("lock").as_ref() {
                    if control.request_keyframe {
                        s.want_key.store(true, Ordering::Relaxed);
                    }
                    if let Some(late_ms) = control.late_ms {
                        s.rate.report(late_ms);
                    }
                }
                if control.facing() != v1::CameraFacing::Unspecified {
                    command(CameraCommand::Switch(control.facing()));
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn camera_asked(&'static self, start: &v1::MediaStart) {
        if !self.settings().camera {
            self.log("the camera asked for, but it's off");
            let mut stop = v1::MediaStop {
                session_id: start.session_id.clone(),
                ..Default::default()
            };
            stop.set_reason(v1::MediaStopReason::Off);
            return self.send(Body::MediaStop(stop));
        }
        let max_size = match start.max_size {
            0 => media::CAMERA_MAX_SIZE,
            n => n.clamp(320, 4096),
        };
        let old = self.camera.lock().expect("lock").replace(CameraSession {
            id: start.session_id.clone(),
            queue: None,
            want_key: Arc::new(AtomicBool::new(false)),
            rate: Arc::default(),
            info_sent: None,
        });
        if let Some(queue) = old.and_then(|s| s.queue) {
            queue.close();
        }
        let desktop = self
            .lock_link()
            .as_ref()
            .map(|c| c.desktop.name.clone())
            .unwrap_or_default();
        self.log("the camera asked for by the desktop");
        command(CameraCommand::Ask {
            desktop,
            max_size,
            facing: start.facing(),
        });
    }

    /// Android's camera is sending at `width` × `height`: opens the media
    /// stream for the session, the first time. False if there's no session
    /// (or it ended): stop the camera.
    pub fn camera_started(&'static self, width: u32, height: u32) -> bool {
        let mut camera = self.camera.lock().expect("lock");
        let Some(session) = camera.as_mut() else {
            return false;
        };
        if session.queue.is_some() {
            // Another camera, or a new session over the same capture: the
            // stream goes on (new codec config comes in it).
            session.want_key.store(true, Ordering::Relaxed);
            return true;
        }
        let queue = Arc::new(FrameQueue::new(QUEUE_LIMIT));
        session.queue = Some(queue.clone());
        let id = session.id.clone();
        drop(camera);
        let mut header = v1::MediaHeader {
            session_id: id.clone(),
            width,
            height,
            ..Default::default()
        };
        header.set_kind(v1::MediaKind::Camera);
        header.set_codec(v1::MediaCodec::H264);
        self.log(format!("the camera started ({width}×{height})"));
        self.runtime.spawn(async move {
            let opened = match self.lock_link().as_ref() {
                Some(current) => current.link.wire(),
                None => return,
            };
            let result = match tawam_core::transfer::Wire::open_bulk(&opened).await {
                Ok(stream) => media::send(stream, header, &queue)
                    .await
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            // Ended here (not by a stop from either side): tell Android.
            if let Err(e) = result {
                if self.end_camera(&id).is_some() {
                    self.log(format!("the camera ended: {e}"));
                    command(CameraCommand::Stop);
                }
            }
        });
        true
    }

    /// Which camera sends, whether there's another, and how far to turn the
    /// picture (clockwise degrees): tells the desktop if that changed.
    pub fn camera_info(&self, facing: v1::CameraFacing, can_switch: bool, rotation: u32) {
        let sent = Some((facing, can_switch, rotation));
        let mut camera = self.camera.lock().expect("lock");
        let Some(s) = camera
            .as_mut()
            .filter(|s| s.queue.is_some() && s.info_sent != sent)
        else {
            return;
        };
        s.info_sent = sent;
        let mut info = v1::MediaInfo {
            session_id: s.id.clone(),
            can_switch,
            rotation,
            ..Default::default()
        };
        info.set_facing(facing);
        drop(camera);
        self.send(Body::MediaInfo(info));
    }

    /// One encoded unit from the camera's encoder, as
    /// [`PhoneCore::mirror_frame`].
    pub fn camera_frame(
        &self,
        data: &[u8],
        pts_us: i64,
        keyframe: bool,
        config: bool,
        size: (u32, u32),
    ) -> (FrameAnswer, u32) {
        let camera = self.camera.lock().expect("lock");
        let Some((queue, want_key, rate)) = camera
            .as_ref()
            .and_then(|s| Some((s.queue.clone()?, s.want_key.clone(), s.rate.clone())))
        else {
            return (FrameAnswer::Stop, 0);
        };
        drop(camera);
        let answer = push_frame(&queue, &want_key, data, pts_us, keyframe, config, size);
        (answer, rate.take())
    }

    /// The phone stopped the camera (the user stopped it, said no, it
    /// failed, or the app left the screen on iOS).
    pub fn camera_stopped(&self, reason: v1::MediaStopReason) {
        let Some(id) = self
            .camera
            .lock()
            .expect("lock")
            .as_ref()
            .map(|s| s.id.clone())
        else {
            return;
        };
        self.end_camera(&id);
        let mut stop = v1::MediaStop {
            session_id: id,
            ..Default::default()
        };
        stop.set_reason(reason);
        self.send(Body::MediaStop(stop));
        self.log(match reason {
            v1::MediaStopReason::Denied => "the camera refused on the phone",
            v1::MediaStopReason::Failed => "the camera failed on the phone",
            v1::MediaStopReason::Background => "the camera stopped: the app isn't on the screen",
            _ => "the camera stopped on the phone",
        });
    }

    /// The connection dropped or the pairing ended: any session is over.
    pub(super) fn camera_link_lost(&self) {
        let id = self
            .camera
            .lock()
            .expect("lock")
            .as_ref()
            .map(|s| s.id.clone());
        if let Some(id) = id {
            self.end_camera(&id);
            self.log("the camera ended: lost the connection");
            command(CameraCommand::Stop);
        }
    }

    /// Ends session `id` if it's the current one.
    fn end_camera(&self, id: &[u8]) -> Option<()> {
        let mut camera = self.camera.lock().expect("lock");
        if camera.as_ref()?.id != id {
            return None;
        }
        if let Some(queue) = camera.take()?.queue {
            queue.close();
        }
        Some(())
    }
}
