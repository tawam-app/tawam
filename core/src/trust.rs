//! Paired devices this device trusts (docs/security.md, "Keys and secrets at rest").
//!
//! A peer is trusted by its [`DeviceId`] alone. New pairings start unconfirmed:
//! the desktop asks the user to confirm the phone's name and short ID before any
//! data flows, which catches someone who photographed the QR code first.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::Platform;
use crate::fsutil;
use crate::identity::DeviceId;

#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    #[error("trust store is corrupt: {0}")]
    Corrupt(String),
    #[error("couldn't read or write the trust store: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub id: DeviceId,
    pub name: String,
    pub platform: Platform,
    /// Seconds since the Unix epoch.
    pub paired_at: u64,
    /// Whether the user confirmed this pairing. Unconfirmed peers get no data.
    pub confirmed: bool,
    /// Where we last reached this peer; tried first when reconnecting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_addr: Option<SocketAddr>,
}

impl TrustedPeer {
    /// A just-paired, not yet confirmed peer.
    pub fn new(id: DeviceId, name: String, platform: Platform) -> Self {
        let paired_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            id,
            name,
            platform,
            paired_at,
            confirmed: false,
            last_addr: None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredPeers {
    version: u32,
    peers: Vec<TrustedPeer>,
}

/// The list of paired devices, saved as JSON readable only by the current user.
/// Every change is written to disk before the method returns.
pub struct TrustStore {
    path: PathBuf,
    peers: Vec<TrustedPeer>,
}

impl TrustStore {
    /// Opens the store, starting empty if the file doesn't exist yet.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, TrustError> {
        let path = path.into();
        let peers = match std::fs::read(&path) {
            Ok(bytes) => {
                let stored: StoredPeers = serde_json::from_slice(&bytes)
                    .map_err(|e| TrustError::Corrupt(e.to_string()))?;
                if stored.version != 1 {
                    return Err(TrustError::Corrupt(format!(
                        "unknown version {}",
                        stored.version
                    )));
                }
                stored.peers
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path, peers })
    }

    pub fn peers(&self) -> &[TrustedPeer] {
        &self.peers
    }

    pub fn get(&self, id: &DeviceId) -> Option<&TrustedPeer> {
        self.peers.iter().find(|p| p.id == *id)
    }

    /// Whether a connection from `id` may exchange data: paired and confirmed.
    pub fn is_trusted(&self, id: &DeviceId) -> bool {
        self.get(id).is_some_and(|p| p.confirmed)
    }

    /// Adds a peer, replacing any earlier pairing with the same device.
    pub fn add(&mut self, peer: TrustedPeer) -> Result<(), TrustError> {
        self.peers.retain(|p| p.id != peer.id);
        self.peers.push(peer);
        self.save()
    }

    /// Marks a pairing as confirmed by the user. Returns false if the peer is unknown.
    pub fn confirm(&mut self, id: &DeviceId) -> Result<bool, TrustError> {
        let Some(peer) = self.peers.iter_mut().find(|p| p.id == *id) else {
            return Ok(false);
        };
        peer.confirmed = true;
        self.save()?;
        Ok(true)
    }

    /// Gives a peer the name the user chose. Returns false if the peer is unknown.
    pub fn rename(&mut self, id: &DeviceId, name: String) -> Result<bool, TrustError> {
        let Some(peer) = self.peers.iter_mut().find(|p| p.id == *id) else {
            return Ok(false);
        };
        peer.name = name;
        self.save()?;
        Ok(true)
    }

    /// Records where a peer was last reached. Saves only if it changed.
    pub fn set_last_addr(&mut self, id: &DeviceId, addr: SocketAddr) -> Result<(), TrustError> {
        match self.peers.iter_mut().find(|p| p.id == *id) {
            Some(peer) if peer.last_addr != Some(addr) => {
                peer.last_addr = Some(addr);
                self.save()
            }
            _ => Ok(()),
        }
    }

    /// Forgets a peer; its next connection is rejected. Returns false if it was unknown.
    pub fn remove(&mut self, id: &DeviceId) -> Result<bool, TrustError> {
        let before = self.peers.len();
        self.peers.retain(|p| p.id != *id);
        if self.peers.len() == before {
            return Ok(false);
        }
        self.save()?;
        Ok(true)
    }

    fn save(&self) -> Result<(), TrustError> {
        let stored = StoredPeers {
            version: 1,
            peers: self.peers.clone(),
        };
        let json = serde_json::to_vec_pretty(&stored).expect("peers serialize");
        fsutil::write_private(&self.path, &json)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(byte: u8) -> DeviceId {
        DeviceId::from_hex(&format!("{byte:02x}").repeat(32)).unwrap()
    }

    fn peer(byte: u8) -> TrustedPeer {
        TrustedPeer::new(id(byte), format!("Phone {byte}"), Platform::Android)
    }

    #[test]
    fn new_pairing_is_untrusted_until_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = TrustStore::open(dir.path().join("peers.json")).unwrap();
        store.add(peer(1)).unwrap();
        assert!(store.get(&id(1)).is_some());
        assert!(!store.is_trusted(&id(1)));

        assert!(store.confirm(&id(1)).unwrap());
        assert!(store.is_trusted(&id(1)));
        assert!(!store.confirm(&id(9)).unwrap());
    }

    #[test]
    fn changes_survive_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        {
            let mut store = TrustStore::open(&path).unwrap();
            store.add(peer(1)).unwrap();
            store.add(peer(2)).unwrap();
            store.confirm(&id(2)).unwrap();
        }
        let store = TrustStore::open(&path).unwrap();
        assert_eq!(store.peers().len(), 2);
        assert!(!store.is_trusted(&id(1)));
        assert!(store.is_trusted(&id(2)));
    }

