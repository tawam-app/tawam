//! The screen, sent by the broadcast extension, for the iOS app
//! (`tawam_ios.h`). Commands wait in a queue and wake Swift through the
//! command callback, like the camera's. Calls never block. No panic crosses
//! this boundary.

use std::ffi::{c_char, CStr, CString};
use std::sync::Mutex;

use tawam_core::identity::Zeroizing;
use tawam_core::protocol::v1;

use crate::phone_core::{self, ScreenCommand};

use super::{catch, error_string};

// Kinds for `tawam_ios_take_screen`.
const ASK: i32 = 0;
const GRANTED: i32 = 1;
const STOP: i32 = 2;

/// The next screen command: true if the out-parameters were filled. `*text`
/// is the desktop's name for an ask, the record for a grant, else null; the
/// caller frees it with `tawam_ios_free_secret`. For an ask `*desktop_id` is
/// the desktop's ID, freed with `tawam_ios_free_string`; else null.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_take_screen(
    kind: *mut i32,
    text: *mut *mut c_char,
    desktop_id: *mut *mut c_char,
    max_size: *mut u32,
) -> bool {
    catch(false, || {
        if kind.is_null() || text.is_null() || desktop_id.is_null() || max_size.is_null() {
            return false;
        }
        let Some(command) = next_command() else {
            return false;
        };
        let (k, t, size) = fields(&command);
        let id = match &command {
            ScreenCommand::Ask { desktop_id, .. } => Some(desktop_id.as_str()),
            _ => None,
        };
        unsafe {
            *kind = k;
            *text = t.map_or(std::ptr::null_mut(), secret_string);
            *desktop_id = id.map_or(std::ptr::null_mut(), error_string);
            *max_size = size;
        }
        true
    })
}

/// The user said yes: the core makes this session's key and names it to the
/// desktop.
#[no_mangle]
pub extern "C" fn tawam_ios_screen_accepted() {
    catch((), || {
        if let Ok(core) = phone_core::get() {
            core.screen_accepted();
        }
    });
}

/// The app ended the session: 1 the user stopped it, 2 they said no (or
/// didn't start the broadcast in time), 4 it failed, 5 the app wasn't on
/// screen.
#[no_mangle]
pub extern "C" fn tawam_ios_screen_stopped(reason: i32) {
    catch((), || {
        let reason = v1::MediaStopReason::try_from(reason).unwrap_or(v1::MediaStopReason::User);
        if let Ok(core) = phone_core::get() {
            core.screen_stopped(reason);
        }
    });
}

/// Frees a string from `tawam_ios_take_screen`, overwriting it first: a
/// record holds a private key.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_free_secret(text: *mut c_char) {
    catch((), || {
        if text.is_null() {
            return;
        }
        // SAFETY: from CString::into_raw in secret_string, freed once.
        let len = unsafe { CStr::from_ptr(text) }.to_bytes().len();
        // SAFETY: `len` bytes before the NUL are ours to write.
        unsafe { std::ptr::write_bytes(text, b'0', len) };
        // SAFETY: as above; same length, so CString's bookkeeping holds.
        drop(Zeroizing::new(
            unsafe { CString::from_raw(text) }.into_bytes(),
        ));
    });
}

/// A C string for Swift, made without copies left behind unwiped. Null if
/// `text` holds a NUL.
fn secret_string(text: &str) -> *mut c_char {
    let mut bytes = Vec::with_capacity(text.len() + 1);
    bytes.extend_from_slice(text.as_bytes());
    // The capacity fits the NUL: no reallocation leaves a copy.
    CString::new(bytes)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

static LEFTOVER: Mutex<Vec<ScreenCommand>> = Mutex::new(Vec::new());

fn next_command() -> Option<ScreenCommand> {
    let mut leftover = LEFTOVER.lock().expect("lock");
    if leftover.is_empty() {
        leftover.extend(phone_core::take_screen_commands());
    }
    (!leftover.is_empty()).then(|| leftover.remove(0))
}

/// Kind, text and longest side, as the header says.
fn fields(command: &ScreenCommand) -> (i32, Option<&str>, u32) {
    match command {
        ScreenCommand::Ask {
            desktop, max_size, ..
        } => (ASK, Some(desktop.as_str()), *max_size),
        ScreenCommand::Granted(record) => (GRANTED, Some(record.as_str()), 0),
        ScreenCommand::Stop => (STOP, None, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_map_to_the_header_kinds() {
        let ask = ScreenCommand::Ask {
            desktop_id: "ab".into(),
            desktop: "Workstation".into(),
            max_size: 1920,
        };
        assert_eq!(fields(&ask), (0, Some("Workstation"), 1920));
        let granted = ScreenCommand::Granted(Zeroizing::new("{}".into()));
        assert_eq!(fields(&granted), (1, Some("{}"), 0));
        assert_eq!(fields(&ScreenCommand::Stop), (2, None, 0));
    }

    #[test]
    fn secrets_are_freed_and_null_is_harmless() {
        unsafe {
            tawam_ios_free_secret(secret_string("{\"key\":\"00ff\"}"));
            assert!(secret_string("a\0b").is_null());
            tawam_ios_free_secret(std::ptr::null_mut());
            assert!(!tawam_ios_take_screen(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ));
        }
    }
}
