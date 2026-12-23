//! macOS' side of the platform modules: what `lib.rs` swaps in for the Linux
//! ones, and what they share.

use std::ffi::CStr;

pub mod files;
pub mod gui;
pub mod power;

/// The computer name from System Settings (`SCDynamicStoreCopyComputerName`),
/// else the hostname.
pub fn computer_name() -> Option<String> {
    sc_computer_name().or_else(hostname)
}

fn hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is ours and `gethostname` writes at most its length,
    // including a trailing NUL on success.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
    if !ok {
        return None;
    }
    let name = CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn sc_computer_name() -> Option<String> {
    #[link(name = "SystemConfiguration", kind = "framework")]
    unsafe extern "C" {
        fn SCDynamicStoreCopyComputerName(
            store: *const std::ffi::c_void,
            name_encoding: *mut u32,
        ) -> *const std::ffi::c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringGetCString(
            the_string: *const std::ffi::c_void,
            buffer: *mut u8,
            buffer_size: isize,
            encoding: u32,
        ) -> u8;
        fn CFRelease(cf: *const std::ffi::c_void);
    }
    const UTF8: u32 = 0x0800_0100;
    // SAFETY: a null store is the default; the Copy rule gives us a CFString
    // we must release.
    let cf = unsafe { SCDynamicStoreCopyComputerName(std::ptr::null(), std::ptr::null_mut()) };
    if cf.is_null() {
        return None;
    }
    let mut buf = [0u8; 256];
    // SAFETY: `cf` is a CFString from the call above; `buf` is ours.
    let ok = unsafe { CFStringGetCString(cf, buf.as_mut_ptr(), buf.len() as isize, UTF8) } != 0;
    // SAFETY: we own `cf`.
    unsafe { CFRelease(cf) };
    if !ok {
        return None;
    }
    let name = CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}
