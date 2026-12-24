//! The iPhone's broadcast extension sends the screen to the desktop over one
//! helper connection (docs/protocol.md, "Helper connections"); this is all
//! the Rust it has. iOS ends the extension at about 50 MB, so: no Flutter,
//! one thread with a single-threaded runtime, and frames dropped rather than
//! queued when the link is behind.
//!
//! The C functions (`include/tawam_broadcast.h`) check every pointer and
//! length and never let a panic out.

use std::ffi::{CStr, c_char, c_void};
use std::net::SocketAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use tawam_core::identity::{DeviceId, DeviceIdentity};
use tawam_core::media::{FrameQueue, MAX_PACKET_DATA, Pushed, RateControl, SESSION_ID_LEN};
use tawam_core::protocol::v1::{self, MediaSound, MediaStopReason};
use tawam_core::transport::TransportError;
use tawam_core::transport::media_helper::{HelperControl, HelperLink};
use tokio::sync::mpsc;

/// What a session needs to connect: the record the app left for the
/// extension.
pub struct Grant {
    /// This session's own key, never the phone's.
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub desktop: DeviceId,
    pub addr: SocketAddr,
    pub session_id: Vec<u8>,
    /// The picture's size when the stream opens; config packets say later
    /// ones.
    pub width: u32,
    pub height: u32,
    /// Whether the sound will come.
    pub sound: bool,
}

/// What happens to a session, in order: `Connected` at most once, then any
/// number of the next three, then `Ended` once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Connected,
    /// The desktop wants a keyframe.
    Keyframe,
    /// It can't show more frames a second than this.
    MaxFps(u32),
    /// Encode at this percentage of the full bitrate.
    Bitrate(u32),
    Ended(End),
}

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// [`Broadcast::stop`].
    Here,
    /// The desktop stopped it.
    Desktop,
    /// The desktop couldn't be reached.
    Unreachable,
    /// The desktop said no: the grant was used, expired or never made.
    Refused,
    /// The connection was lost.
    Lost,
}

/// What became of a packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    Queued,
    /// Dropped: the link is behind. Make the next frame a keyframe.
    WantKeyframe,
    /// The session is over.
    Over,
    /// Dropped: not connected yet.
    NotYet,
}

enum Command {
    Stop(MediaStopReason),
    SoundFailed,
}

#[derive(Default)]
struct Queues {
    video: Option<Arc<FrameQueue>>,
    sound: Option<Arc<FrameQueue>>,
}

