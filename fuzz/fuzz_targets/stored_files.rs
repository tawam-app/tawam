//! Damaged files on disk (trust store, identity, outbox): opening them may fail
//! but must never panic, so a bad file can't crash-loop the app at start-up.

#![no_main]

use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use tawam_core::identity::DeviceId;
use tawam_core::identity::{FileKeyStore, KeyStore};
use tawam_core::outbox::Outbox;
use tawam_core::trust::TrustStore;
use tempfile::TempDir;

static DIR: LazyLock<TempDir> = LazyLock::new(|| tempfile::tempdir().expect("temp dir"));

fuzz_target!(|data: &[u8]| {
    let dir = DIR.path();
    let peer = DeviceId::from_spki(b"peer");

    std::fs::write(dir.join("peers.json"), data).unwrap();
    if let Ok(store) = TrustStore::open(dir.join("peers.json")) {
        let _ = store.peers().len();
    }

    std::fs::write(dir.join("identity.json"), data).unwrap();
    let _ = FileKeyStore::new(dir.join("identity.json")).load();

    let outbox_dir = dir.join("outbox");
    std::fs::create_dir_all(&outbox_dir).unwrap();
    std::fs::write(outbox_dir.join(format!("{}.json", peer.to_hex())), data).unwrap();
    let outbox = Outbox::open(&outbox_dir);
    let _ = outbox.pending(&peer);
    let _ = outbox.seen(
        &peer,
        tawam_core::outbox::DeliveryId::from_bytes(&[0; 16]).unwrap(),
    );
});
