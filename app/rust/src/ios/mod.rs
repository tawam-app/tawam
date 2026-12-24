//! C ABI for the iOS app (`tawam_ios.h`). Calls never block: each one hands
//! work to the core and returns. No panic crosses this boundary.
//!
//! Files, links, clipboard and socket rebind live in [`transfer`]; battery and
//! phone controls in [`controls`]; the camera as a webcam in [`camera`]; the
//! screen, sent by the broadcast extension, in [`screen`].

mod camera;
mod controls;
mod screen;
mod transfer;

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use tawam_core::discovery::{parse_manual_address, sort_addrs, DiscoveredDesktop};
use tawam_core::identity::{IdentityError, KeySealer, Zeroizing};
use tawam_core::Platform;

use crate::api::phone::{LinkState, PhoneState};
use crate::phone_core;

/// Seal or unseal: see `tawam_ios.h`.
pub type CryptFn = unsafe extern "C" fn(
    ctx: *mut std::ffi::c_void,
    input: *const u8,
    input_len: usize,
    output: *mut *mut u8,
    output_len: *mut usize,
    error: *mut *mut c_char,
) -> i32;

/// State callback: see `tawam_ios.h`.
pub type StateFn =
    unsafe extern "C" fn(ctx: *mut std::ffi::c_void, link: i32, desktop_name: *const c_char);

/// Starts the core (or finds it running), the device key sealed by `seal` /
/// `unseal`. Returns null on success, else a string the caller must free.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_start(
    data_dir: *const c_char,
    device_name: *const c_char,
    sealer_ctx: *mut std::ffi::c_void,
    seal: Option<CryptFn>,
    unseal: Option<CryptFn>,
) -> *mut c_char {
    catch(ptr::null_mut(), || {
        let result = (|| {
            let data_dir = utf8(data_dir).ok_or_else(|| anyhow::anyhow!("data dir missing"))?;
            let device_name =
                utf8(device_name).ok_or_else(|| anyhow::anyhow!("device name missing"))?;
            let seal = seal.ok_or_else(|| anyhow::anyhow!("seal callback missing"))?;
            let unseal = unseal.ok_or_else(|| anyhow::anyhow!("unseal callback missing"))?;
            let sealer = CallbackSealer {
                ctx: sealer_ctx as usize,
                seal,
                unseal,
            };
            phone_core::start(Path::new(&data_dir), &device_name, sealer, Platform::Ios)?;
            anyhow::Ok(())
        })();
        match result {
            Ok(()) => ptr::null_mut(),
            Err(e) => error_string(&format!("{e:#}")),
        }
    })
}

/// Frees a string [`tawam_ios_start`] returned.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_free_string(s: *mut c_char) {
    catch((), || {
        if !s.is_null() {
            drop(CString::from_raw(s));
        }
    });
}

#[no_mangle]
pub extern "C" fn tawam_ios_nudge() {
    catch((), || {
        if let Ok(core) = phone_core::get() {
            core.nudge("network changed");
        }
    });
}

#[no_mangle]
pub extern "C" fn tawam_ios_is_paired() -> bool {
    catch(false, || {
        phone_core::get()
            .map(|core| core.is_paired())
            .unwrap_or(false)
    })
}

/// A paired desktop, for [`tawam_ios_desktops`]: its ID and name, borrowed
/// for the call, and whether it's connected.
pub type DesktopFn = unsafe extern "C" fn(
    ctx: *mut std::ffi::c_void,
    id: *const c_char,
    name: *const c_char,
    connected: bool,
);

/// Calls `cb` once for each paired desktop, in the order they were paired,
/// before returning. Returns how many there are.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_desktops(
    ctx: *mut std::ffi::c_void,
    cb: Option<DesktopFn>,
) -> usize {
    catch(0, || {
        let desktops = phone_core::state().desktops;
        if let Some(cb) = cb {
            for d in &desktops {
                let (id, name) = (c_string(&d.info.id), c_string(&d.info.name));
                let connected = d.link == LinkState::Connected;
                unsafe { cb(ctx, id.as_ptr(), name.as_ptr(), connected) };
            }
        }
        desktops.len()
    })
}

/// Replaces the state callback; `cb` null removes it. The callback is invoked
/// with the current state from a thread of its own.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_set_state_callback(
    ctx: *mut std::ffi::c_void,
    cb: Option<StateFn>,
) {
    catch((), || {
        let generation = STATE_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let Some(cb) = cb else {
            return;
        };
        let ctx = ctx as usize;
        std::thread::Builder::new()
            .name("tawam-ios-state".into())
            .spawn(move || notify_loop(ctx, cb, generation))
            .ok();
    });
}

/// A desktop the platform resolved. Addresses that don't parse are dropped.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_feed_desktop(
    short_id: *const c_char,
    name: *const c_char,
    platform: *const c_char,
    protocol_version: u32,
    addrs: *const *const c_char,
    n_addrs: usize,
) {
    catch((), || {
        let Some(short_id) = utf8(short_id).filter(|s| !s.is_empty()) else {
            return;
        };
        let name = utf8(name).unwrap_or_default();
        let mut parsed = Vec::new();
        if !addrs.is_null() {
            for i in 0..n_addrs {
                let ptr = *addrs.add(i);
                if let Some(text) = utf8(ptr) {
                    if let Ok(addr) = parse_manual_address(&text) {
                        parsed.push(addr);
                    }
                }
            }
        }
        sort_addrs(&mut parsed);
        if parsed.is_empty() {
            return;
        }
        let mut txt = HashMap::from([
            ("id".into(), short_id),
            ("n".into(), name),
            ("v".into(), protocol_version.to_string()),
        ]);
        if let Some(tag) = utf8(platform).filter(|s| !s.is_empty()) {
            txt.insert("t".into(), tag);
        }
        if let Some(desktop) = DiscoveredDesktop::from_txt(&txt, parsed) {
            tawam_core::discovery::feed(desktop);
        }
    });
}

