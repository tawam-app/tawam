//! Where `tawamd` keeps the device key on macOS: in the login Keychain, one
//! generic-password item per state folder. `identity.json` in the state
//! folder holds only the certificate ([`identity::save_keyring_marker`]).
//!
//! If the Keychain then doesn't have the key, can't be read, or the key
//! doesn't go with the certificate, there's no identity: `tawamd` never makes
//! a new one while the old one may still be there. There is no plain-text
//! fallback.

use std::fmt;
use std::path::Path;
use std::sync::Mutex;

use objc2_core_foundation::{CFData, CFDictionary, CFRetained, CFString, CFType, kCFBooleanTrue};
use objc2_security::{
    SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate, errSecItemNotFound,
    errSecSuccess, kSecAttrAccount, kSecAttrLabel, kSecAttrService, kSecClass,
    kSecClassGenericPassword, kSecReturnData, kSecValueData,
};
use tawam_core::identity::{self, DeviceIdentity, IdentityError, KeyLocation, Zeroizing};

/// The item's service.
const SERVICE: &str = "app.tawam.DeviceKey";

/// What Keychain Access shows for the item.
const LABEL: &str = "Tawam device key";

/// The identity, and what to log about where its key is.
#[derive(Debug)]
pub struct Loaded {
    pub identity: DeviceIdentity,
    pub note: Option<String>,
}

/// Why there's no identity.
#[derive(Debug)]
pub struct Failed {
    pub error: IdentityError,
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl From<IdentityError> for Failed {
    fn from(error: IdentityError) -> Self {
        Self { error }
    }
}

/// A place the device key can be kept. The login Keychain is the real one;
/// tests use [`MemoryKeyStore`].
pub trait DeviceKeyStore: Send + Sync {
    fn fetch(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String>;
    fn store(&self, account: &str, key: &[u8]) -> Result<(), String>;
}

/// Loads this desktop's identity from `state`, or makes one.
pub fn load_or_create(state: &Path) -> Result<Loaded, Failed> {
    load_or_create_with(&LoginKeychain, state)
}

/// [`load_or_create`] against `store`, for tests.
pub fn load_or_create_with(store: &dyn DeviceKeyStore, state: &Path) -> Result<Loaded, Failed> {
    let path = state.join("identity.json");
    identity::remove_leftover_temp(&path).map_err(IdentityError::from)?;
    let account = state.to_string_lossy();

    if let KeyLocation::Keyring { cert } = identity::key_location(&path)? {
        let key = store.fetch(&account).map_err(|e| {
            IdentityError::Keystore(format!(
                "the device key is in the login Keychain, which {e}; no new \
                 identity is made while that one may still be there"
            ))
        })?;
        let Some(mut key) = key else {
            return Err(IdentityError::Keystore(format!(
                "the device key is no longer in the login Keychain; to start over \
                 with a new identity, and pair again, delete {}",
                path.display()
            ))
            .into());
        };
        let identity =
            DeviceIdentity::from_parts(cert, std::mem::take(&mut *key)).map_err(|e| {
                IdentityError::Keystore(format!(
                    "the Keychain's device key doesn't go with {}: {e}",
                    path.display()
                ))
            })?;
        return Ok(Loaded {
            identity,
            note: None,
        });
    }

    match identity::key_location(&path)? {
        KeyLocation::File => {
            return Err(IdentityError::Keystore(format!(
                "{} holds a plain-text device key, which macOS doesn't use; \
                 delete it to start over with a new identity, and pair again",
                path.display()
            ))
            .into());
        }
        KeyLocation::Nowhere | KeyLocation::Keyring { .. } => {}
    }

    let identity = DeviceIdentity::generate()?;
    store.store(&account, identity.key_der()).map_err(|e| {
        IdentityError::Keystore(format!(
            "couldn't keep the device key in the login Keychain: {e}"
        ))
    })?;
    identity::save_keyring_marker(&path, &identity)?;
    Ok(Loaded {
        identity,
        note: None,
    })
}

/// The login Keychain.
pub struct LoginKeychain;

impl DeviceKeyStore for LoginKeychain {
    fn fetch(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        keychain_fetch(account)
    }

    fn store(&self, account: &str, key: &[u8]) -> Result<(), String> {
        keychain_store(account, key)
    }
}

/// An in-memory stand-in for tests: never the user's Keychain.
#[derive(Default)]
pub struct MemoryKeyStore {
    items: Mutex<std::collections::HashMap<String, Vec<u8>>>,
    /// When set, fetch and store fail with this.
    pub fail: Mutex<Option<String>>,
}

impl DeviceKeyStore for MemoryKeyStore {
    fn fetch(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        if let Some(e) = self.fail.lock().unwrap().clone() {
            return Err(e);
        }
        Ok(self
            .items
            .lock()
            .unwrap()
            .get(account)
            .cloned()
            .map(Zeroizing::new))
    }

