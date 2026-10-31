//! File drop on Linux: where received files go, picking files to send and
//! the download folder (the XDG file chooser portal), and opening or showing what arrived. The
//! transfers themselves are `tawam_core::transfer`. On Windows the same
//! functions are in `src/windows/files.rs`; gathering what to send is shared.

use std::io;
use std::path::{Path, PathBuf};

use tawam_core::files::MAX_DEPTH;
use tawam_core::transfer::LocalFile;

#[cfg(not(windows))]
pub use self::linux::*;
#[cfg(windows)]
pub use crate::win::files::*;

/// Most files one send may gather from folders.
const MAX_GATHERED: usize = 10_000;

/// The files to send for what the user picked: files as they are, folders
/// with everything in them (named `folder/sub/file`). Symlinks and special
/// files are skipped.
pub fn gather(paths: &[PathBuf]) -> io::Result<Vec<LocalFile>> {
    let mut out = Vec::new();
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
        add(path, name, 0, &mut out)?;
    }
    if out.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no files to send"));
    }
    Ok(out)
}

fn add(path: &Path, name: String, depth: usize, out: &mut Vec<LocalFile>) -> io::Result<()> {
    if out.len() >= MAX_GATHERED {
        return Err(io::Error::other(format!("more than {MAX_GATHERED} files")));
    }
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_file() {
        out.push(LocalFile::from_path(path, name)?);
    } else if meta.is_dir() && depth < MAX_DEPTH {
        let mut entries: Vec<_> = std::fs::read_dir(path)?.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let child = format!("{name}/{}", entry.file_name().to_string_lossy());
            add(&entry.path(), child, depth + 1, out)?;
        }
    }
    Ok(())
}

#[cfg(not(windows))]
mod linux {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
    use zbus::{Connection, proxy};

    /// The user's download folder (`XDG_DOWNLOAD_DIR` from `user-dirs.dirs`, else
    /// `~/Downloads`), plus `Tawam`.
    pub fn receive_dir() -> PathBuf {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let downloads = std::fs::read_to_string(config.join("user-dirs.dirs"))
            .ok()
            .and_then(|dirs| download_dir_from(&dirs, &home))
            .unwrap_or_else(|| home.join("Downloads"));
        downloads.join("Tawam")
    }

    /// `XDG_DOWNLOAD_DIR` from a `user-dirs.dirs` file.
    pub(super) fn download_dir_from(dirs: &str, home: &Path) -> Option<PathBuf> {
        let value = dirs
            .lines()
            .find_map(|l| l.trim().strip_prefix("XDG_DOWNLOAD_DIR="))?
            .trim()
            .trim_matches('"');
        let path = match value.strip_prefix("$HOME") {
            Some(rest) => home.join(rest.trim_start_matches('/')),
            None => PathBuf::from(value),
        };
        // A download folder set to $HOME itself means "not set".
        (path.is_absolute() && path != home).then_some(path)
    }

    /// Free bytes on the disk that holds `path` (or its nearest existing parent).
    pub fn free_space(path: &Path) -> Option<u64> {
        let existing = path.ancestors().find(|p| p.exists())?;
        let stat = rustix::fs::statvfs(existing).ok()?;
        Some(stat.f_bavail.saturating_mul(stat.f_frsize))
    }

    /// Opens a file or folder with the user's default app.
    pub fn open(path: &Path) {
        spawn("xdg-open", path);
    }

    /// Shows files in the file manager, selected (`org.freedesktop.FileManager1`,
    /// which Nautilus, Dolphin, Nemo and others serve), else opens their folder.
    pub async fn show_in_folder(bus: Option<&Connection>, paths: &[PathBuf]) {
        let uris: Vec<String> = paths
            .iter()
            .filter_map(|p| url::Url::from_file_path(p).ok())
            .map(String::from)
            .collect();
        let shown = match bus {
            Some(bus) => match FileManagerProxy::new(bus).await {
                Ok(fm) => fm.show_items(&uris, "").await.is_ok(),
                Err(_) => false,
            },
            None => false,
        };
        if !shown && let Some(folder) = paths.first().and_then(|p| p.parent()) {
            open(folder);
        }
    }

    fn spawn(program: &str, arg: &Path) {
        if let Ok(mut child) = std::process::Command::new(program).arg(arg).spawn() {
            // Reap it, so it doesn't linger as a zombie.
            std::thread::spawn(move || child.wait());
        }
    }

