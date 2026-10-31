//! "Send with Tawam" → <phone> in file managers' right-click menus. `tawamd` keeps these
//! in step with the paired phones; each entry runs `tawamd send --to ID FILES`.
//!
//! - Dolphin (KDE): a service menu, `kio/servicemenus/tawam-send.desktop`. KDE
//!   only runs service menus from the user's folder if they're executable.
//! - Nautilus (GNOME): scripts in `nautilus/scripts/Tawam/`, shown under
//!   Scripts → Tawam.
//!
//! Each is written only if that file manager is installed, and removed when no
//! phone is paired.

use std::fmt::Write as _;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// A phone the menus offer: its device ID (hex) and the name the user knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub name: String,
}

/// Where the menus go, and which file managers to write them for.
pub struct FileMenus {
    /// `$XDG_DATA_HOME`, usually `~/.local/share`.
    pub data_home: PathBuf,
    /// The `tawamd` the entries run.
    pub exe: PathBuf,
    pub dolphin: bool,
    pub nautilus: bool,
}

impl FileMenus {
    /// For this user: the file managers found on `PATH`, and this `tawamd`.
    pub fn detect() -> Option<Self> {
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
        Some(Self {
            data_home,
            exe: std::env::current_exe().ok()?,
            dolphin: on_path("dolphin"),
            nautilus: on_path("nautilus"),
        })
    }

    /// Rewrites the menus for `phones`, or removes them if there are none.
    pub fn write(&self, phones: &[Target]) -> io::Result<()> {
        if self.dolphin {
            let file = self.service_menu();
            if phones.is_empty() {
                remove_file(&file)?;
            } else {
                std::fs::create_dir_all(file.parent().expect("has a parent"))?;
                std::fs::write(&file, service_menu(&self.exe, phones))?;
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
            }
        }
        if self.nautilus {
            let dir = self.scripts();
            remove_dir(&dir)?;
            if !phones.is_empty() {
                std::fs::create_dir_all(&dir)?;
                for phone in phones {
                    let file = dir.join(format!("Send to {}", file_name(&phone.name)));
                    std::fs::write(&file, script(&self.exe, &phone.id))?;
                    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
                }
            }
        }
        Ok(())
    }

    fn service_menu(&self) -> PathBuf {
        self.data_home.join("kio/servicemenus/tawam-send.desktop")
    }

    fn scripts(&self) -> PathBuf {
        self.data_home.join("nautilus/scripts/Tawam")
    }
}

/// A Dolphin service menu: a "Send with Tawam" submenu with the app's icon,
/// one entry per phone.
fn service_menu(exe: &Path, phones: &[Target]) -> String {
    let mut out = String::from("[Desktop Entry]\nType=Service\n");
    out += "MimeType=application/octet-stream;inode/directory;\n";
    out += "X-KDE-Priority=TopLevel\n";
    out += "X-KDE-Submenu=Send with Tawam\n";
    out += "Icon=app.tawam.Desktop\n";
    let actions: Vec<String> = phones.iter().map(|p| format!("send_{}", p.id)).collect();
    let _ = writeln!(out, "Actions={};", actions.join(";"));
    for (phone, action) in phones.iter().zip(&actions) {
        let label = entry_value(&phone.name);
        let _ = write!(
            out,
            "\n[Desktop Action {action}]\nName={label}\nIcon=app.tawam.Desktop\nExec={} send --to {} %F\n",
            exec_arg(exe),
            phone.id,
        );
    }
    out
}

/// A Nautilus script: it gets the selected files' paths as arguments.
fn script(exe: &Path, id: &str) -> String {
    format!(
        "#!/bin/sh\n# Written by tawamd; rewritten when phones are paired or renamed.\nexec {} send --to {id} \"$@\"\n",
        shell_arg(exe)
    )
}

