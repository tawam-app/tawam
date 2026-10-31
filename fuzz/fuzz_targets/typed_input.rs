//! Text the user types or pastes: a pairing code, a desktop address, a device ID.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tawam_core::discovery::parse_manual_address;
use tawam_core::identity::DeviceId;
use tawam_core::pairing::code::PairingCode;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(code) = PairingCode::parse(text) {
        let digits = code.as_str();
        assert!(digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()));
    }
    let _ = parse_manual_address(text);
    if let Ok(id) = DeviceId::from_hex(text) {
        assert_eq!(DeviceId::from_hex(&id.to_hex()).ok(), Some(id));
    }
});
