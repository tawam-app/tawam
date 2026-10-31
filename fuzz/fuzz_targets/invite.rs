//! A scanned QR code. Anything that parses must survive `to_uri` unchanged.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tawam_core::pairing::invite::PairingInvite;

fuzz_target!(|data: &[u8]| {
    let Ok(uri) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(invite) = PairingInvite::parse(uri) {
        let again = PairingInvite::parse(&invite.to_uri()).expect("to_uri output parses");
        assert_eq!(again, invite);
    }
});
