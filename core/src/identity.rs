//! Device identity: an Ed25519 key, a self-signed certificate and the device ID
//! derived from it (docs/protocol.md, "Identity").
//!
//! Trust is pinned to the [`DeviceId`] (SHA-256 of the public key), never to a
//! name, address or certificate field.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD, HEXLOWER};
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PKCS_ED25519, PublicKeyData};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
/// What a [`KeySealer`] hands back the private key in: wiped from memory on drop.
pub use zeroize::Zeroizing;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::fsutil;

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("couldn't generate the device key or certificate: {0}")]
    Generate(#[from] rcgen::Error),
    #[error("certificate is not valid DER X.509")]
    BadCertificate,
    #[error("private key doesn't match the certificate")]
    KeyMismatch,
    #[error("device ID must be 64 hex characters")]
    BadDeviceId,
    #[error("stored identity is corrupt: {0}")]
    Corrupt(String),
    #[error("couldn't read or write the identity: {0}")]
    Io(#[from] std::io::Error),
    /// The platform's keystore (Android Keystore, Secret Service, DPAPI)
    /// couldn't keep or give back the private key.
    #[error("the keystore that holds the device key failed: {0}")]
    Keystore(String),
}

/// SHA-256 of a device's SubjectPublicKeyInfo. The only thing trust is pinned to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId([u8; 32]);

impl DeviceId {
    /// Derives the ID from a DER-encoded SubjectPublicKeyInfo.
    pub fn from_spki(spki_der: &[u8]) -> Self {
        let digest = ring::digest::digest(&ring::digest::SHA256, spki_der);
        Self(digest.as_ref().try_into().expect("SHA-256 is 32 bytes"))
    }

    /// Derives the ID from a peer's DER certificate, as received during the TLS handshake.
    pub fn from_cert_der(cert_der: &[u8]) -> Result<Self, IdentityError> {
        let (rest, cert) = x509_parser::parse_x509_certificate(cert_der)
            .map_err(|_| IdentityError::BadCertificate)?;
        if !rest.is_empty() {
            return Err(IdentityError::BadCertificate);
        }
        Ok(Self::from_spki(cert.tbs_certificate.subject_pki.raw))
    }

    pub fn from_hex(hex: &str) -> Result<Self, IdentityError> {
        let bytes = HEXLOWER
            .decode(hex.as_bytes())
            .map_err(|_| IdentityError::BadDeviceId)?;
        Ok(Self(
            bytes.try_into().map_err(|_| IdentityError::BadDeviceId)?,
        ))
    }

    /// The 32 bytes of an ID as it goes on the wire (`MediaHelper.helper_id`).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, IdentityError> {
        Ok(Self(
            bytes.try_into().map_err(|_| IdentityError::BadDeviceId)?,
        ))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Full form, used for pinning and in the pairing QR code.
    pub fn to_hex(&self) -> String {
        HEXLOWER.encode(&self.0)
    }

    /// Short form for people and mDNS: first 10 bytes in base32, grouped in fours,
    /// e.g. `ABCD-EFGH-IJKL-MNOP`.
    pub fn short(&self) -> String {
        let b32 = BASE32_NOPAD.encode(&self.0[..10]);
        b32.as_bytes()
            .chunks(4)
            .map(|c| std::str::from_utf8(c).expect("base32 is ASCII"))
            .collect::<Vec<_>>()
            .join("-")
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.short())
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId({})", self.short())
    }
}

impl Serialize for DeviceId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for DeviceId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(d)?;
        Self::from_hex(&hex).map_err(serde::de::Error::custom)
    }
}

/// This device's own key and certificate.
pub struct DeviceIdentity {
    cert_der: Vec<u8>,
    key_der: Zeroizing<Vec<u8>>,
    id: DeviceId,
}

impl DeviceIdentity {
    /// Creates a fresh Ed25519 key and a self-signed certificate valid for 100 years.
    /// Validity dates are ignored by peers; the long span just keeps strict TLS
    /// libraries from ever rejecting it as expired.
    pub fn generate() -> Result<Self, IdentityError> {
        let key = KeyPair::generate_for(&PKCS_ED25519)?;
        let mut params = CertificateParams::new(vec!["tawam".to_string()])?;
        let mut name = DistinguishedName::new();
        name.push(DnType::CommonName, "Tawam device");
        params.distinguished_name = name;
        params.not_before = rcgen::date_time_ymd(2025, 1, 1);
        params.not_after = rcgen::date_time_ymd(2125, 1, 1);
        let cert = params.self_signed(&key)?;
        Ok(Self {
            id: DeviceId::from_spki(&key.subject_public_key_info()),
            cert_der: cert.der().to_vec(),
            key_der: Zeroizing::new(key.serialize_der()),
        })
    }

