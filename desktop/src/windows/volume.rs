//! Each playing app's volume on Windows, what `pactl` is on Linux
//! (`src/volume.rs`): Core Audio's audio sessions, the per-app sliders of
//! Windows' volume mixer, on every playback device. Blocking: call from
//! `spawn_blocking`.

use std::ffi::c_void;

use tawam_core::media_control::FULL_VOLUME;
use windows::Win32::Foundation::S_OK;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionControl, IAudioSessionControl2,
    IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::core::Interface;

/// A stream playing now.
#[derive(Debug, PartialEq, Eq)]
pub struct Stream {
    /// The session's instance identifier.
    pub id: String,
    /// One channel: Windows keeps a session's volume as one level.
    pub volume: Vec<u32>,
}

/// Whether volumes can be read and set here.
pub fn available() -> bool {
    sessions().is_ok()
}

/// The sessions playing now (active, not muted), Tawam's own and Windows'
/// system sounds left out.
pub fn playing() -> Result<Vec<Stream>, String> {
    let own = std::process::id();
    Ok(sessions()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|s| s.active && !s.muted && s.pid != own && !s.system)
        .map(|s| Stream {
            volume: vec![to_volume(s.level)],
            id: s.id,
        })
        .collect())
}

/// `id`'s volume now; `None` once it's gone.
pub fn volume(id: &str) -> Option<Vec<u32>> {
    let session = sessions().ok()?.into_iter().find(|s| s.id == id)?;
    Some(vec![to_volume(session.level)])
}

/// Sets `id`'s volume (one channel).
pub fn set(id: &str, volume: &[u32]) -> bool {
    let Some(&v) = volume.first() else {
        return false;
    };
    let Ok(sessions) = sessions() else {
        return false;
    };
    sessions
        .into_iter()
        .find(|s| s.id == id)
        .is_some_and(|s| unsafe {
            s.volume
                .SetMasterVolume(
                    (v as f32 / FULL_VOLUME as f32).clamp(0.0, 1.0),
                    std::ptr::null(),
                )
                .is_ok()
        })
}

fn to_volume(level: f32) -> u32 {
    (level.clamp(0.0, 1.0) * FULL_VOLUME as f32).round() as u32
}

struct Session {
    id: String,
    pid: u32,
    system: bool,
    active: bool,
    muted: bool,
    level: f32,
    volume: ISimpleAudioVolume,
}

/// Every audio session on every playback device.
fn sessions() -> windows::core::Result<Vec<Session>> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut out = Vec::new();
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for d in 0..devices.GetCount()? {
            let Ok(device) = devices.Item(d) else {
                continue;
            };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(list) = manager.GetSessionEnumerator() else {
                continue;
            };
            for i in 0..list.GetCount().unwrap_or(0) {
                if let Some(session) = list.GetSession(i).ok().and_then(|c| session(&c)) {
                    out.push(session);
                }
            }
        }
    }
    Ok(out)
}

unsafe fn session(control: &IAudioSessionControl) -> Option<Session> {
    unsafe {
        let control2: IAudioSessionControl2 = control.cast().ok()?;
        let volume: ISimpleAudioVolume = control.cast().ok()?;
        let raw = control2.GetSessionInstanceIdentifier().ok()?;
        let id = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const c_void));
        Some(Session {
            id: id?,
            pid: control2.GetProcessId().unwrap_or(0),
            system: control2.IsSystemSoundsSession() == S_OK,
            active: control.GetState().ok()? == AudioSessionStateActive,
            muted: volume.GetMute().ok()?.as_bool(),
            level: volume.GetMasterVolume().ok()?,
            volume,
        })
    }
}
