//! Pairing with a 6-digit code, for phones without a camera.
//!
//! Six digits are far too few to put in a hash (an eavesdropper would brute-force
//! them offline), so the code is the password of a SPAKE2 exchange bound to both
//! device IDs. An attacker gets one guess per exchange, and the desktop allows
//! [`MAX_CODE_ATTEMPTS`] wrong confirmations before the code is dead.
//!
//! Flow (docs/protocol.md): `PairCodeStart { spake_msg }` → `PairCodeReply { spake_msg }`,
//! then each side sends its confirmation tag and checks the other's.

use std::fmt;
use std::time::Instant;

use ring::hmac;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::{PAIRING_TTL, PairingError, random_bytes};
use crate::identity::DeviceId;

pub const MAX_CODE_ATTEMPTS: u8 = 3;
const CONFIRM_LABEL: &[u8] = b"tawam-code-confirm-v1";

/// A 6-digit pairing code. Wiped from memory on drop.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct PairingCode(String);

impl PairingCode {
    /// A uniformly random code from 000000 to 999999.
    pub fn generate() -> Self {
        // Largest multiple of 1,000,000 that fits in u32; rejecting values above it
        // keeps every code equally likely.
        const LIMIT: u32 = u32::MAX - u32::MAX % 1_000_000;
        loop {
            let mut bytes = [0; 4];
            random_bytes(&mut bytes);
            let n = u32::from_le_bytes(bytes);
            if n < LIMIT {
                return Self(format!("{:06}", n % 1_000_000));
            }
        }
    }