    /// Rebuilds an identity from storage, checking the key belongs to the certificate.
    pub fn from_parts(cert_der: Vec<u8>, key_der: Vec<u8>) -> Result<Self, IdentityError> {
        let key_der = Zeroizing::new(key_der);
        let key = KeyPair::try_from(key_der.as_slice()).map_err(|_| IdentityError::KeyMismatch)?;
        let id = DeviceId::from_cert_der(&cert_der)?;
        if DeviceId::from_spki(&key.subject_public_key_info()) != id {
            return Err(IdentityError::KeyMismatch);
        }
        Ok(Self {
            cert_der,
            key_der,
            id,
        })
    }

    pub fn id(&self) -> DeviceId {
        self.id
    }

    pub fn cert_der(&self) -> &[u8] {
        &self.cert_der
    }

    /// PKCS#8 DER private key. Handle with care: never log it.
    pub fn key_der(&self) -> &[u8] {
        &self.key_der
    }
}

impl fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceIdentity")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// Where the identity is kept: [`SealedKeyStore`] on Android (Keystore) and
/// Windows (DPAPI); on Linux, `tawamd` keeps the key in the Secret Service,
/// with [`FileKeyStore`] as the fallback (desktop/src/keyring.rs).
/// [`MemoryKeyStore`] is for tests.
pub trait KeyStore {
    fn load(&self) -> Result<Option<DeviceIdentity>, IdentityError>;
    fn save(&self, identity: &DeviceIdentity) -> Result<(), IdentityError>;
}

/// Loads this device's identity, creating and saving one on first run.
pub fn load_or_create(store: &dyn KeyStore) -> Result<DeviceIdentity, IdentityError> {
    if let Some(identity) = store.load()? {
        return Ok(identity);
    }
    let identity = DeviceIdentity::generate()?;
    store.save(&identity)?;
    Ok(identity)
}

/// On-disk form. Wiped from memory on drop, since `key` is the private key.
#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct StoredIdentity {
    version: u32,
    cert: String,
    key: String,
}

/// Identity in a JSON file readable only by the current user (mode 0600),
/// private key included, in plain text: only for where no keystore answers.
pub struct FileKeyStore {
    path: PathBuf,
}

impl FileKeyStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

impl KeyStore for FileKeyStore {
    fn load(&self) -> Result<Option<DeviceIdentity>, IdentityError> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let stored: StoredIdentity =
            serde_json::from_slice(&bytes).map_err(|e| IdentityError::Corrupt(e.to_string()))?;
        if stored.version != PLAIN_VERSION {
            return Err(IdentityError::Corrupt(format!(
                "unknown version {}",
                stored.version
            )));
        }
        let decode = |s: &str| {
            BASE64URL_NOPAD
                .decode(s.as_bytes())
                .map_err(|e| IdentityError::Corrupt(e.to_string()))
        };
        DeviceIdentity::from_parts(decode(&stored.cert)?, decode(&stored.key)?).map(Some)
    }

    fn save(&self, identity: &DeviceIdentity) -> Result<(), IdentityError> {
        let stored = StoredIdentity {
            version: PLAIN_VERSION,
            cert: BASE64URL_NOPAD.encode(identity.cert_der()),
            key: BASE64URL_NOPAD.encode(identity.key_der()),
        };
        let json = Zeroizing::new(serde_json::to_vec_pretty(&stored).expect("identity serializes"));
        fsutil::write_private(&self.path, &json)?;
        Ok(())
    }
}

/// `version` of a [`FileKeyStore`] file: the private key in plain text.
const PLAIN_VERSION: u32 = 1;

/// `version` of a [`SealedKeyStore`] file.
const SEALED_VERSION: u32 = 2;

