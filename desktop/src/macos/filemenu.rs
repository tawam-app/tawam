//! File-manager menus on macOS. Finder's context menu needs a signed app
//! extension, so [`FileMenus::detect`] finds none and no entries are written.

use std::io;

/// A phone the menus would offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub name: String,
}

pub struct FileMenus {
    _priv: (),
}

impl FileMenus {
    /// Always `None`: Finder menus need a signed app extension.
    pub fn detect() -> Option<Self> {
        None
    }

    pub fn write(&self, _phones: &[Target]) -> io::Result<()> {
        Ok(())
    }
}