    #[test]
    fn re_pairing_replaces_and_resets_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = TrustStore::open(dir.path().join("peers.json")).unwrap();
        store.add(peer(1)).unwrap();
        store.confirm(&id(1)).unwrap();
        store.add(peer(1)).unwrap();
        assert_eq!(store.peers().len(), 1);
        assert!(!store.is_trusted(&id(1)));
    }

    #[test]
    fn removed_peer_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let mut store = TrustStore::open(&path).unwrap();
        store.add(peer(1)).unwrap();
        store.confirm(&id(1)).unwrap();

        assert!(store.remove(&id(1)).unwrap());
        assert!(!store.is_trusted(&id(1)));
        assert!(!store.remove(&id(1)).unwrap());
        assert!(TrustStore::open(&path).unwrap().peers().is_empty());
    }

    #[test]
    fn a_new_name_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let mut store = TrustStore::open(&path).unwrap();
        store.add(peer(1)).unwrap();

        assert!(store.rename(&id(1), "Work phone".into()).unwrap());
        assert!(!store.rename(&id(9), "Nobody".into()).unwrap());
        let store = TrustStore::open(&path).unwrap();
        assert_eq!(store.get(&id(1)).unwrap().name, "Work phone");
    }

    #[test]
    fn last_address_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let addr: SocketAddr = "192.168.1.20:47120".parse().unwrap();
        {
            let mut store = TrustStore::open(&path).unwrap();
            store.add(peer(1)).unwrap();
            store.set_last_addr(&id(1), addr).unwrap();
            store.set_last_addr(&id(9), addr).unwrap(); // unknown peer: no-op
        }
        let store = TrustStore::open(&path).unwrap();
        assert_eq!(store.get(&id(1)).unwrap().last_addr, Some(addr));
    }

    #[test]
    fn files_from_before_last_addr_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let old = format!(
            r#"{{"version":1,"peers":[{{"id":"{}","name":"Old","platform":"android","paired_at":1,"confirmed":true}}]}}"#,
            id(1).to_hex()
        );
        std::fs::write(&path, old).unwrap();
        let store = TrustStore::open(&path).unwrap();
        assert_eq!(store.get(&id(1)).unwrap().last_addr, None);
    }

    #[test]
    fn corrupt_file_is_an_error_not_an_empty_store() {
        // Silently starting empty would look like "all devices unpaired" and invite
        // the user to re-pair, so corruption must surface.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        std::fs::write(&path, b"[]").unwrap();
        assert!(matches!(
            TrustStore::open(&path),
            Err(TrustError::Corrupt(_))
        ));
    }
}