/// Encrypts the private key with a key the platform keeps to itself (the
/// Android Keystore, Windows' DPAPI), for [`SealedKeyStore`].
pub trait KeySealer {
    /// Encrypts `key`; only [`unseal`](Self::unseal), on this device, can undo it.
    fn seal(&self, key: &[u8]) -> Result<Vec<u8>, IdentityError>;
    /// Decrypts what [`seal`](Self::seal) made.
    fn unseal(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, IdentityError>;
}

/// On-disk form of a [`SealedKeyStore`]: the certificate and the sealed key.
#[derive(Serialize, Deserialize)]
struct SealedIdentity {
    version: u32,
    cert: String,
    sealed_key: String,
}

/// Just the `version` of an identity file.
#[derive(Deserialize)]
struct Version {
    version: u32,
}

/// Identity in a JSON file (mode 0600) holding the certificate and the
/// private key as [`KeySealer`] sealed it: never the key itself.
///
/// A plain-text identity file ([`FileKeyStore`]'s) found there is deleted
/// unread, and a new identity made in its place. A sealed key that doesn't
/// unseal is an error, never a reason to make a new identity.
pub struct SealedKeyStore<S> {
    path: PathBuf,
    sealer: S,
}

impl<S: KeySealer> SealedKeyStore<S> {
    pub fn new(path: impl Into<PathBuf>, sealer: S) -> Self {
        Self {
            path: path.into(),
            sealer,
        }
    }
}

impl<S: KeySealer> KeyStore for SealedKeyStore<S> {
    fn load(&self) -> Result<Option<DeviceIdentity>, IdentityError> {
        remove_leftover_temp(&self.path)?;
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let corrupt = |e: serde_json::Error| IdentityError::Corrupt(e.to_string());
        match serde_json::from_slice::<Version>(&bytes)
            .map_err(corrupt)?
            .version
        {
            PLAIN_VERSION => {
                std::fs::remove_file(&self.path)?;
                return Ok(None);
            }
            SEALED_VERSION => {}
            version => {
                return Err(IdentityError::Corrupt(format!("unknown version {version}")));
            }
        }
        let stored: SealedIdentity = serde_json::from_slice(&bytes).map_err(corrupt)?;
        let cert = decode(&stored.cert)?;
        let mut key = self.sealer.unseal(&decode(&stored.sealed_key)?)?;
        DeviceIdentity::from_parts(cert, std::mem::take(&mut *key)).map(Some)
    }

    fn save(&self, identity: &DeviceIdentity) -> Result<(), IdentityError> {
        let stored = SealedIdentity {
            version: SEALED_VERSION,
            cert: BASE64URL_NOPAD.encode(identity.cert_der()),
            sealed_key: BASE64URL_NOPAD.encode(&self.sealer.seal(identity.key_der())?),
        };
        let json = serde_json::to_vec_pretty(&stored).expect("identity serializes");
        fsutil::write_private(&self.path, &json)?;
        Ok(())
    }
}

/// `version` of an identity file that holds only the certificate, the key
/// being in the platform's keyring (Linux: the Secret Service).
const KEYRING_VERSION: u32 = 3;

/// An identity file that says the key is in the keyring. Nothing secret.
#[derive(Serialize, Deserialize)]
struct KeyringMarker {
    version: u32,
    in_keyring: bool,
    cert: String,
}

/// Where an identity file says the private key is.
#[derive(Debug, PartialEq, Eq)]
pub enum KeyLocation {
    /// There's no identity file.
    Nowhere,
    /// In the file itself, in plain text: [`FileKeyStore`] reads it.
    File,
    /// In the platform's keyring; the file holds just the certificate.
    Keyring { cert: Vec<u8> },
}

/// Reads the identity file at `path` just far enough to say where its key is.
pub fn key_location(path: &Path) -> Result<KeyLocation, IdentityError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(KeyLocation::Nowhere),
        Err(e) => return Err(e.into()),
    };
    let corrupt = |e: serde_json::Error| IdentityError::Corrupt(e.to_string());
    match serde_json::from_slice::<Version>(&bytes)
        .map_err(corrupt)?
        .version
    {
        PLAIN_VERSION => Ok(KeyLocation::File),
        KEYRING_VERSION => {
            let marker: KeyringMarker = serde_json::from_slice(&bytes).map_err(corrupt)?;
            if !marker.in_keyring {
                return Err(IdentityError::Corrupt("in_keyring isn't true".into()));
            }
            Ok(KeyLocation::Keyring {
                cert: decode(&marker.cert)?,
            })
        }
        version => Err(IdentityError::Corrupt(format!("unknown version {version}"))),
    }
}

