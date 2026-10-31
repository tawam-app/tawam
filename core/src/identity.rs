//! Device identity: an Ed25519 key, a self-signed certificate and the device ID
//! derived from it (docs/protocol.md, "Identity").
//!
//! Trust is pinned to the [`DeviceId`] (SHA-256 of the public key), never to a
//! name, address or certificate field.

use std::fmt;
use std::path::PathBuf;
use std::sync::Mutex;

use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD, HEXLOWER};
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PKCS_ED25519, PublicKeyData};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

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

/// Where the identity is kept. Platforms provide secure implementations
/// (Android Keystore wrapping, Linux Secret Service); [`FileKeyStore`] is the
/// fallback and [`MemoryKeyStore`] is for tests.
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

/// Identity in a JSON file readable only by the current user (mode 0600).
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
        if stored.version != 1 {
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
            version: 1,
            cert: BASE64URL_NOPAD.encode(identity.cert_der()),
            key: BASE64URL_NOPAD.encode(identity.key_der()),
        };
        let json = Zeroizing::new(serde_json::to_vec_pretty(&stored).expect("identity serializes"));
        fsutil::write_private(&self.path, &json)?;
        Ok(())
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

    #[test]
    fn memory_store_persists_identity() {
        let store = MemoryKeyStore::default();
        let first = load_or_create(&store).unwrap();
        assert_eq!(load_or_create(&store).unwrap().id(), first.id());
    }
}
