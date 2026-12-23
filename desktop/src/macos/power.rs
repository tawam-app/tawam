//! Locking and sleeping this Mac, and the MAC addresses a magic packet could
//! wake it through.

use std::ffi::CString;

/// Locks the screen through `login.framework`'s `SACLockScreenImmediate`,
/// which has no public replacement. Whether the symbol was found and called.
pub fn lock() -> bool {
    let path = CString::new("/System/Library/PrivateFrameworks/login.framework/login").unwrap();
    // SAFETY: dlopen/dlsym of a system framework; the symbol, if present, is
    // `void SACLockScreenImmediate(void)`.
    unsafe {
        let lib = libc::dlopen(path.as_ptr(), libc::RTLD_LAZY);
        if lib.is_null() {
            return false;
        }
        let name = CString::new("SACLockScreenImmediate").unwrap();
        let sym = libc::dlsym(lib, name.as_ptr());
        if sym.is_null() {
            libc::dlclose(lib);
            return false;
        }
        let lock: extern "C" fn() = std::mem::transmute(sym);
        lock();
        libc::dlclose(lib);
        true
    }
}

/// Puts the Mac to sleep. IOKit's `IOPMSleepSystem` is the public call;
/// it can fail without the right entitlement, in which case this is false.
pub fn sleep() -> bool {
    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPMFindPowerManagement(master_device_port: u32) -> u32;
        fn IOPMSleepSystem(fb: u32) -> i32;
        fn IOServiceClose(connect: u32) -> i32;
    }
    const MACH_PORT_NULL: u32 = 0;
    // SAFETY: IOKit power-management calls with the documented arguments.
    unsafe {
        let fb = IOPMFindPowerManagement(MACH_PORT_NULL);
        if fb == 0 {
            return false;
        }
        let ok = IOPMSleepSystem(fb) == 0;
        let _ = IOServiceClose(fb);
        ok
    }
}

/// MAC addresses of the Mac's Ethernet and Wi-Fi cards (`en0`, `en1`...),
/// leaving out VPNs, bridges, AirDrop's `awdl0` and the like.
pub fn mac_addresses() -> Vec<String> {
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs allocates a list we free with freeifaddrs.
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cur = ifap;
    while !cur.is_null() {
        // SAFETY: `cur` is in the list getifaddrs returned.
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_addr.is_null()
                && (*ifa.ifa_addr).sa_family as i32 == libc::AF_LINK
                && !ifa.ifa_name.is_null()
                && std::ffi::CStr::from_ptr(ifa.ifa_name)
                    .to_bytes()
                    .starts_with(b"en")
                && let Some(mac) = mac_from_sdl(ifa.ifa_addr)
                && mac != "00:00:00:00:00:00"
                && !out.contains(&mac)
            {
                out.push(mac);
            }
            cur = ifa.ifa_next;
        }
    }
    // SAFETY: `ifap` is from a successful getifaddrs.
    unsafe { libc::freeifaddrs(ifap) };
    out
}

/// The MAC in an `AF_LINK` `sockaddr_dl`.
fn mac_from_sdl(addr: *const libc::sockaddr) -> Option<String> {
    // sockaddr_dl: sdl_len, sdl_family, sdl_index, sdl_type, sdl_nlen,
    // sdl_alen, sdl_slen, sdl_data[12]
    #[repr(C)]
    struct SockaddrDl {
        sdl_len: u8,
        sdl_family: u8,
        sdl_index: u16,
        sdl_type: u8,
        sdl_nlen: u8,
        sdl_alen: u8,
        sdl_slen: u8,
        sdl_data: [u8; 12],
    }
    // SAFETY: the caller checked AF_LINK, so `addr` is a sockaddr_dl.
    let sdl = unsafe { &*addr.cast::<SockaddrDl>() };
    if sdl.sdl_alen != 6 {
        return None;
    }
    let nlen = sdl.sdl_nlen as usize;
    if nlen + 6 > sdl.sdl_data.len() {
        // Name longer than the inline data: read past sdl_data. Rare.
        return mac_from_long(addr, nlen);
    }
    let bytes = &sdl.sdl_data[nlen..nlen + 6];
    Some(format_mac(bytes))
}

fn mac_from_long(addr: *const libc::sockaddr, nlen: usize) -> Option<String> {
    // SAFETY: AF_LINK sockaddr; MAC follows the interface name in sdl_data,
    // which for long names extends past the struct's 12 bytes.
    let base = unsafe { addr.cast::<u8>().add(8 + nlen) };
    let mut bytes = [0u8; 6];
    // SAFETY: 6 bytes of hardware address as the kernel wrote them.
    unsafe { std::ptr::copy_nonoverlapping(base, bytes.as_mut_ptr(), 6) };
    Some(format_mac(&bytes))
}

fn format_mac(bytes: &[u8]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    )
}