/// Replaces the identity file at `path` with one that says `identity`'s key
/// is in the keyring: the certificate only, never the key.
pub fn save_keyring_marker(path: &Path, identity: &DeviceIdentity) -> Result<(), IdentityError> {
    let marker = KeyringMarker {
        version: KEYRING_VERSION,
        in_keyring: true,
        cert: BASE64URL_NOPAD.encode(identity.cert_der()),
    };
    let json = serde_json::to_vec_pretty(&marker).expect("marker serializes");
    fsutil::write_private(path, &json)?;
    Ok(())
}

fn decode(s: &str) -> Result<Vec<u8>, IdentityError> {
    BASE64URL_NOPAD
        .decode(s.as_bytes())
        .map_err(|e| IdentityError::Corrupt(e.to_string()))
}

/// Deletes what a write of the identity file that never finished left
/// beside it (`identity.json.tmp`): perhaps a key in plain text.
pub fn remove_leftover_temp(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(fsutil::temp_path(path)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Certificate DER and private key DER.
type IdentityParts = (Vec<u8>, Zeroizing<Vec<u8>>);

/// In-memory store for tests.
#[derive(Default)]
pub struct MemoryKeyStore {
    parts: Mutex<Option<IdentityParts>>,
}

impl KeyStore for MemoryKeyStore {
    fn load(&self) -> Result<Option<DeviceIdentity>, IdentityError> {
        let parts = self.parts.lock().expect("lock poisoned");
        parts
            .as_ref()
            .map(|(cert, key)| DeviceIdentity::from_parts(cert.clone(), key.to_vec()))
            .transpose()
    }

    fn save(&self, identity: &DeviceIdentity) -> Result<(), IdentityError> {
        *self.parts.lock().expect("lock poisoned") = Some((
            identity.cert_der().to_vec(),
            Zeroizing::new(identity.key_der().to_vec()),
        ));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_from_key_matches_id_from_certificate() {
        let identity = DeviceIdentity::generate().unwrap();
        assert_eq!(
            DeviceId::from_cert_der(identity.cert_der()).unwrap(),
            identity.id()
        );
    }

    #[test]
    fn every_device_gets_a_different_id() {
        let a = DeviceIdentity::generate().unwrap();
        let b = DeviceIdentity::generate().unwrap();
        assert_ne!(a.id(), b.id());
    }

    #[test]
    fn hex_round_trips_and_rejects_garbage() {
        let id = DeviceIdentity::generate().unwrap().id();
        assert_eq!(DeviceId::from_hex(&id.to_hex()).unwrap(), id);
        assert!(DeviceId::from_hex("abc").is_err());
        assert!(DeviceId::from_hex(&"zz".repeat(32)).is_err());
        assert!(DeviceId::from_hex(&id.to_hex().to_uppercase()).is_err());
    }

    #[test]
    fn short_form_is_four_groups_of_four() {
        let short = DeviceId([7; 32]).short();
        assert_eq!(short.len(), 19);
        assert_eq!(short.split('-').count(), 4);
        assert!(short.chars().all(|c| c == '-' || c.is_ascii_alphanumeric()));
    }

    #[test]
    fn rejects_key_from_another_device() {
        let a = DeviceIdentity::generate().unwrap();
        let b = DeviceIdentity::generate().unwrap();
        let err = DeviceIdentity::from_parts(a.cert_der().to_vec(), b.key_der().to_vec());
        assert!(matches!(err, Err(IdentityError::KeyMismatch)));
    }

    #[test]
    fn rejects_garbage_certificate() {
        assert!(DeviceId::from_cert_der(b"not a certificate").is_err());
    }

    #[test]
    fn debug_never_prints_the_key() {
        let identity = DeviceIdentity::generate().unwrap();
        let debug = format!("{identity:?}");
        assert!(debug.contains(&identity.id().short()));
        assert!(!debug.contains(&BASE64URL_NOPAD.encode(identity.key_der())));
    }

    #[test]
    fn file_store_persists_identity() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileKeyStore::new(dir.path().join("identity.json"));
        let first = load_or_create(&store).unwrap();
        let second = load_or_create(&store).unwrap();
        assert_eq!(first.id(), second.id());
        assert_eq!(first.key_der(), second.key_der());
    }

    #[test]
    fn file_store_reports_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.json");
        std::fs::write(&path, b"{ nope").unwrap();
        assert!(matches!(
            FileKeyStore::new(path).load(),
            Err(IdentityError::Corrupt(_))
        ));
    }

    /// Seals by flipping bits, so a test can tell a sealed key from the key.
    struct TestSealer {
        unseals: bool,
    }

    impl KeySealer for TestSealer {
        fn seal(&self, key: &[u8]) -> Result<Vec<u8>, IdentityError> {
            Ok(key.iter().map(|b| b ^ 0xa5).collect())
        }

        fn unseal(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, IdentityError> {
            if !self.unseals {
                return Err(IdentityError::Keystore("no such key".into()));
            }
            Ok(Zeroizing::new(sealed.iter().map(|b| b ^ 0xa5).collect()))
        }
    }

    fn sealed_store(path: &Path, unseals: bool) -> SealedKeyStore<TestSealer> {
        SealedKeyStore::new(path, TestSealer { unseals })
    }

    #[test]
    fn sealed_store_persists_identity_without_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.json");
        let first = load_or_create(&sealed_store(&path, true)).unwrap();
        let second = load_or_create(&sealed_store(&path, true)).unwrap();
        assert_eq!(first.id(), second.id());
        assert_eq!(first.key_der(), second.key_der());

        let file = std::fs::read_to_string(&path).unwrap();
        assert!(file.contains("\"sealed_key\""));
        assert!(!file.contains(&BASE64URL_NOPAD.encode(first.key_der())));
        let raw = std::fs::read(&path).unwrap();
        assert!(
            !raw.windows(first.key_der().len())
                .any(|w| w == first.key_der())
        );
    }

    #[test]
    fn sealed_store_deletes_a_plaintext_key_and_makes_a_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.json");
        let old = load_or_create(&FileKeyStore::new(&path)).unwrap();

        let store = sealed_store(&path, true);
        assert!(store.load().unwrap().is_none());
        assert!(!path.exists());
        let new = load_or_create(&store).unwrap();
        assert_ne!(new.id(), old.id());
        let file = std::fs::read_to_string(&path).unwrap();
        assert!(!file.contains(&BASE64URL_NOPAD.encode(old.key_der())));
        assert!(!file.contains(&BASE64URL_NOPAD.encode(new.key_der())));
    }

    #[test]
    fn a_sealed_key_that_wont_unseal_is_an_error_not_a_new_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.json");
        load_or_create(&sealed_store(&path, true)).unwrap();
        let before = std::fs::read(&path).unwrap();

        assert!(matches!(
            load_or_create(&sealed_store(&path, false)),
            Err(IdentityError::Keystore(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn sealed_store_removes_a_leftover_temp_file_and_rejects_unknown_versions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.json");
        let temp = dir.path().join("identity.json.tmp");
        std::fs::write(&temp, b"{\"version\":1,\"cert\":\"\",\"key\":\"\"}").unwrap();
        std::fs::write(&path, b"{\"version\":9}").unwrap();
        assert!(matches!(
            sealed_store(&path, true).load(),
            Err(IdentityError::Corrupt(_))
        ));
        assert!(!temp.exists());
        assert!(path.exists());
    }

    #[test]
    fn keyring_marker_holds_the_certificate_but_not_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.json");
        assert_eq!(key_location(&path).unwrap(), KeyLocation::Nowhere);
        let identity = load_or_create(&FileKeyStore::new(&path)).unwrap();
        assert_eq!(key_location(&path).unwrap(), KeyLocation::File);

        save_keyring_marker(&path, &identity).unwrap();
        assert_eq!(
            key_location(&path).unwrap(),
            KeyLocation::Keyring {
                cert: identity.cert_der().to_vec()
            }
        );
        let file = std::fs::read_to_string(&path).unwrap();
        assert!(!file.contains(&BASE64URL_NOPAD.encode(identity.key_der())));
        // Nothing that reads a key from the file takes it for one.
        assert!(FileKeyStore::new(&path).load().is_err());
        assert!(sealed_store(&path, true).load().is_err());

        std::fs::write(&path, b"{\"version\":3,\"in_keyring\":false,\"cert\":\"\"}").unwrap();
        assert!(matches!(
            key_location(&path),
            Err(IdentityError::Corrupt(_))
        ));
        std::fs::write(&path, b"{\"version\":2}").unwrap();
        assert!(matches!(
            key_location(&path),
            Err(IdentityError::Corrupt(_))
        ));
    }

    #[test]
    fn memory_store_persists_identity() {
        let store = MemoryKeyStore::default();
        let first = load_or_create(&store).unwrap();
        assert_eq!(load_or_create(&store).unwrap().id(), first.id());
    }
}
