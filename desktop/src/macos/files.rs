//! File drop on macOS: the Downloads folder, NSWorkspace for opening or
//! showing what arrived, and NSOpenPanel for picking files or a folder.

use std::path::{Path, PathBuf};

use objc2_app_kit::NSWorkspace;
use objc2_foundation::{
    NSArray, NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask, NSString, NSURL,
};
use zbus::Connection;

/// The user's Downloads folder, plus `Tawam`.
pub fn receive_dir() -> PathBuf {
    downloads().join("Tawam")
}

fn downloads() -> PathBuf {
    let manager = NSFileManager::defaultManager();
    let urls = manager.URLsForDirectory_inDomains(
        NSSearchPathDirectory::DownloadsDirectory,
        NSSearchPathDomainMask::UserDomainMask,
    );
    urls.firstObject()
        .and_then(|url| url.path())
        .map(|p| PathBuf::from(p.to_string()))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Downloads")))
        .unwrap_or_default()
}

/// Free bytes on the disk that holds `path` (or its nearest existing parent).
pub fn free_space(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    let stat = rustix::fs::statvfs(existing).ok()?;
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// Opens a file or folder with the user's default app.
pub fn open(path: &Path) {
    if let Some(s) = path.to_str() {
        open_file(s);
    }
}

/// Opens `url` (already checked) in the default browser or mail app.
pub fn open_url(url: &str) {
    let ns = NSString::from_str(url);
    if let Some(nsurl) = NSURL::URLWithString(&ns) {
        let _ = NSWorkspace::sharedWorkspace().openURL(&nsurl);
    }
}

fn open_file(path: &str) {
    let ns = NSString::from_str(path);
    let url = NSURL::fileURLWithPath(&ns);
    let _ = NSWorkspace::sharedWorkspace().openURL(&url);
}

/// Shows files in the Finder, selected. There's no bus on macOS; `bus` is
/// for the signature Linux shares.
pub async fn show_in_folder(_bus: Option<&Connection>, paths: &[PathBuf]) {
    let urls: Vec<_> = paths
        .iter()
        .filter_map(|p| p.to_str())
        .map(|p| NSURL::fileURLWithPath(&NSString::from_str(p)))
        .collect();
    if urls.is_empty() {
        return;
    }
    let array = NSArray::from_retained_slice(&urls);
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&array);
}

/// Asks the user to pick files with the system's file dialog. Empty if they
/// cancelled.
pub async fn pick_files(_bus: Option<&Connection>, title: &str) -> zbus::Result<Vec<PathBuf>> {
    let title = title.to_string();
    tokio::task::spawn_blocking(move || dialog(&title, false, None))
        .await
        .map_err(|e| zbus::Error::Failure(e.to_string()))?
        .map_err(zbus::Error::Failure)
}

/// Asks the user to pick a folder. `None` if they cancelled.
pub async fn pick_folder(
    _bus: Option<&Connection>,
    title: &str,
    current: Option<&Path>,
) -> zbus::Result<Option<PathBuf>> {
    let title = title.to_string();
    let current = current.map(Path::to_path_buf);
    tokio::task::spawn_blocking(move || {
        dialog(&title, true, current.as_deref()).map(|paths| paths.into_iter().next())
    })
    .await
    .map_err(|e| zbus::Error::Failure(e.to_string()))?
    .map_err(zbus::Error::Failure)
}

fn dialog(title: &str, folder: bool, current: Option<&Path>) -> Result<Vec<PathBuf>, String> {
    if !crate::macos::gui::running() {
        return Err("the file chooser needs the Tawam app".into());
    }
    let title = title.to_string();
    let current = current.map(Path::to_path_buf);
    crate::macos::gui::on_main(move |mtm| {
        use objc2_app_kit::{NSApplication, NSModalResponseOK, NSOpenPanel};
        NSApplication::sharedApplication(mtm).activate();
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setTitle(Some(&NSString::from_str(&title)));
        panel.setCanChooseFiles(!folder);
        panel.setCanChooseDirectories(folder);
        panel.setAllowsMultipleSelection(!folder);
        if let Some(dir) = current.as_deref().and_then(|p| p.to_str()) {
            panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&NSString::from_str(dir))));
        }
        if panel.runModal() != NSModalResponseOK {
            return Vec::new();
        }
        panel
            .URLs()
            .to_vec()
            .into_iter()
            .filter_map(|url| url.path().map(|p| PathBuf::from(p.to_string())))
            .collect()
    })
    .ok_or_else(|| "the file chooser needs the Tawam app".into())
}
