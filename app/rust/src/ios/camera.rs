//! The camera as the desktop's webcam, for the iOS app (`tawam_ios.h`).
//! Commands wait in a queue and wake Swift through the command callback;
//! encoded frames come back through calls that only copy and queue them.
//! Calls never block. No panic crosses this boundary.

use std::ffi::c_char;
use std::sync::Mutex;

use tawam_core::protocol::v1;

use crate::phone_core::{self, CameraCommand, FrameAnswer};

use super::{catch, error_string};

// Kinds for `tawam_ios_take_camera`.
const ASK: i32 = 0;
const STOP: i32 = 1;
const SWITCH: i32 = 2;

/// The next camera command: true if the out-parameters were filled. For an
/// ask, `*desktop` is the desktop's name and `*desktop_id` its ID, which the
/// caller frees with `tawam_ios_free_string`; otherwise they're null.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_take_camera(
    kind: *mut i32,
    desktop: *mut *mut c_char,
    desktop_id: *mut *mut c_char,
    max_size: *mut u32,
    facing: *mut i32,
) -> bool {
    catch(false, || {
        if kind.is_null()
            || desktop.is_null()
            || desktop_id.is_null()
            || max_size.is_null()
            || facing.is_null()
        {
            return false;
        }
        let Some(command) = next_command() else {
            return false;
        };
        let (k, name, size, f) = fields(&command);
        let id = match &command {
            CameraCommand::Ask { desktop_id, .. } => Some(desktop_id.as_str()),
            _ => None,
        };
        unsafe {
            *kind = k;
            *desktop = name.map_or(std::ptr::null_mut(), error_string);
            *desktop_id = id.map_or(std::ptr::null_mut(), error_string);
            *max_size = size;
            *facing = f;
        }
        true
    })
}

/// The camera sends at `width` × `height`: false if the session ended
/// meanwhile, so stop the camera.
#[no_mangle]
pub extern "C" fn tawam_ios_camera_started(width: u32, height: u32) -> bool {
    catch(false, || {
        phone_core::get().is_ok_and(|core| core.camera_started(width, height))
    })
}

/// The camera sending (1 back, 2 front), whether there's another, and the
/// clockwise degrees to turn the picture upright.
#[no_mangle]
pub extern "C" fn tawam_ios_camera_info(facing: i32, can_switch: bool, rotation: u32) {
    catch((), || {
        let facing = v1::CameraFacing::try_from(facing).unwrap_or(v1::CameraFacing::Unspecified);
        if let Ok(core) = phone_core::get() {
            core.camera_info(facing, can_switch, rotation % 360 / 90 * 90);
        }
    });
}

/// One encoded unit (Annex B), borrowed for the call: the core copies it.
/// Returns 0 go on, 1 make a keyframe, 2 stop, plus 256 times the
/// percentage of the full bitrate to change to (0: as now).
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_camera_frame(
    data: *const u8,
    len: usize,
    pts_us: i64,
    keyframe: bool,
    config: bool,
    width: u32,
    height: u32,
) -> i32 {
    catch(FrameAnswer::Stop as i32, || {
        let Ok(core) = phone_core::get() else {
            return FrameAnswer::Stop as i32;
        };
        if data.is_null() || len == 0 {
            return FrameAnswer::Sent as i32;
        }
        // SAFETY: Swift passes `len` readable bytes that stay valid until
        // this returns; nothing here keeps the pointer.
        let data = unsafe { std::slice::from_raw_parts(data, len) };
        let (answer, percent) = core.camera_frame(data, pts_us, keyframe, config, (width, height));
        answer_code(answer, percent)
    })
}

/// The phone stopped the camera: 1 the user stopped it, 2 they said no,
/// 4 it failed, 5 the app left the screen.
#[no_mangle]
pub extern "C" fn tawam_ios_camera_stopped(reason: i32) {
    catch((), || {
        let reason = v1::MediaStopReason::try_from(reason).unwrap_or(v1::MediaStopReason::User);
        if let Ok(core) = phone_core::get() {
            core.camera_stopped(reason);
        }
    });
}

static LEFTOVER: Mutex<Vec<CameraCommand>> = Mutex::new(Vec::new());

fn next_command() -> Option<CameraCommand> {
    let mut leftover = LEFTOVER.lock().expect("lock");
    if leftover.is_empty() {
        leftover.extend(phone_core::take_camera_commands());
    }
    (!leftover.is_empty()).then(|| leftover.remove(0))
}

/// Kind, desktop name, longest side and camera, as the header says.
fn fields(command: &CameraCommand) -> (i32, Option<&str>, u32, i32) {
    match command {
        CameraCommand::Ask {
            desktop,
            max_size,
            facing,
            ..
        } => (ASK, Some(desktop.as_str()), *max_size, *facing as i32),
        CameraCommand::Stop => (STOP, None, 0, 0),
        CameraCommand::Switch(facing) => (SWITCH, None, 0, *facing as i32),
    }
}

fn answer_code(answer: FrameAnswer, percent: u32) -> i32 {
    answer as i32 | (percent.min(100) as i32) << 8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_map_to_the_header_kinds() {
        let ask = CameraCommand::Ask {
            desktop_id: "ab".into(),
            desktop: "Workstation".into(),
            max_size: 1280,
            facing: v1::CameraFacing::Front,
        };
        assert_eq!(fields(&ask), (0, Some("Workstation"), 1280, 2));
        assert_eq!(fields(&CameraCommand::Stop), (1, None, 0, 0));
        assert_eq!(
            fields(&CameraCommand::Switch(v1::CameraFacing::Back)),
            (2, None, 0, 1)
        );
    }

    #[test]
    fn answers_carry_the_bitrate() {
        assert_eq!(answer_code(FrameAnswer::Sent, 0), 0);
        assert_eq!(answer_code(FrameAnswer::Keyframe, 0), 1);
        assert_eq!(answer_code(FrameAnswer::Stop, 0), 2);
        assert_eq!(answer_code(FrameAnswer::Sent, 75), 75 << 8);
        assert_eq!(answer_code(FrameAnswer::Keyframe, 10), 1 | 10 << 8);
    }

    #[test]
    fn stop_reasons_match_the_header() {
        assert_eq!(v1::MediaStopReason::User as i32, 1);
        assert_eq!(v1::MediaStopReason::Denied as i32, 2);
        assert_eq!(v1::MediaStopReason::Failed as i32, 4);
        assert_eq!(v1::MediaStopReason::Background as i32, 5);
    }

    #[test]
    fn calls_without_a_core_are_safe() {
        // Whether or not another test started the core, bad input is harmless.
        let answer = unsafe { tawam_ios_camera_frame(std::ptr::null(), 0, 0, false, false, 0, 0) };
        assert!(answer == 0 || answer == 2);
        assert!(!unsafe {
            tawam_ios_take_camera(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        });
    }
}