/// One screen session's link, running on a thread of its own.
pub struct Broadcast {
    queues: Arc<Mutex<Queues>>,
    over: Arc<AtomicBool>,
    commands: mpsc::UnboundedSender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl Broadcast {
    /// Connects in the background; `on_event` hears how it goes, on the
    /// link's thread.
    pub fn start(
        grant: Grant,
        on_event: impl FnMut(Event) + Send + 'static,
    ) -> std::io::Result<Self> {
        let queues = Arc::new(Mutex::new(Queues::default()));
        let over = Arc::new(AtomicBool::new(false));
        let (commands, receiver) = mpsc::unbounded_channel();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (q, o) = (queues.clone(), over.clone());
        let thread = std::thread::Builder::new()
            .name("tawam-broadcast".into())
            .spawn(move || {
                let mut on_event = on_event;
                let end = catch_unwind(AssertUnwindSafe(|| {
                    runtime.block_on(run(grant, &q, receiver, &mut on_event))
                }))
                .unwrap_or(End::Lost);
                o.store(true, Ordering::SeqCst);
                let mut queues = q.lock().unwrap_or_else(|e| e.into_inner());
                *queues = Queues::default();
                drop(queues);
                let _ = catch_unwind(AssertUnwindSafe(|| on_event(Event::Ended(end))));
            })?;
        Ok(Self {
            queues,
            over,
            commands,
            thread: Some(thread),
        })
    }

    /// Offers an H.264 packet (Annex B).
    pub fn video(&self, packet: v1::MediaPacket) -> Sent {
        let queue = self.queues.lock().ok().and_then(|q| q.video.clone());
        self.push(queue, packet)
    }

    /// Offers an AAC packet: the AudioSpecificConfig first, then raw frames.
    pub fn sound(&self, packet: v1::MediaPacket) -> Sent {
        let queue = self.queues.lock().ok().and_then(|q| q.sound.clone());
        self.push(queue, packet)
    }

    fn push(&self, queue: Option<Arc<FrameQueue>>, packet: v1::MediaPacket) -> Sent {
        if self.over.load(Ordering::SeqCst) {
            return Sent::Over;
        }
        let Some(queue) = queue else {
            return Sent::NotYet;
        };
        if packet.data.is_empty() || packet.data.len() > MAX_PACKET_DATA {
            return Sent::Queued;
        }
        match queue.push(packet) {
            Pushed::Queued | Pushed::Dropped => Sent::Queued,
            Pushed::WantKeyframe => Sent::WantKeyframe,
            Pushed::Closed => Sent::Over,
        }
    }

    /// The sound stopped working: the desktop is told, the video goes on.
    pub fn sound_failed(&self) {
        let _ = self.commands.send(Command::SoundFailed);
    }

    /// Ends the session, telling the desktop why.
    pub fn stop(&self, reason: MediaStopReason) {
        let _ = self.commands.send(Command::Stop(reason));
    }

    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }
}

