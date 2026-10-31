//! The certificate a peer presents in the TLS handshake, before anything checks it.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tawam_core::identity::DeviceId;

fuzz_target!(|data: &[u8]| {
    let _ = DeviceId::from_cert_der(data);
});
