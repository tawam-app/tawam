//! Pairing two devices (docs/protocol.md, "Pairing").
//!
//! - [`invite`]: the QR code the desktop shows, carrying a one-time secret.
//! - [`window`]: the desktop's 2-minute pairing window that checks the phone's proof.
//! - [`code`]: the 6-digit fallback for phones without a camera, using SPAKE2.

pub mod code;
pub mod invite;
pub mod window;

use std::time::Duration;

/// How long a pairing invite or code stays valid.
pub const PAIRING_TTL: Duration = Duration::from_secs(120);

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PairingError {
    #[error("pairing link is invalid: {0}")]
    BadInvite(&'static str),
    #[error("pairing window has expired")]
    Expired,
    #[error("pairing secret was already used")]
    AlreadyUsed,
    #[error("pairing proof or code is wrong")]
    BadProof,
    #[error("too many wrong codes; start pairing again")]
    RateLimited,
    #[error("pairing message is malformed")]
    Malformed,
}

/// Fills `buf` from the operating system's secure random source.
pub(crate) fn random_bytes(buf: &mut [u8]) {
    use ring::rand::SecureRandom;
    ring::rand::SystemRandom::new()
        .fill(buf)
        .expect("system random source is available");
}