impl Drop for Broadcast {
    fn drop(&mut self) {
        self.stop(MediaStopReason::User);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn run(
    grant: Grant,
    queues: &Mutex<Queues>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    on_event: &mut (impl FnMut(Event) + Send),
) -> End {
    let Ok(identity) = DeviceIdentity::from_parts(grant.cert_der, grant.key_der) else {
        return End::Refused;
    };
    let mut info = v1::MediaInfo {
        session_id: grant.session_id,
        ..Default::default()
    };
    info.set_sound(if grant.sound {
        MediaSound::On
    } else {
        MediaSound::Off
    });
    let link = tokio::select! {
        link = HelperLink::connect(&identity, grant.desktop, grant.addr, info) => link,
        command = commands.recv() => match command {
            Some(Command::SoundFailed) | None | Some(Command::Stop(_)) => return End::Here,
        },
    };
    let link = match link {
        Ok(link) => link,
        Err(TransportError::Refused | TransportError::UnexpectedPeer) => return End::Refused,
        Err(_) => return End::Unreachable,
    };
    let Ok(video) = link.open_video(grant.width, grant.height).await else {
        return End::Lost;
    };
    let sound = match grant.sound {
        true => link.open_sound().await.ok(),
        false => None,
    };
    if let Ok(mut queues) = queues.lock() {
        *queues = Queues {
            video: Some(video),
            sound,
        };
    }
    on_event(Event::Connected);
    let mut rate = RateControl::default();
    loop {
        tokio::select! {
            control = link.recv() => match control {
                Ok(HelperControl::Control(control)) => {
                    if control.request_keyframe {
                        on_event(Event::Keyframe);
                    }
                    if control.max_fps > 0 {
                        on_event(Event::MaxFps(control.max_fps));
                    }
                    if let Some(percent) =
                        control.late_ms.and_then(|late| rate.report(late, Instant::now()))
                    {
                        on_event(Event::Bitrate(percent));
                    }
                }
                Ok(HelperControl::Stop(_)) => return End::Desktop,
                Err(_) => return End::Lost,
            },
            command = commands.recv() => match command {
                Some(Command::SoundFailed) => {
                    let sound = queues.lock().ok().and_then(|mut q| q.sound.take());
                    if let Some(sound) = sound {
                        sound.close();
                        let mut info = v1::MediaInfo::default();
                        info.set_sound(MediaSound::Failed);
                        let _ = link.send_info(info).await;
                    }
                }
                Some(Command::Stop(reason)) => {
                    link.stop(reason).await;
                    return End::Here;
                }
                None => {
                    link.stop(MediaStopReason::User).await;
                    return End::Here;
                }
            },
        }
    }
}

// The C side.

/// Events, for the callback's `event`.
pub const TAWAM_BC_CONNECTED: i32 = 1;
pub const TAWAM_BC_KEYFRAME: i32 = 2;
pub const TAWAM_BC_MAX_FPS: i32 = 3;
pub const TAWAM_BC_BITRATE: i32 = 4;
pub const TAWAM_BC_ENDED: i32 = 5;

/// The callback: `(context, event, value)`.
pub type EventCallback = extern "C" fn(*mut c_void, i32, i32);

struct Context(*mut c_void);
// SAFETY: the caller promises the context may be used from the link's thread
// until tawam_bc_free returns (see the header).
unsafe impl Send for Context {}

fn end_code(end: End) -> i32 {
    match end {
        End::Here => 0,
        End::Desktop => 1,
        End::Unreachable => 2,
        End::Refused => 3,
        End::Lost => 4,
    }
}

fn sent_code(sent: Sent) -> i32 {
    match sent {
        Sent::Queued => 0,
        Sent::WantKeyframe => 1,
        Sent::Over => 2,
        Sent::NotYet => 3,
    }
}

/// # Safety
/// `ptr` is null or points at `len` readable bytes.
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if ptr.is_null() || len == 0 || len > 64 * 1024 {
        return None;
    }
    // SAFETY: checked non-null; the caller vouches for the length.
    Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

/// Starts a session. Null if an argument is wrong or the thread can't start.
///
/// # Safety
/// Pointers are null or valid for their lengths; `address` is null or a
/// NUL-terminated string; `context` stays valid until [`tawam_bc_free`]
/// returns.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn tawam_bc_start(
    cert: *const u8,
    cert_len: usize,
    key: *const u8,
    key_len: usize,
    desktop_id: *const u8,
    desktop_id_len: usize,
    address: *const c_char,
    session_id: *const u8,
    session_id_len: usize,
    width: u32,
    height: u32,
    sound: bool,
    context: *mut c_void,
    on_event: Option<EventCallback>,
) -> *mut Broadcast {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller's promises, passed on.
        let (cert, key, desktop, session) = unsafe {
            (
                bytes(cert, cert_len),
                bytes(key, key_len),
                bytes(desktop_id, desktop_id_len),
                bytes(session_id, session_id_len),
            )
        };
        let (Some(cert), Some(key), Some(desktop), Some(session), Some(on_event)) =
            (cert, key, desktop, session, on_event)
        else {
            return std::ptr::null_mut();
        };
        if address.is_null() || session.len() != SESSION_ID_LEN || width == 0 || height == 0 {
            return std::ptr::null_mut();
        }
        // SAFETY: checked non-null; NUL-terminated by the caller's promise.
        let address = unsafe { CStr::from_ptr(address) };
        let Some(addr) = address.to_str().ok().and_then(|a| a.parse().ok()) else {
            return std::ptr::null_mut();
        };
        let Ok(desktop) = DeviceId::from_bytes(desktop) else {
            return std::ptr::null_mut();
        };
        let grant = Grant {
            cert_der: cert.to_vec(),
            key_der: key.to_vec(),
            desktop,
            addr,
            session_id: session.to_vec(),
            width,
            height,
            sound,
        };
        let context = Context(context);
        let started = Broadcast::start(grant, move |event| {
            let context = &context;
            let (code, value) = match event {
                Event::Connected => (TAWAM_BC_CONNECTED, 0),
                Event::Keyframe => (TAWAM_BC_KEYFRAME, 0),
                Event::MaxFps(fps) => (TAWAM_BC_MAX_FPS, fps.min(i32::MAX as u32) as i32),
                Event::Bitrate(percent) => (TAWAM_BC_BITRATE, percent as i32),
                Event::Ended(end) => (TAWAM_BC_ENDED, end_code(end)),
            };
            on_event(context.0, code, value);
        });
        match started {
            Ok(broadcast) => Box::into_raw(Box::new(broadcast)),
            Err(_) => std::ptr::null_mut(),
        }
    }))
    .unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// `data` is null or valid for `len` bytes.