    fn store(&self, account: &str, key: &[u8]) -> Result<(), String> {
        if let Some(e) = self.fail.lock().unwrap().clone() {
            return Err(e);
        }
        self.items
            .lock()
            .unwrap()
            .insert(account.to_string(), key.to_vec());
        Ok(())
    }
}

fn keychain_fetch(account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    let query = query_dict(account, true)?;
    let mut found: *const CFType = std::ptr::null();
    // SAFETY: a keychain query dictionary; `found` receives a Copy-rule object.
    let status = unsafe { SecItemCopyMatching(query.as_opaque(), &mut found) };
    if status == errSecItemNotFound {
        return Ok(None);
    }
    if status != errSecSuccess {
        return Err(format!("couldn't be read (status {status})"));
    }
    let found =
        std::ptr::NonNull::new(found.cast_mut()).ok_or_else(|| "returned no key".to_string())?;
    // SAFETY: SecItemCopyMatching with kSecReturnData returns a CFData we own.
    let found = unsafe { CFRetained::from_raw(found) };
    let data = found
        .downcast::<CFData>()
        .map_err(|_| "the Keychain item isn't a key".to_string())?;
    Ok(Some(Zeroizing::new(data.to_vec())))
}

fn keychain_store(account: &str, key: &[u8]) -> Result<(), String> {
    let data = CFData::from_bytes(key);
    match keychain_fetch(account)? {
        Some(_) => {
            let query = query_dict(account, false)?;
            // SAFETY: Security.framework constants, valid for the process.
            let attrs = unsafe {
                CFDictionary::<CFString, CFType>::from_slices(&[kSecValueData], &[data.as_ref()])
            };
            // SAFETY: query names the item; attrs hold the new secret.
            let status = unsafe { SecItemUpdate(query.as_opaque(), attrs.as_opaque()) };
            if status != errSecSuccess {
                return Err(format!("couldn't update the item (status {status})"));
            }
            Ok(())
        }
        None => {
            let service = CFString::from_str(SERVICE);
            let account_cf = CFString::from_str(account);
            let label = CFString::from_str(LABEL);
            // SAFETY: Security.framework constants, valid for the process.
            let dict = unsafe {
                CFDictionary::<CFString, CFType>::from_slices(
                    &[
                        kSecClass,
                        kSecAttrService,
                        kSecAttrAccount,
                        kSecAttrLabel,
                        kSecValueData,
                    ],
                    &[
                        kSecClassGenericPassword,
                        service.as_ref(),
                        account_cf.as_ref(),
                        label.as_ref(),
                        data.as_ref(),
                    ],
                )
            };
            // SAFETY: attributes for a generic password; no result asked for.
            let status = unsafe { SecItemAdd(dict.as_opaque(), std::ptr::null_mut()) };
            if status != errSecSuccess {
                return Err(format!("couldn't add the item (status {status})"));
            }
            Ok(())
        }
    }
}

fn query_dict(
    account: &str,
    return_data: bool,
) -> Result<CFRetained<CFDictionary<CFString, CFType>>, String> {
    let service = CFString::from_str(SERVICE);
    let account_cf = CFString::from_str(account);
    if return_data {
        // SAFETY: CoreFoundation exports this constant for the process lifetime.
        let yes = unsafe { kCFBooleanTrue }.ok_or("no kCFBooleanTrue")?;
        // SAFETY: Security.framework constants, valid for the process.
        Ok(unsafe {
            CFDictionary::<CFString, CFType>::from_slices(
                &[kSecClass, kSecAttrService, kSecAttrAccount, kSecReturnData],
                &[
                    kSecClassGenericPassword,
                    service.as_ref(),
                    account_cf.as_ref(),
                    yes.as_ref(),
                ],
            )
        })
    } else {
        // SAFETY: as above.
        Ok(unsafe {
            CFDictionary::<CFString, CFType>::from_slices(
                &[kSecClass, kSecAttrService, kSecAttrAccount],
                &[
                    kSecClassGenericPassword,
                    service.as_ref(),
                    account_cf.as_ref(),
                ],
            )
        })
    }
}

/// Deletes the Keychain item for `account`. Only for cleaning up a test item.
#[allow(dead_code)]
pub fn delete_item(account: &str) -> Result<(), String> {
    let query = query_dict(account, false)?;
    // SAFETY: a query naming one generic-password item.
    let status = unsafe { SecItemDelete(query.as_opaque()) };
    if status == errSecSuccess || status == errSecItemNotFound {
        Ok(())
    } else {
        Err(format!("couldn't delete the item (status {status})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tawam_core::identity::KeyLocation;

    #[test]
    fn first_run_stores_the_key_and_a_marker() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryKeyStore::default();
        let loaded = load_or_create_with(&store, dir.path()).unwrap();
        let path = dir.path().join("identity.json");
        match identity::key_location(&path).unwrap() {
            KeyLocation::Keyring { cert } => {
                assert_eq!(cert, loaded.identity.cert_der());
            }
            other => panic!("{other:?}"),
        }
        let again = load_or_create_with(&store, dir.path()).unwrap();
        assert_eq!(again.identity.id(), loaded.identity.id());
    }

    #[test]
    fn a_missing_key_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryKeyStore::default();
        let first = load_or_create_with(&store, dir.path()).unwrap();
        store.items.lock().unwrap().clear();
        let err = load_or_create_with(&store, dir.path()).unwrap_err();
        assert!(
            err.to_string().contains("no longer in the login Keychain"),
            "{err}"
        );
        // The marker is still there: no new identity was written.
        match identity::key_location(&dir.path().join("identity.json")).unwrap() {
            KeyLocation::Keyring { cert } => assert_eq!(cert, first.identity.cert_der()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_unreadable_keychain_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryKeyStore::default();
        load_or_create_with(&store, dir.path()).unwrap();
        *store.fail.lock().unwrap() = Some("is locked".into());
        let err = load_or_create_with(&store, dir.path()).unwrap_err();
        assert!(err.to_string().contains("is locked"), "{err}");
    }
}
