//! Tawam core: protocol, crypto, transport and discovery.
//!
//! Pure Rust with no Flutter dependency, so it can be tested on its own and
//! reused by both the phone and the desktop through `tawam_bridge`.
//! See `docs/architecture.md`, `docs/protocol.md` and `docs/security.md`.

pub mod battery;
pub mod capabilities;
pub mod clipboard;
pub mod diagnose;
pub mod discovery;
pub mod dnd;
pub mod eventlog;
pub mod files;
pub mod identity;
pub mod link;
pub mod links;
pub mod media;
pub mod media_control;
pub mod mp4;
pub mod notifications;
pub mod outbox;
pub mod pairing;
pub mod phone_controls;
pub mod power;
pub mod protocol;
pub mod settings;
pub mod transfer;
pub mod transport;
pub mod trust;

mod fsutil;

use serde::{Deserialize, Serialize};

/// Version of the Tawam wire protocol. Bumped on any incompatible change.
pub const PROTOCOL_VERSION: u32 = 1;

/// Version of this crate, as set in `Cargo.toml`.
pub fn core_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The kind of device on the other end. Shown in the UI and used for defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Android,
    Linux,
    Macos,
    Windows,
    Ios,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_version_matches_manifest() {
        assert_eq!(core_version(), "0.1.0");
    }
}