    #[proxy(
        interface = "org.freedesktop.FileManager1",
        default_service = "org.freedesktop.FileManager1",
        default_path = "/org/freedesktop/FileManager1"
    )]
    trait FileManager {
        fn show_items(&self, uris: &[String], startup_id: &str) -> zbus::Result<()>;
    }

    #[proxy(
        interface = "org.freedesktop.portal.FileChooser",
        default_service = "org.freedesktop.portal.Desktop",
        default_path = "/org/freedesktop/portal/desktop"
    )]
    trait FileChooser {
        fn open_file(
            &self,
            parent_window: &str,
            title: &str,
            options: HashMap<&str, Value<'_>>,
        ) -> zbus::Result<OwnedObjectPath>;
    }

    #[proxy(
        interface = "org.freedesktop.portal.Request",
        default_service = "org.freedesktop.portal.Desktop"
    )]
    trait Request {
        #[zbus(signal)]
        fn response(&self, response: u32, results: HashMap<String, OwnedValue>)
        -> zbus::Result<()>;
    }

    /// Asks the user to pick files with the desktop's file chooser (the XDG
    /// portal). Empty if they cancelled.
    pub async fn pick_files(bus: Option<&Connection>, title: &str) -> zbus::Result<Vec<PathBuf>> {
        let mut options: HashMap<&str, Value<'_>> = HashMap::new();
        options.insert("multiple", Value::Bool(true));
        options.insert("accept_label", Value::from("Send"));
        choose(bus.ok_or_else(no_bus)?, title, options).await
    }

    /// Asks the user to pick a folder with the desktop's file chooser, starting
    /// in `current`. `None` if they cancelled.
    pub async fn pick_folder(
        bus: Option<&Connection>,
        title: &str,
        current: Option<&Path>,
    ) -> zbus::Result<Option<PathBuf>> {
        use std::os::unix::ffi::OsStrExt;
        let mut options: HashMap<&str, Value<'_>> = HashMap::new();
        options.insert("directory", Value::Bool(true));
        options.insert("accept_label", Value::from("Choose"));
        if let Some(current) = current.filter(|c| c.is_dir()) {
            // A NUL-terminated byte string, as the portal wants paths.
            let mut bytes = current.as_os_str().as_bytes().to_vec();
            bytes.push(0);
            options.insert("current_folder", Value::from(bytes));
        }
        Ok(choose(bus.ok_or_else(no_bus)?, title, options)
            .await?
            .into_iter()
            .next())
    }

    fn no_bus() -> zbus::Error {
        zbus::Error::Failure("no session bus for the file chooser".into())
    }

    /// Opens the portal's file chooser with `options` and waits for the answer.
    async fn choose(
        bus: &Connection,
        title: &str,
        mut options: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<Vec<PathBuf>> {
        use futures_util::StreamExt;
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let token = format!("tawam{}", NEXT.fetch_add(1, Ordering::Relaxed));
        // Listen before asking: the answer can come before the call returns.
        let sender = bus
            .unique_name()
            .map(|n| n.trim_start_matches(':').replace('.', "_"))
            .unwrap_or_default();
        let expected = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
        let request = RequestProxy::builder(bus).path(expected)?.build().await?;
        let mut responses = request.receive_response().await?;
        options.insert("handle_token", Value::from(token.as_str()));
        let chooser = FileChooserProxy::new(bus).await?;
        let path = chooser.open_file("", title, options).await?;
        if path.as_str() != request.inner().path().as_str() {
            // An old portal that ignores handle_token.
            let request = RequestProxy::builder(bus).path(path)?.build().await?;
            responses = request.receive_response().await?;
        }
        let Some(response) = responses.next().await else {
            return Ok(Vec::new());
        };
        let args = response.args()?;
        if args.response != 0 {
            return Ok(Vec::new()); // cancelled
        }
        let uris: Vec<String> = args
            .results
            .get("uris")
            .and_then(|v| Vec::<String>::try_from(v.clone()).ok())
            .unwrap_or_default();
        Ok(uris
            .iter()
            .filter_map(|u| url::Url::parse(u).ok()?.to_file_path().ok())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn download_folder_from_user_dirs() {
        use super::linux::download_dir_from;
        let home = Path::new("/home/sam");
        let dirs = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOWNLOAD_DIR=\"$HOME/Téléchargements\"\n";
        assert_eq!(
            download_dir_from(dirs, home),
            Some(PathBuf::from("/home/sam/Téléchargements"))
        );
        assert_eq!(
            download_dir_from("XDG_DOWNLOAD_DIR=\"/data/dl\"", home),
            Some(PathBuf::from("/data/dl"))
        );
        assert_eq!(download_dir_from("XDG_DOWNLOAD_DIR=\"$HOME/\"", home), None);
        assert_eq!(download_dir_from("", home), None);
    }

    #[test]
    fn folders_are_gathered_with_their_names() {
        let dir = tempfile::tempdir().unwrap();
        let trip = dir.path().join("Trip");
        std::fs::create_dir_all(trip.join("day 2")).unwrap();
        std::fs::write(trip.join("a.jpg"), b"aa").unwrap();
        std::fs::write(trip.join("day 2/b.jpg"), b"bbb").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", trip.join("link")).unwrap();
        let note = dir.path().join("note.txt");
        std::fs::write(&note, b"n").unwrap();
        let files = gather(&[trip, note]).unwrap();
        let names: Vec<(&str, u64)> = files.iter().map(|f| (f.name.as_str(), f.size)).collect();
        assert_eq!(
            names,
            [("Trip/a.jpg", 2), ("Trip/day 2/b.jpg", 3), ("note.txt", 1)]
        );
        assert!(gather(&[dir.path().join("missing")]).is_err());
        assert!(free_space(dir.path()).is_some_and(|f| f > 0));
        assert!(free_space(&dir.path().join("not/yet/made")).is_some());
    }
}
