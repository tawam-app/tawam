//! Windows' side of the platform modules: what `lib.rs` swaps in for the
//! Linux ones, and what they share.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::E_OUTOFMEMORY;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemAlloc, CoUninitialize, IPersistFile,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{HSTRING, Interface, PWSTR};

pub mod files;
pub mod toasts;

/// A `.lnk` file to write.
pub struct Shortcut<'a> {
    pub target: &'a Path,
    pub args: &'a str,
    pub description: &'a str,
    /// Ties the shortcut to an app ID: Windows 10 shows that app's toasts
    /// as banners only when a Start menu shortcut carries it.
    pub app_id: Option<&'a str>,
}

/// Writes `shortcut` at `file`, with the window's icon.
pub fn write_shortcut(file: &Path, shortcut: &Shortcut) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(shortcut.target))?;
            link.SetArguments(&HSTRING::from(shortcut.args))?;
            link.SetIconLocation(&HSTRING::from(window_exe().as_path()), 0)?;
            link.SetDescription(&HSTRING::from(shortcut.description))?;
            if let Some(app_id) = shortcut.app_id {
                // A VT_LPWSTR, its string from CoTaskMemAlloc: dropping the
                // PROPVARIANT frees it with CoTaskMemFree.
                let wide: Vec<u16> = app_id.encode_utf16().chain(Some(0)).collect();
                let bytes = wide.len() * 2;
                let copy = CoTaskMemAlloc(bytes) as *mut u16;
                if copy.is_null() {
                    return Err(windows::core::Error::from(E_OUTOFMEMORY));
                }
                std::ptr::copy_nonoverlapping(wide.as_ptr(), copy, wide.len());
                let mut value = PROPVARIANT::default();
                let inner = &mut *value.Anonymous.Anonymous;
                inner.vt = VT_LPWSTR;
                inner.Anonymous.pwszVal = PWSTR(copy);
                let store: IPropertyStore = link.cast()?;
                store.SetValue(&PKEY_AppUserModel_ID, &value)?;
                store.Commit()?;
            }
            link.cast::<IPersistFile>()?
                .Save(&HSTRING::from(file), true)
        })();
        CoUninitialize();
        result
    }
}

/// The window, `tawam.exe`, installed next to `tawamd.exe` (else this
/// program, for its icon at least).
pub fn window_exe() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let window = exe.with_file_name("tawam.exe");
    if window.exists() { window } else { exe }
}
