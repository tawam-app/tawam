//! Battery and phone controls for the iOS app. Commands wait
//! in a queue; a wake callback tells Swift to drain it. Calls never block.
//! No panic crosses this boundary.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use tawam_core::phone_controls::Command;
use tawam_core::protocol::v1;
use tokio::sync::watch;

use crate::phone_core;

use super::catch;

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

/// Replaces the command wake callback; `cb` null removes it. The callback
/// runs on a core thread when a control, camera or screen command is
/// waiting, and once at the start so anything already queued is not missed.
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
        let queues = [
            (
                "tawam-ios-commands",
                phone_core::subscribe_control_commands(),
            ),
            ("tawam-ios-camera", phone_core::subscribe_mirror()),
        ];
        for (name, wake) in queues {
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || command_loop(wake, ctx, cb, generation))
                .ok();
        }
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

static LEFTOVER_CONTROLS: Mutex<Vec<Command>> = Mutex::new(Vec::new());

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

fn command_loop(mut controls: watch::Receiver<u64>, ctx: usize, cb: WakeFn, generation: u64) {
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
            tokio::time::timeout(std::time::Duration::from_secs(5), controls.changed()).await
        });
        match woke {
            Ok(Ok(())) if COMMAND_GENERATION.load(Ordering::SeqCst) == generation => {
                wake_swift(ctx, cb);
            }
            Ok(Err(_)) => return,
            // Only time to look at the generation again.
            _ => {}
        }
    }
}

fn wake_swift(ctx: usize, cb: WakeFn) {
    let _guard = COMMAND_LOCK.lock().expect("command lock");
    unsafe { cb(ctx as *mut std::ffi::c_void) };
}