/// A desktop entry value on one line, with `\` escaped (desktop entry spec).
fn entry_value(s: &str) -> String {
    s.replace('\\', "\\\\").replace(['\n', '\r', '\t'], " ")
}

/// A path as one Exec argument: quoted, with the spec's escapes.
fn exec_arg(path: &Path) -> String {
    let mut out = String::from("\"");
    for c in path.to_string_lossy().chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        if c == '%' {
            out.push('%');
        }
        out.push(c);
    }
    let quoted = out + "\"";
    // Exec values are themselves escaped as strings.
    quoted.replace('\\', "\\\\")
}

/// A path as one `sh` word.
fn shell_arg(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

/// A phone name usable as a file name.
fn file_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| if c == '/' || c.is_control() { ' ' } else { c })
        .collect();
    match name.trim() {
        "" | "." | ".." => "phone".into(),
        name => name.into(),
    }
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            dir.join(program)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

fn remove_file(file: &Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn remove_dir(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone(id: &str, name: &str) -> Target {
        Target {
            id: id.into(),
            name: name.into(),
        }
    }

    fn menus(dir: &Path) -> FileMenus {
        FileMenus {
            data_home: dir.into(),
            exe: "/opt/my apps/tawamd".into(),
            dolphin: true,
            nautilus: true,
        }
    }

    #[test]
    fn even_one_phone_sits_in_the_tawam_submenu() {
        let menu = service_menu(Path::new("/usr/bin/tawamd"), &[phone("aa", "Pixel")]);
        assert!(menu.contains("X-KDE-Submenu=Send with Tawam\nIcon=app.tawam.Desktop\n"));
        assert!(menu.contains("Actions=send_aa;\n"));
        assert!(menu.contains("Name=Pixel\n"));
        assert!(menu.contains("Exec=\"/usr/bin/tawamd\" send --to aa %F\n"));
    }

    #[test]
    fn several_phones_share_the_submenu() {
        let menu = service_menu(
            Path::new("/usr/bin/tawamd"),
            &[phone("aa", "Pixel"), phone("bb", "Work\nphone")],
        );
        assert!(menu.contains("Actions=send_aa;send_bb;\n"));
        assert!(menu.contains("Name=Pixel\n"));
        assert!(menu.contains("Name=Work phone\n"));
    }

    #[test]
    fn exec_paths_are_quoted_and_escaped() {
        assert_eq!(exec_arg(Path::new("/a b/t")), "\"/a b/t\"");
        assert_eq!(exec_arg(Path::new("/a$b/50%")), "\"/a\\\\$b/50%%\"");
        assert_eq!(shell_arg(Path::new("/it's")), r"'/it'\''s'");
    }

    #[test]
    fn menus_follow_the_phones_and_go_with_the_last() {
        let dir = tempfile::tempdir().unwrap();
        let menus = menus(dir.path());
        let service = dir.path().join("kio/servicemenus/tawam-send.desktop");
        let scripts = dir.path().join("nautilus/scripts/Tawam");

        menus
            .write(&[phone("aa", "Pixel"), phone("bb", "a/b")])
            .unwrap();
        let mode = std::fs::metadata(&service).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        let script = std::fs::read_to_string(scripts.join("Send to Pixel")).unwrap();
        assert!(script.contains("exec '/opt/my apps/tawamd' send --to aa \"$@\""));
        assert!(scripts.join("Send to a b").exists());

        menus.write(&[phone("aa", "Phone")]).unwrap();
        assert!(!scripts.join("Send to Pixel").exists());
        assert!(scripts.join("Send to Phone").exists());

        menus.write(&[]).unwrap();
        assert!(!service.exists());
        assert!(!scripts.exists());
    }

    #[test]
    fn only_installed_file_managers_get_menus() {
        let dir = tempfile::tempdir().unwrap();
        let menus = FileMenus {
            dolphin: false,
            nautilus: false,
            ..menus(dir.path())
        };
        menus.write(&[phone("aa", "Pixel")]).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
