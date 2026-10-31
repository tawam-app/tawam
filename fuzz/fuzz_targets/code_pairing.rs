//! Code pairing from the desktop's side, against a hostile phone: its SPAKE2
//! message and confirmation tag are arbitrary bytes. Nothing may panic, and
//! the tag must never verify (that would mean pairing without the code).

#![no_main]

use libfuzzer_sys::fuzz_target;
use tawam_core::identity::DeviceId;
use tawam_core::pairing::code::{CodeExchange, CodeRole, PairingCode};

fuzz_target!(|data: &[u8]| {
    let (message, tag) = data.split_at(data.len().min(33));
    let code = PairingCode::parse("123456").expect("valid code");
    let (exchange, _) = CodeExchange::start(
        CodeRole::Desktop,
        &code,
        DeviceId::from_spki(b"desktop"),
        DeviceId::from_spki(b"phone"),
    );
    if let Ok(key) = exchange.finish(message) {
        assert!(!key.verify_peer(tag), "forged confirmation accepted");
    }
});