/// A desktop that stopped announcing itself.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_desktop_gone(short_id: *const c_char) {
    catch((), || {
        if let Some(short_id) = utf8(short_id) {
            tawam_core::discovery::feed_gone(&short_id);
        }
    });
}

/// Seals the device key with callbacks into Swift (`DeviceKey.swift`).
struct CallbackSealer {
    /// Pointer as an integer so the sealer is `Send`.
    ctx: usize,
    seal: CryptFn,
    unseal: CryptFn,
}

// The callbacks and ctx are process-lifetime and documented as thread-safe.
unsafe impl Send for CallbackSealer {}
unsafe impl Sync for CallbackSealer {}

impl CallbackSealer {
    fn call(&self, f: CryptFn, input: &[u8]) -> Result<Zeroizing<Vec<u8>>, IdentityError> {
        let failed = |e: String| IdentityError::Keystore(format!("iOS Keychain: {e}"));
        let mut output: *mut u8 = ptr::null_mut();
        let mut output_len: usize = 0;
        let mut error: *mut c_char = ptr::null_mut();
        let rc = unsafe {
            f(
                self.ctx as *mut std::ffi::c_void,
                input.as_ptr(),
                input.len(),
                &mut output,
                &mut output_len,
                &mut error,
            )
        };
        let err = take_c_string(error);
        let bytes = take_bytes(output, output_len);
        match (rc, bytes, err) {
            (0, Some(bytes), _) => Ok(bytes),
            (_, _, Some(err)) => Err(failed(err)),
            _ => Err(failed("no result".into())),
        }
    }
}

impl KeySealer for CallbackSealer {
    fn seal(&self, key: &[u8]) -> Result<Vec<u8>, IdentityError> {
        Ok(self.call(self.seal, key)?.to_vec())
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, IdentityError> {
        self.call(self.unseal, sealed)
    }
}

static STATE_GENERATION: AtomicU64 = AtomicU64::new(0);
static STATE_LOCK: Mutex<()> = Mutex::new(());

fn notify_loop(ctx: usize, cb: StateFn, generation: u64) {
    let mut states = phone_core::subscribe();
    let Ok(waiter) = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    else {
        return;
    };
    let mut last: Option<PhoneState> = None;
    loop {
        if STATE_GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        let state = states.borrow_and_update().clone();
        if last.as_ref() != Some(&state) {
            call_on_state(ctx, cb, &state);
            last = Some(state);
        }
        let woke = waiter.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), states.changed()).await
        });
        if matches!(woke, Ok(Err(_))) {
            return;
        }
    }
}

/// The state callback speaks of one desktop: the first paired.
fn call_on_state(ctx: usize, cb: StateFn, state: &PhoneState) {
    let _guard = STATE_LOCK.lock().expect("state lock");
    let first = state.desktops.first();
    let link: i32 = match first.map_or(LinkState::Idle, |d| d.link) {
        LinkState::Idle => 0,
        LinkState::Searching => 1,
        LinkState::Connected => 2,
        LinkState::Refused => 3,
    };
    let name = first.map(|d| c_string(&d.info.name));
    let name_ptr = name.as_ref().map(|s| s.as_ptr()).unwrap_or(ptr::null());
    unsafe { cb(ctx as *mut std::ffi::c_void, link, name_ptr) };
}

pub(crate) fn utf8(s: *const c_char) -> Option<String> {
    if s.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(s) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

/// `text` for a callback; a NUL in a desktop's name can't end it early.
pub(crate) fn c_string(text: &str) -> CString {
    CString::new(text.replace('\0', " ")).unwrap_or_default()
}

pub(crate) fn error_string(text: &str) -> *mut c_char {
    CString::new(text.replace('\0', " "))
        .map(CString::into_raw)
        .unwrap_or(ptr::null_mut())
}

/// Copies a malloc'd C string from a callback, then frees and forgets it.
fn take_c_string(s: *mut c_char) -> Option<String> {
    if s.is_null() {
        return None;
    }
    let text = unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned();
    unsafe { libc_free(s.cast()) };
    Some(text)
}

/// Copies a malloc'd buffer from a callback, zeros it, then frees it.
fn take_bytes(ptr: *mut u8, len: usize) -> Option<Zeroizing<Vec<u8>>> {
    if ptr.is_null() {
        return None;
    }
    let bytes = if len == 0 {
        Zeroizing::new(Vec::new())
    } else {
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        Zeroizing::new(slice.to_vec())
    };
    if len > 0 {
        unsafe { ptr::write_bytes(ptr, 0, len) };
    }
    unsafe { libc_free(ptr.cast()) };
    Some(bytes)
}

unsafe fn libc_free(ptr: *mut std::ffi::c_void) {
    unsafe extern "C" {
        fn free(ptr: *mut std::ffi::c_void);
    }
    unsafe { free(ptr) };
}

pub(crate) fn catch<T>(on_panic: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(on_panic)
}
