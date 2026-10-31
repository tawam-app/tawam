//! "Send to" → "Tawam: <phone>" in Explorer's right-click menu: a shortcut per
//! paired phone in the user's SendTo folder, each running
//! `tawamd send --to ID` with the chosen files. `tawamd` keeps them in step
//! with the paired phones, as it does Dolphin's and Nautilus' menus on Linux.

use std::io;
use std::path::PathBuf;

use crate::win::{Shortcut, write_shortcut};

/// A phone the menu offers: its device ID (hex) and the name the user knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub name: String,
}

/// Where the shortcuts go, and what they run.
pub struct FileMenus {
    /// `%APPDATA%\Microsoft\Windows\SendTo`.
    pub send_to: PathBuf,
    /// The `tawamd.exe` the shortcuts run.
    pub exe: PathBuf,
}

/// Our shortcuts start with this, so we only ever remove our own.
const PREFIX: &str = "Tawam - ";

impl FileMenus {
    /// For this user and this `tawamd`.
    pub fn detect() -> Option<Self> {
        let appdata = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
        Some(Self {
            send_to: PathBuf::from(appdata).join(r"Microsoft\Windows\SendTo"),
            exe: std::env::current_exe().ok()?,
        })
    }

    /// Rewrites the shortcuts for `phones`, or removes them if there are none.
    pub fn write(&self, phones: &[Target]) -> io::Result<()> {
        if let Ok(entries) = std::fs::read_dir(&self.send_to) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(PREFIX) && name.ends_with(".lnk") {
                    std::fs::remove_file(entry.path())?;
                }
            }
        }
        if phones.is_empty() {
            return Ok(());
        }
        std::fs::create_dir_all(&self.send_to)?;
        for phone in phones {
            let file = self
                .send_to
                .join(format!("{PREFIX}{}.lnk", file_name(&phone.name)));
            let shortcut = Shortcut {
                target: &self.exe,
                args: &format!("send --to {}", phone.id),
                description: &format!("Send to {} with Tawam", phone.name),
                app_id: None,
            };
            write_shortcut(&file, &shortcut)
                .map_err(|e| io::Error::other(format!("{}: {e}", file.display())))?;
        }
        Ok(())
    }
}

/// A phone's name as a file name: no characters Windows forbids, not empty.
fn file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let clean = clean.trim().trim_end_matches('.');
    if clean.is_empty() {
        "phone".into()
    } else {
        clean.chars().take(80).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_file_names() {
        assert_eq!(file_name("Sam's Pixel"), "Sam's Pixel");
        assert_eq!(file_name("a/b:c?"), "a_b_c_");
        assert_eq!(file_name(" ... "), "phone");
    }
}