    /// Parses what the user typed. Spaces and dashes are ignored, and Arabic-Indic
    /// (٠–٩) and Persian (۰–۹) digits are accepted, since Tawam users often type on
    /// Arabic keyboards.
    pub fn parse(input: &str) -> Result<Self, PairingError> {
        let digits: String = input
            .chars()
            .filter(|c| !matches!(c, ' ' | '-'))
            .map(|c| match c {
                '\u{0660}'..='\u{0669}' => char::from(b'0' + (c as u32 - 0x0660) as u8),
                '\u{06F0}'..='\u{06F9}' => char::from(b'0' + (c as u32 - 0x06F0) as u8),
                _ => c,
            })
            .collect();
        if digits.len() == 6 && digits.chars().all(|c| c.is_ascii_digit()) {
            Ok(Self(digits))
        } else {
            Err(PairingError::Malformed)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingCode(..)")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeRole {
    Desktop,
    Phone,
}

impl CodeRole {
    fn byte(self) -> u8 {
        match self {
            CodeRole::Desktop => b'D',
            CodeRole::Phone => b'P',
        }
    }

    fn other(self) -> Self {
        match self {
            CodeRole::Desktop => CodeRole::Phone,
            CodeRole::Phone => CodeRole::Desktop,
        }
    }
}

/// One side of a SPAKE2 exchange, between sending our message and receiving theirs.
pub struct CodeExchange {
    spake: Spake2<Ed25519Group>,
    role: CodeRole,
    desktop: DeviceId,
    phone: DeviceId,
}

impl CodeExchange {
    /// Starts an exchange. Returns the SPAKE2 message to send to the other side.
    /// The desktop is SPAKE2 side A, the phone side B.
    pub fn start(
        role: CodeRole,
        code: &PairingCode,
        desktop: DeviceId,
        phone: DeviceId,
    ) -> (Self, Vec<u8>) {
        let password = Password::new(code.as_str().as_bytes());
        let id_a = Identity::new(desktop.as_bytes());
        let id_b = Identity::new(phone.as_bytes());
        let (spake, message) = match role {
            CodeRole::Desktop => Spake2::<Ed25519Group>::start_a(&password, &id_a, &id_b),
            CodeRole::Phone => Spake2::<Ed25519Group>::start_b(&password, &id_a, &id_b),
        };
        let exchange = Self {
            spake,
            role,
            desktop,
            phone,
        };
        (exchange, message)
    }

    /// Completes the exchange with the other side's message. This succeeds even
    /// with a wrong code (the keys just differ); the confirmation tags catch that.
    pub fn finish(self, their_message: &[u8]) -> Result<CodeKey, PairingError> {
        let key = self
            .spake
            .finish(their_message)
            .map_err(|_| PairingError::Malformed)?;
        Ok(CodeKey {
            key: Zeroizing::new(key),
            role: self.role,
            desktop: self.desktop,
            phone: self.phone,
        })
    }
}

/// The key both sides derived. Equal on both sides only if the codes matched.
pub struct CodeKey {
    key: Zeroizing<Vec<u8>>,
    role: CodeRole,
    desktop: DeviceId,
    phone: DeviceId,
}

impl CodeKey {
    /// Our confirmation tag, to send to the other side.
    pub fn confirmation(&self) -> [u8; 32] {
        let tag = hmac::sign(&self.mac_key(), &self.confirm_message(self.role));
        tag.as_ref().try_into().expect("HMAC-SHA256 is 32 bytes")
    }

    /// Checks the other side's tag in constant time.
    pub fn verify_peer(&self, tag: &[u8]) -> bool {
        hmac::verify(
            &self.mac_key(),
            &self.confirm_message(self.role.other()),
            tag,
        )
        .is_ok()
    }

    fn mac_key(&self) -> hmac::Key {
        hmac::Key::new(hmac::HMAC_SHA256, &self.key)
    }

    fn confirm_message(&self, role: CodeRole) -> Vec<u8> {
        [
            CONFIRM_LABEL,
            &[role.byte()],
            self.desktop.as_bytes(),
            self.phone.as_bytes(),
        ]
        .concat()
    }
}

/// The desktop's side of code pairing: shows the code, counts wrong attempts.
pub struct CodeWindow {
    code: PairingCode,
    attempts_left: u8,
    expires_at: Instant,
    paired: bool,
}

impl CodeWindow {
    pub fn open(now: Instant) -> Self {
        Self {
            code: PairingCode::generate(),
            attempts_left: MAX_CODE_ATTEMPTS,
            expires_at: now + PAIRING_TTL,
            paired: false,
        }
    }

    /// Whether the desktop should still accept unknown certificates for code pairing.
    pub fn is_open(&self, now: Instant) -> bool {
        self.check(now).is_ok()
    }

    /// The code to show on screen.
    pub fn code(&self) -> &PairingCode {
        &self.code
    }

    /// Starts an exchange with a phone, if the window still allows one.
    pub fn start(
        &self,
        desktop: DeviceId,
        phone: DeviceId,
        now: Instant,
    ) -> Result<(CodeExchange, Vec<u8>), PairingError> {
        self.check(now)?;
        Ok(CodeExchange::start(
            CodeRole::Desktop,
            &self.code,
            desktop,
            phone,
        ))
    }

    /// Checks the phone's confirmation tag. Each wrong tag uses up an attempt;
    /// after [`MAX_CODE_ATTEMPTS`] the window is closed for good.
    pub fn confirm(
        &mut self,
        key: &CodeKey,
        phone_tag: &[u8],
        now: Instant,
    ) -> Result<(), PairingError> {
        self.check(now)?;
        if key.verify_peer(phone_tag) {
            self.paired = true;
            Ok(())
        } else {
            self.attempts_left -= 1;
            Err(if self.attempts_left == 0 {
                PairingError::RateLimited
            } else {
                PairingError::BadProof
            })
        }
    }

    fn check(&self, now: Instant) -> Result<(), PairingError> {
        if self.paired {
            Err(PairingError::AlreadyUsed)
        } else if self.attempts_left == 0 {
            Err(PairingError::RateLimited)
        } else if now >= self.expires_at {
            Err(PairingError::Expired)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn id(byte: u8) -> DeviceId {
        DeviceId::from_hex(&format!("{byte:02x}").repeat(32)).unwrap()
    }

    /// Runs a full exchange; returns (desktop key, phone key).
    fn exchange(desktop_code: &PairingCode, phone_code: &PairingCode) -> (CodeKey, CodeKey) {
        let (desktop, phone) = (id(0xd1), id(0x01));
        let (d, d_msg) = CodeExchange::start(CodeRole::Desktop, desktop_code, desktop, phone);
        let (p, p_msg) = CodeExchange::start(CodeRole::Phone, phone_code, desktop, phone);
        (d.finish(&p_msg).unwrap(), p.finish(&d_msg).unwrap())
    }

    #[test]
    fn same_code_confirms_both_ways() {
        let code = PairingCode::generate();
        let (desktop, phone) = exchange(&code, &code);
        assert!(desktop.verify_peer(&phone.confirmation()));
        assert!(phone.verify_peer(&desktop.confirmation()));
        // A side's own tag is not accepted as the peer's (no reflection).
        assert!(!desktop.verify_peer(&desktop.confirmation()));
    }

    #[test]
    fn wrong_code_fails_confirmation() {
        let (desktop, phone) = exchange(
            &PairingCode::parse("123456").unwrap(),
            &PairingCode::parse("123457").unwrap(),
        );
        assert!(!desktop.verify_peer(&phone.confirmation()));
        assert!(!phone.verify_peer(&desktop.confirmation()));
    }

    #[test]
    fn garbage_message_is_malformed() {
        let code = PairingCode::generate();
        let (d, _) = CodeExchange::start(CodeRole::Desktop, &code, id(1), id(2));
        assert!(matches!(d.finish(b"junk"), Err(PairingError::Malformed)));
    }

    #[test]
    fn three_wrong_codes_lock_the_window() {
        let now = Instant::now();
        let mut window = CodeWindow::open(now);
        let wrong = if window.code().as_str() == "000000" {
            "000001"
        } else {
            "000000"
        };
        let wrong = PairingCode::parse(wrong).unwrap();
        let (desktop, phone) = (id(0xd1), id(0x01));

        for attempt in 1..=MAX_CODE_ATTEMPTS {
            let (d, d_msg) = window.start(desktop, phone, now).unwrap();
            let (p, p_msg) = CodeExchange::start(CodeRole::Phone, &wrong, desktop, phone);
            let d_key = d.finish(&p_msg).unwrap();
            let p_key = p.finish(&d_msg).unwrap();
            let expected = if attempt == MAX_CODE_ATTEMPTS {
                PairingError::RateLimited
            } else {
                PairingError::BadProof
            };
            assert_eq!(
                window.confirm(&d_key, &p_key.confirmation(), now),
                Err(expected)
            );
        }
        assert!(matches!(
            window.start(desktop, phone, now),
            Err(PairingError::RateLimited)
        ));
    }

    #[test]
    fn right_code_pairs_once() {
        let now = Instant::now();
        let mut window = CodeWindow::open(now);
        let typed = PairingCode::parse(window.code().as_str()).unwrap();
        let (desktop, phone) = (id(0xd1), id(0x01));
        let (d, d_msg) = window.start(desktop, phone, now).unwrap();
        let (p, p_msg) = CodeExchange::start(CodeRole::Phone, &typed, desktop, phone);
        let d_key = d.finish(&p_msg).unwrap();
        let p_key = p.finish(&d_msg).unwrap();

        assert_eq!(window.confirm(&d_key, &p_key.confirmation(), now), Ok(()));
        assert!(p_key.verify_peer(&d_key.confirmation()));
        assert!(matches!(
            window.start(desktop, phone, now),
            Err(PairingError::AlreadyUsed)
        ));
    }

    #[test]
    fn code_window_expires() {
        let now = Instant::now();
        let window = CodeWindow::open(now);
        assert!(matches!(
            window.start(id(1), id(2), now + Duration::from_secs(120)),
            Err(PairingError::Expired)
        ));
    }

    #[test]
    fn codes_are_six_digits_and_parse_leniently() {
        for _ in 0..100 {
            let code = PairingCode::generate();
            assert_eq!(code.as_str().len(), 6);
            assert!(code.as_str().chars().all(|c| c.is_ascii_digit()));
        }
        assert_eq!(PairingCode::parse("123 456").unwrap().as_str(), "123456");
        assert_eq!(PairingCode::parse("123-456").unwrap().as_str(), "123456");
        assert!(PairingCode::parse("12345").is_err());
        assert!(PairingCode::parse("12345a").is_err());
        assert_eq!(PairingCode::parse("١٢٣ ٤٥٦").unwrap().as_str(), "123456");
        assert_eq!(PairingCode::parse("۰۹۸۷۶۵").unwrap().as_str(), "098765");
        assert!(PairingCode::parse("１２３４５６").is_err()); // full-width digits
    }
}
