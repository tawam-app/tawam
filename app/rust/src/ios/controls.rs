//! Battery, phone controls and `tel:` links for the iOS app. Commands wait
//! in a queue; a wake callback tells Swift to drain it. Calls never block.
//! No panic crosses this boundary.

use std::ffi::CString;
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use tawam_core::links;
use tawam_core::phone_controls::Command;
use tawam_core::protocol::v1;

use crate::phone_core;

/// Wake callback: see `tawam_ios.h`.
pub type WakeFn = unsafe extern "C" fn(ctx: *mut std::ffi::c_void);

/// The phone's battery as UIDevice read it. Percent over 100 is dropped.
#[no_mangle]
pub extern "C" fn tawam_ios_battery_changed(percent: u32, charging: bool) {
    catch((), || {
        if let Ok(core) = phone_core::get() {
            core.battery_changed(percent, charging);
        }
    });
}

/// The phone's controls as read now. iPhone has no ringer or media volume:
/// ringer stays unspecified and `media_volume_available` is false.
/// `brightness` is 0–100, or negative if it can't be read.
#[no_mangle]
pub extern "C" fn tawam_ios_phone_controls_changed(
    torch_available: bool,
    torch: bool,
    brightness: i32,
    ringing: bool,
) {
    catch((), || {
        if let Ok(core) = phone_core::get() {
            core.phone_controls_changed(v1::PhoneControls {
                allowed: false,
                ringer: v1::RingerMode::Unspecified as i32,
                media_volume: 0,
                torch_available,
                torch,
                brightness: u32::try_from(brightness).ok(),
                ringing,
                media_volume_available: Some(false),
            });
        }
    });
}

/// Whether `url` is a `tel:` link the core would let the phone open.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_tel_link_ok(url: *const c_char) -> bool {
    catch(false, || {
        utf8(url).as_deref().and_then(links::call_link).is_some()
    })
}

/// Replaces the command wake callback; `cb` null removes it. The callback
/// runs on a core thread when a control or a `tel:` link is waiting, and
/// once at the start so anything already queued is not missed.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_set_command_callback(
    ctx: *mut std::ffi::c_void,
    cb: Option<WakeFn>,
) {
    catch((), || {
        let generation = COMMAND_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let Some(cb) = cb else {
            return;
        };
        let ctx = ctx as usize;
        std::thread::Builder::new()
            .name("tawam-ios-commands".into())
            .spawn(move || command_loop(ctx, cb, generation))
            .ok();
    });
}

/// The next control command: true if `kind` and `value` were filled.
/// Kinds match Android's `PhoneControls.KIND_*`: 0 ring, 1 ringer, 2 media
/// volume, 3 torch, 4 brightness. iPhone ignores 1 and 2.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_take_control(kind: *mut i32, value: *mut i32) -> bool {
    catch(false, || {
        if kind.is_null() || value.is_null() {
            return false;
        }
        let Some(command) = next_control() else {
            return false;
        };
        let (k, v) = command_kind(command);
        unsafe {
            *kind = k;
            *value = v;
        }
        true
    })
}

/// The next `tel:` link from the desktop, or null. Other links stay queued.
/// The caller frees the string with [`super::tawam_ios_free_string`].
#[no_mangle]
pub extern "C" fn tawam_ios_take_tel() -> *mut c_char {
    catch(ptr::null_mut(), || match next_tel() {
        Some(url) => CString::new(url.replace('\0', " "))
            .map(CString::into_raw)
            .unwrap_or(ptr::null_mut()),
        None => ptr::null_mut(),
    })
}

static LEFTOVER_CONTROLS: Mutex<Vec<Command>> = Mutex::new(Vec::new());
static LEFTOVER_TEL: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn next_control() -> Option<Command> {
    let mut leftover = LEFTOVER_CONTROLS.lock().expect("lock");
    if leftover.is_empty() {
        leftover.extend(phone_core::take_control_commands());
    }
    if leftover.is_empty() {
        None
    } else {
        Some(leftover.remove(0))
    }
}

fn next_tel() -> Option<String> {
    let mut leftover = LEFTOVER_TEL.lock().expect("lock");
    if leftover.is_empty() {
        leftover.extend(phone_core::take_tel_links());
    }
    if leftover.is_empty() {
        None
    } else {
        Some(leftover.remove(0))
    }
}

fn command_kind(command: Command) -> (i32, i32) {
    match command {
        Command::Ring(on) => (0, i32::from(on)),
        Command::Ringer(mode) => (1, mode as i32),
        Command::MediaVolume(percent) => (2, percent as i32),
        Command::Torch(on) => (3, i32::from(on)),
        Command::Brightness(percent) => (4, percent as i32),
    }
}

static COMMAND_GENERATION: AtomicU64 = AtomicU64::new(0);
static COMMAND_LOCK: Mutex<()> = Mutex::new(());

fn command_loop(ctx: usize, cb: WakeFn, generation: u64) {
    let mut controls = phone_core::subscribe_control_commands();
    let mut links = phone_core::subscribe_links();
    let Ok(waiter) = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    else {
        return;
    };
    // Drain anything that arrived before Swift registered.
    wake_swift(ctx, cb);
    loop {
        if COMMAND_GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        let woke = waiter.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                tokio::select! {
                    changed = controls.changed() => changed.is_ok(),
                    changed = links.changed() => changed.is_ok(),
                }
            })
            .await
        });
        match woke {
            Ok(true) if COMMAND_GENERATION.load(Ordering::SeqCst) == generation => {
                wake_swift(ctx, cb);
            }
            Ok(false) => return,
            // Only time to look at the generation again.
            _ => {}
        }
    }
}

fn wake_swift(ctx: usize, cb: WakeFn) {
    let _guard = COMMAND_LOCK.lock().expect("command lock");
    unsafe { cb(ctx as *mut std::ffi::c_void) };
}

fn utf8(s: *const c_char) -> Option<String> {
    if s.is_null() {
        return None;
    }
    unsafe { std::ffi::CStr::from_ptr(s) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

fn catch<T>(on_panic: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(on_panic)
}
