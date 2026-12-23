//! The default output device's volume, to turn the Mac down while a phone is
//! in a call (docs/media.md). macOS has no public per-app volume, so this is
//! one stream: the default output. Blocking: call from `spawn_blocking`.

use tawam_core::media_control::FULL_VOLUME;

/// A stream playing now. On macOS that's the default output, named `"output"`.
#[derive(Debug, PartialEq, Eq)]
pub struct Stream {
    pub id: String,
    pub volume: Vec<u32>,
}

const OUTPUT: &str = "output";

/// Whether the default output's volume can be read.
pub fn available() -> bool {
    output_volume().is_some()
}

/// The default output, if it isn't muted.
pub fn playing() -> Result<Vec<Stream>, String> {
    match (output_volume(), muted()) {
        (Some(v), Some(false)) => Ok(vec![Stream {
            id: OUTPUT.into(),
            volume: vec![v],
        }]),
        (Some(_), Some(true)) | (None, _) => Ok(Vec::new()),
        (Some(_), None) => Ok(vec![Stream {
            id: OUTPUT.into(),
            volume: vec![output_volume().unwrap_or(0)],
        }]),
    }
}

/// `id`'s volume now; `None` once it's gone.
pub fn volume(id: &str) -> Option<Vec<u32>> {
    (id == OUTPUT)
        .then(output_volume)
        .flatten()
        .map(|v| vec![v])
}

/// Sets `id`'s volume.
pub fn set(id: &str, volume: &[u32]) -> bool {
    if id != OUTPUT {
        return false;
    }
    let Some(&v) = volume.first() else {
        return false;
    };
    set_output_volume(v)
}

fn to_volume(level: f32) -> u32 {
    (level.clamp(0.0, 1.0) * FULL_VOLUME as f32).round() as u32
}

fn from_volume(v: u32) -> f32 {
    (v as f32 / FULL_VOLUME as f32).clamp(0.0, 1.0)
}

fn output_volume() -> Option<u32> {
    default_output().and_then(|id| get_f32(id, VIRTUAL_MAIN_VOLUME, SCOPE_OUTPUT).map(to_volume))
}

fn muted() -> Option<bool> {
    default_output().and_then(|id| get_u32(id, MUTE, SCOPE_OUTPUT).map(|m| m != 0))
}

fn set_output_volume(v: u32) -> bool {
    default_output()
        .is_some_and(|id| set_f32(id, VIRTUAL_MAIN_VOLUME, SCOPE_OUTPUT, from_volume(v)))
}

fn default_output() -> Option<u32> {
    get_u32(SYSTEM_OBJECT, DEFAULT_OUTPUT, SCOPE_GLOBAL)
}

const SYSTEM_OBJECT: u32 = 1; // kAudioObjectSystemObject
const SCOPE_GLOBAL: u32 = u32::from_be_bytes(*b"glob");
const SCOPE_OUTPUT: u32 = u32::from_be_bytes(*b"outp");
const DEFAULT_OUTPUT: u32 = u32::from_be_bytes(*b"dOut");
const VIRTUAL_MAIN_VOLUME: u32 = u32::from_be_bytes(*b"vmvc");
const MUTE: u32 = u32::from_be_bytes(*b"mute");
const ELEMENT_MAIN: u32 = 0;

#[repr(C)]
struct PropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const std::ffi::c_void,
        data_size: *mut u32,
        data: *mut std::ffi::c_void,
    ) -> i32;
    fn AudioObjectSetPropertyData(
        object: u32,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const std::ffi::c_void,
        data_size: u32,
        data: *const std::ffi::c_void,
    ) -> i32;
}

fn get_u32(object: u32, selector: u32, scope: u32) -> Option<u32> {
    let address = PropertyAddress {
        selector,
        scope,
        element: ELEMENT_MAIN,
    };
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: CoreAudio property get; `value` and `size` are ours.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address,
            0,
            std::ptr::null(),
            &mut size,
            (&mut value as *mut u32).cast(),
        )
    };
    (status == 0).then_some(value)
}

fn get_f32(object: u32, selector: u32, scope: u32) -> Option<f32> {
    let address = PropertyAddress {
        selector,
        scope,
        element: ELEMENT_MAIN,
    };
    let mut value = 0f32;
    let mut size = std::mem::size_of::<f32>() as u32;
    // SAFETY: as in `get_u32`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address,
            0,
            std::ptr::null(),
            &mut size,
            (&mut value as *mut f32).cast(),
        )
    };
    (status == 0).then_some(value)
}

fn set_f32(object: u32, selector: u32, scope: u32, value: f32) -> bool {
    let address = PropertyAddress {
        selector,
        scope,
        element: ELEMENT_MAIN,
    };
    // SAFETY: CoreAudio property set of a Float32 the API expects.
    let status = unsafe {
        AudioObjectSetPropertyData(
            object,
            &address,
            0,
            std::ptr::null(),
            std::mem::size_of::<f32>() as u32,
            (&value as *const f32).cast(),
        )
    };
    status == 0
}