unsafe fn packet(
    data: *const u8,
    len: usize,
    pts_us: i64,
    keyframe: bool,
    config: bool,
) -> Option<v1::MediaPacket> {
    if data.is_null() || len == 0 || len > MAX_PACKET_DATA {
        return None;
    }
    Some(v1::MediaPacket {
        pts_us,
        keyframe,
        config,
        // SAFETY: checked non-null; the caller vouches for the length.
        data: unsafe { std::slice::from_raw_parts(data, len) }.to_vec(),
        ..Default::default()
    })
}

/// Offers a video packet: 0 queued (or dropped), 1 dropped and the next frame
/// should be a keyframe, 2 the session is over, 3 not connected yet.
///
/// # Safety
/// `broadcast` is null or from [`tawam_bc_start`], not yet freed; `data` is
/// null or valid for `len` bytes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn tawam_bc_video(
    broadcast: *const Broadcast,
    data: *const u8,
    len: usize,
    pts_us: i64,
    keyframe: bool,
    config: bool,
    width: u32,
    height: u32,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller's promises.
        let Some(broadcast) = (unsafe { broadcast.as_ref() }) else {
            return sent_code(Sent::Over);
        };
        // SAFETY: the caller's promise.
        let Some(mut packet) = (unsafe { packet(data, len, pts_us, keyframe, config) }) else {
            return sent_code(Sent::Queued);
        };
        if config {
            packet.width = width;
            packet.height = height;
        }
        sent_code(broadcast.video(packet))
    }))
    .unwrap_or(2)
}

/// Offers a sound packet, answering as [`tawam_bc_video`] does.
///
/// # Safety
/// As [`tawam_bc_video`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tawam_bc_sound(
    broadcast: *const Broadcast,
    data: *const u8,
    len: usize,
    pts_us: i64,
    config: bool,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller's promises.
        let Some(broadcast) = (unsafe { broadcast.as_ref() }) else {
            return sent_code(Sent::Over);
        };
        // SAFETY: the caller's promise.
        let Some(packet) = (unsafe { packet(data, len, pts_us, false, config) }) else {
            return sent_code(Sent::Queued);
        };
        sent_code(broadcast.sound(packet))
    }))
    .unwrap_or(2)
}

/// The sound stopped working; the video goes on.
///
/// # Safety
/// `broadcast` is null or from [`tawam_bc_start`], not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tawam_bc_sound_failed(broadcast: *const Broadcast) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller's promise.
        if let Some(broadcast) = unsafe { broadcast.as_ref() } {
            broadcast.sound_failed();
        }
    }));
}

/// Ends the session, telling the desktop `reason` (a `MediaStopReason`).
/// `TAWAM_BC_ENDED` follows.
///
/// # Safety
/// `broadcast` is null or from [`tawam_bc_start`], not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tawam_bc_stop(broadcast: *const Broadcast, reason: i32) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller's promise.
        if let Some(broadcast) = unsafe { broadcast.as_ref() } {
            let reason = MediaStopReason::try_from(reason).unwrap_or(MediaStopReason::User);
            broadcast.stop(reason);
        }
    }));
}

/// Ends the session if it isn't over and waits for its thread. Never call it
/// from the callback.
///
/// # Safety
/// `broadcast` is null or from [`tawam_bc_start`], freed only once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tawam_bc_free(broadcast: *mut Broadcast) {
    if broadcast.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: from Box::into_raw in tawam_bc_start, freed once.
        drop(unsafe { Box::from_raw(broadcast) });
    }));
}
