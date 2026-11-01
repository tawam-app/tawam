//! Where `tawamd` keeps the device key on Windows: in `identity.json`, sealed
//! with DPAPI for the current user (`CryptProtectData`), so the file is
//! useless to other users and on other machines.

use tawam_core::identity::{IdentityError, KeySealer, Zeroizing};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::w;

/// Seals with DPAPI for the current user, never showing any UI.
pub struct Dpapi;

impl KeySealer for Dpapi {
    fn seal(&self, key: &[u8]) -> Result<Vec<u8>, IdentityError> {
        let input = blob(key)?;
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: `input` points into `key`, alive for the call. On success
        // DPAPI allocates `output`, which `take` frees.
        unsafe {
            CryptProtectData(
                &input,
                w!("Tawam device key"),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
        .map_err(|e| IdentityError::Keystore(format!("DPAPI couldn't seal the key: {e}")))?;
        // SAFETY: `output` is from a successful CryptProtectData.
        Ok(unsafe { take(output) }.to_vec())
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, IdentityError> {
        let input = blob(sealed)?;
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: as in `seal`.
        unsafe {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
        .map_err(|e| IdentityError::Keystore(format!("DPAPI couldn't unseal the key: {e}")))?;
        // SAFETY: `output` is from a successful CryptUnprotectData.
        Ok(unsafe { take(output) })
    }
}

fn blob(bytes: &[u8]) -> Result<CRYPT_INTEGER_BLOB, IdentityError> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len())
            .map_err(|_| IdentityError::Keystore("too much for DPAPI".into()))?,
        // DPAPI only reads its input.
        pbData: bytes.as_ptr().cast_mut(),
    })
}

/// Copies what DPAPI returned, then wipes and frees its buffer.
///
/// # Safety
///
/// `blob` must be the output of a successful `CryptProtectData` or
/// `CryptUnprotectData`, not yet freed.
unsafe fn take(blob: CRYPT_INTEGER_BLOB) -> Zeroizing<Vec<u8>> {
    if blob.pbData.is_null() {
        return Zeroizing::new(Vec::new());
    }
    let len = blob.cbData as usize;
    // SAFETY: DPAPI's buffer holds `cbData` bytes, and is ours to free
    // (LocalFree) once copied.
    unsafe {
        let bytes = Zeroizing::new(std::slice::from_raw_parts(blob.pbData, len).to_vec());
        std::ptr::write_bytes(blob.pbData, 0, len);
        LocalFree(Some(HLOCAL(blob.pbData.cast())));
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seals_and_unseals() {
        let sealed = Dpapi.seal(b"the device key").unwrap();
        assert!(!sealed.windows(14).any(|w| w == b"the device key"));
        assert_eq!(Dpapi.unseal(&sealed).unwrap().as_slice(), b"the device key");
    }

    #[test]
    fn a_damaged_seal_is_an_error() {
        let mut sealed = Dpapi.seal(b"the device key").unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert!(matches!(
            Dpapi.unseal(&sealed),
            Err(IdentityError::Keystore(_))
        ));
    }
}
