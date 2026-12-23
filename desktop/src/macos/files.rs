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
    dialog(title, false, None).await
}

/// Asks the user to pick a folder. `None` if they cancelled.
pub async fn pick_folder(
    _bus: Option<&Connection>,
    title: &str,
    current: Option<&Path>,
) -> zbus::Result<Option<PathBuf>> {
    Ok(dialog(title, true, current).await?.into_iter().next())
}

/// Not modal: `runModal` would hold the main thread, and with it the menu bar
/// and notifications, until the user picked something.
async fn dialog(title: &str, folder: bool, current: Option<&Path>) -> zbus::Result<Vec<PathBuf>> {
    use block2::RcBlock;
    use objc2_app_kit::{NSApplication, NSModalResponse, NSModalResponseOK, NSOpenPanel};

    if !crate::macos::gui::running() {
        return Err(zbus::Error::Failure(
            "the file chooser needs the Tawam app".into(),
        ));
    }
    let title = title.to_string();
    let current = current.map(Path::to_path_buf);
    let (tx, rx) = tokio::sync::oneshot::channel();
    crate::macos::gui::later(move |mtm| {
        // `activate` needs macOS 14, and without either the dialog can open
        // behind other apps' windows.
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        let panel = NSOpenPanel::openPanel(mtm);
        // Open dialogs have no title bar; the message is what's read.
        panel.setMessage(Some(&NSString::from_str(&title)));
        panel.setCanChooseFiles(!folder);
        panel.setCanChooseDirectories(folder);
        panel.setCanCreateDirectories(folder);
        panel.setAllowsMultipleSelection(!folder);
        if let Some(dir) = current.as_deref().and_then(|p| p.to_str()) {
            panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&NSString::from_str(dir))));
        }
        let tx = std::cell::Cell::new(Some(tx));
        let picked = panel.clone();
        let done = RcBlock::new(move |response: NSModalResponse| {
            let paths = if response == NSModalResponseOK {
                picked
                    .URLs()
                    .to_vec()
                    .into_iter()
                    .filter_map(|url| url.path().map(|p| PathBuf::from(p.to_string())))
                    .collect()
            } else {
                Vec::new()
            };
            if let Some(tx) = tx.take() {
                let _ = tx.send(paths);
            }
        });
        panel.beginWithCompletionHandler(&done);
    });
    // Dropped unanswered (quitting): the same as cancelled.
    Ok(rx.await.unwrap_or_default())
}
