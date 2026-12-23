//! File drop on macOS: the Downloads folder, NSWorkspace for opening or
//! showing what arrived. Picking files needs the Tawam window, which isn't
//! here yet.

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

/// Picking files needs the Tawam window (a file dialog), which this daemon
/// slice doesn't have.
pub async fn pick_files(_bus: Option<&Connection>, _title: &str) -> zbus::Result<Vec<PathBuf>> {
    Err(zbus::Error::Failure(
        "the file chooser isn't available until the Tawam window ships".into(),
    ))
}

/// Picking a folder needs the Tawam window, which this daemon slice doesn't
/// have.
pub async fn pick_folder(
    _bus: Option<&Connection>,
    _title: &str,
    _current: Option<&Path>,
) -> zbus::Result<Option<PathBuf>> {
    Err(zbus::Error::Failure(
        "the file chooser isn't available until the Tawam window ships".into(),
    ))
}
