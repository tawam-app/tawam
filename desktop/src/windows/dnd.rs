//! This desktop's Do Not Disturb on Windows: Focus assist, read, watched and
//! set so it can mirror the phone's (`tawam_core::dnd` has the rules), as
//! `src/dnd.rs` does Plasma's and GNOME's.
//!
//! Windows has no public API for it; this uses what the taskbar does, as
//! other apps that toggle it do. The mode is read from its WNF state (0 off,
//! 1 priority only, 2 alarms only), polled since nothing tells us of changes,
//! and set through the `QuietHoursSettings` service by naming a profile.
//! Tawam turns on Priority only, as the taskbar's switch does, and turns off
//! only what it turned on, as on Plasma.

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, IUnknown_Vtbl, PCWSTR};
use windows_core::interface;
use zbus::Connection;

/// What `Daemon::mirror_dnd` says when there's none.
pub const MISSING: &str = "Focus assist can't be reached";

/// `WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED`: Focus assist's mode.
const STATE: u64 = 0x0D83_063E_A3BF_1C75;
const SETTINGS: GUID = GUID::from_u128(0xF53321FA_34F8_4B7F_B9A3_361877CB94CF);
const UNRESTRICTED: &str = "Microsoft.QuietHoursProfile.Unrestricted";
const PRIORITY_ONLY: &str = "Microsoft.QuietHoursProfile.PriorityOnly";
/// How often the mode is read for changes.
const POLL: Duration = Duration::from_secs(2);

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryWnfStateData(
        state: *const u64,
        type_id: *const GUID,
        scope: *const c_void,
        stamp: *mut u32,
        buffer: *mut c_void,
        size: *mut u32,
    ) -> i32;
}

/// The settings service's interface: its slots after IUnknown's, which is
/// all that matters (the names are ours).
#[interface("6BFF4732-81EC-4FFB-AE67-B6C1BC29631F")]
unsafe trait IQuietHoursSettings: IUnknown {
    fn get_user_selected_profile(&self, profile: *mut windows::core::PWSTR) -> HRESULT;
    fn put_user_selected_profile(&self, profile: PCWSTR) -> HRESULT;
}

pub struct DesktopDnd {
    /// Whether the Focus assist that's on is ours to turn off.
    held: AtomicBool,
    /// One change at a time.
    setting: Mutex<()>,
}

impl DesktopDnd {
    /// Focus assist, if its mode can be read. `_bus` is for Linux.
    pub async fn detect(_bus: Option<&Connection>) -> Option<Self> {
        mode()?;
        Some(Self {
            held: AtomicBool::new(false),
            setting: Mutex::new(()),
        })
    }

    /// For the log: which kind of DND this is.
    pub fn kind(&self) -> &'static str {
        "Focus assist"
    }

    /// Whether DND is on now.
    pub async fn get(&self) -> Option<bool> {
        mode().map(|m| m != 0)
    }

    /// Calls `on_change` with each new reading until `tawamd` ends.
    pub fn watch(&self, on_change: impl Fn(bool) + Send + 'static) {
        tokio::spawn(async move {
            let mut last = mode().map(|m| m != 0);
            loop {
                tokio::time::sleep(POLL).await;
                let now = mode().map(|m| m != 0);
                if now != last
                    && let Some(on) = now
                {
                    on_change(on);
                }
                last = now.or(last);
            }
        });
    }

    /// Turns DND on (if it's off) or off (if Tawam turned it on).
    /// `_reason` is for Plasma, which shows it.
    pub async fn set(&self, on: bool, _reason: &str) -> Result<(), String> {
        let _one = self.setting.lock().expect("lock");
        let current = mode().ok_or(MISSING)? != 0;
        match (on, current) {
            (true, false) => {
                put_profile(PRIORITY_ONLY)?;
                self.held.store(true, Ordering::Relaxed);
            }
            (false, true) if self.held.swap(false, Ordering::Relaxed) => {
                put_profile(UNRESTRICTED)?;
            }
            (false, false) => self.held.store(false, Ordering::Relaxed),
            _ => {}
        }
        Ok(())
    }

    /// Drops the Focus assist Tawam turned on, if it's still on; for when the
    /// user stops mirroring.
    pub fn release(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let held = self.held.swap(false, Ordering::Relaxed);
        async move {
            if held && mode().is_some_and(|m| m != 0) {
                let _ = put_profile(UNRESTRICTED);
            }
        }
    }
}

/// Focus assist's mode: 0 off, 1 priority only, 2 alarms only.
fn mode() -> Option<u32> {
    let mut stamp = 0u32;
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        NtQueryWnfStateData(
            &STATE,
            std::ptr::null(),
            std::ptr::null(),
            &mut stamp,
            (&raw mut value).cast(),
            &mut size,
        )
    };
    (status >= 0 && size >= 4).then_some(value)
}

/// Picks Focus assist's profile, as the taskbar does.
fn put_profile(profile: &str) -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let settings: IQuietHoursSettings =
            CoCreateInstance(&SETTINGS, None, CLSCTX_LOCAL_SERVER).map_err(|e| e.to_string())?;
        let profile = HSTRING::from(profile);
        settings
            .put_user_selected_profile(PCWSTR(profile.as_ptr()))
            .ok()
            .map_err(|e| e.to_string())
    }
}
