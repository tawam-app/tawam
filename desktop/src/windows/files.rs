//! File drop on Windows: the Downloads folder, the system's file dialogs,
//! and Explorer for opening or showing what arrived.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Downloads, FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog,
    IFileOpenDialog, IShellItem, KF_FLAG_DEFAULT, SHCreateItemFromParsingName,
    SHGetKnownFolderPath, SIGDN_FILESYSPATH, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PWSTR, w};
use zbus::Connection;

/// The user's Downloads folder (wherever they moved it), plus `Tawam`.
pub fn receive_dir() -> PathBuf {
    let downloads = unsafe { SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None) }
        .ok()
        .and_then(take_string)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Downloads")))
        .unwrap_or_default();
    downloads.join("Tawam")
}

/// Free bytes on the disk that holds `path` (or its nearest existing parent).
pub fn free_space(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(existing), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Opens a file or folder with the user's default app.
pub fn open(path: &Path) {
    shell_open(&path.display().to_string());
}

/// Opens a file, folder or link the way double-clicking it would.
pub(crate) fn shell_open(target: &str) {
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(target),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

/// Shows the first file selected in Explorer. There's no bus on Windows;
/// `bus` is for the signature Linux shares.
pub async fn show_in_folder(_bus: Option<&Connection>, paths: &[PathBuf]) {
    let Some(first) = paths.first() else {
        return;
    };
    // explorer wants the path quoted after the comma, which Command won't do.
    let _ = std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", first.display()))
        .spawn();
}

/// Asks the user to pick files with the system's file dialog. Empty if they
/// cancelled.
pub async fn pick_files(_bus: Option<&Connection>, title: &str) -> zbus::Result<Vec<PathBuf>> {
    let title = title.to_string();
    tokio::task::spawn_blocking(move || dialog(&title, false, None))
        .await
        .map_err(|e| zbus::Error::Failure(e.to_string()))?
        .map_err(|e| zbus::Error::Failure(e.to_string()))
}

/// Asks the user to pick a folder, starting in `current`. `None` if they
/// cancelled.
pub async fn pick_folder(
    _bus: Option<&Connection>,
    title: &str,
    current: Option<&Path>,
) -> zbus::Result<Option<PathBuf>> {
    let title = title.to_string();
    let current = current.map(Path::to_path_buf);
    tokio::task::spawn_blocking(move || dialog(&title, true, current.as_deref()))
        .await
        .map_err(|e| zbus::Error::Failure(e.to_string()))?
        .map(|paths| paths.into_iter().next())
        .map_err(|e| zbus::Error::Failure(e.to_string()))
}

/// The Open dialog, for files or one folder, on this (blocking) thread.
fn dialog(
    title: &str,
    folder: bool,
    current: Option<&Path>,
) -> windows::core::Result<Vec<PathBuf>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let options = dialog.GetOptions()?
                | FOS_FORCEFILESYSTEM
                | if folder {
                    FOS_PICKFOLDERS
                } else {
                    FOS_ALLOWMULTISELECT
                };
            dialog.SetOptions(options)?;
            dialog.SetTitle(&HSTRING::from(title))?;
            dialog.SetOkButtonLabel(if folder { w!("Choose") } else { w!("Send") })?;
            if let Some(current) = current.filter(|c| c.is_dir()) {
                let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(current), None)?;
                dialog.SetFolder(&item)?;
            }
            // Cancelled comes back as an error; that's an empty choice.
            if dialog.Show(None).is_err() {
                return Ok(Vec::new());
            }
            let items = dialog.GetResults()?;
            let mut paths = Vec::new();
            for i in 0..items.GetCount()? {
                let item = items.GetItemAt(i)?;
                if let Some(path) = take_string(item.GetDisplayName(SIGDN_FILESYSPATH)?) {
                    paths.push(PathBuf::from(path));
                }
            }
            Ok(paths)
        })();
        CoUninitialize();
        result
    }
}

/// A string the shell allocated, freed.
pub(crate) fn take_string(p: PWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let s = unsafe { p.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}
