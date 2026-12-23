//! Media players on macOS. Reading other apps' players has no public API
//! that doesn't need a signed app and extra entitlements; [`Players::open`]
//! fails, so `tawamd` logs that media control isn't available.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tawam_core::media_control::Player as RemotePlayer;
use tawam_core::protocol::v1;

/// Placeholder: there are no players to talk to.
#[derive(Clone)]
pub struct Players;

impl Players {
    pub async fn open() -> Result<Self, String> {
        Err("media players aren't available on macOS yet".into())
    }
}

pub async fn pause_playing(_players: &Players) -> Vec<String> {
    Vec::new()
}

pub async fn resume(_players: &Players, _ids: &[String]) -> usize {
    0
}

pub async fn command(_players: &Players, _id: &str, _action: v1::MediaAction, _position_ms: i64) {}

pub async fn watch(_players: Players, _changed: impl Fn(Vec<v1::MediaPlayer>) + Send + 'static) {}

pub type Commands = Arc<dyn Fn(v1::MediaAction, i64) + Send + Sync>;

pub struct Served;

impl Served {
    pub async fn start(
        _name: &str,
        _identity: String,
        _player: &RemotePlayer,
        _art: Option<PathBuf>,
        _commands: Commands,
    ) -> Result<Self, String> {
        Err("media players aren't available on macOS yet".into())
    }

    pub async fn update(
        &self,
        _player: &RemotePlayer,
        _art: Option<PathBuf>,
    ) -> Result<(), String> {
        Err("media players aren't available on macOS yet".into())
    }
}

pub fn write_cover(_dir: &Path, _art_id: &str, _art: &[u8]) -> Option<PathBuf> {
    None
}

pub fn valid_name(_name: &str) -> bool {
    false
}
