//! The desktop's pairing window: opened by the user, closed after 2 minutes or
//! after the first successful pairing, whichever comes first.

use std::net::IpAddr;
use std::time::Instant;

use super::invite::{PairingInvite, PairingSecret};
use super::{PAIRING_TTL, PairingError};
use crate::identity::DeviceId;

pub struct PairingWindow {
    desktop_id: DeviceId,
    secret: Option<PairingSecret>,
    expires_at: Instant,
}

impl PairingWindow {
    /// Opens a window and returns the invite to show as a QR code.
    pub fn open(
        desktop_id: DeviceId,
        hosts: Vec<IpAddr>,
        port: u16,
        name: String,
        now: Instant,
    ) -> (Self, PairingInvite) {
        let secret = PairingSecret::generate();
        let invite = PairingInvite {
            hosts,
            port,
            desktop_id,
            secret: secret.clone(),
            name,
        };
        let window = Self {
            desktop_id,
            secret: Some(secret),
            expires_at: now + PAIRING_TTL,
        };
        (window, invite)
    }

    /// Whether the desktop should still accept unknown certificates.
    pub fn is_open(&self, now: Instant) -> bool {
        self.secret.is_some() && now < self.expires_at
    }

    /// Checks a phone's `PairRequest` proof. `phone_id` must come from the TLS
    /// session, never from the message. On success the secret is destroyed, so
    /// the same QR code can't pair a second phone.
    pub fn accept(
        &mut self,
        phone_id: &DeviceId,
        proof: &[u8],
        now: Instant,
    ) -> Result<(), PairingError> {
        let secret = self.secret.as_ref().ok_or(PairingError::AlreadyUsed)?;
        if now >= self.expires_at {
            self.secret = None;
            return Err(PairingError::Expired);
        }
        // A wrong proof leaves the window open: the real phone may still be on its way,
        // and guessing a 128-bit secret online is hopeless.
        if !secret.verify(proof, phone_id, &self.desktop_id) {
            return Err(PairingError::BadProof);
        }
        self.secret = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn id(byte: u8) -> DeviceId {
        DeviceId::from_hex(&format!("{byte:02x}").repeat(32)).unwrap()
    }

    fn open(now: Instant) -> (PairingWindow, PairingInvite) {
        PairingWindow::open(
            id(0xd1),
            vec!["10.0.0.2".parse().unwrap()],
            47120,
            "Desk".into(),
            now,
        )
    }

    #[test]
    fn phone_that_scanned_the_code_pairs_once() {
        let now = Instant::now();
        let (mut window, invite) = open(now);
        let phone = id(1);
        let proof = invite.secret.proof(&phone, &invite.desktop_id);

        assert!(window.is_open(now));
        assert_eq!(window.accept(&phone, &proof, now), Ok(()));
        assert!(!window.is_open(now));
        assert_eq!(
            window.accept(&phone, &proof, now),
            Err(PairingError::AlreadyUsed)
        );
    }

    #[test]
    fn proof_for_another_phone_is_rejected() {
        let now = Instant::now();
        let (mut window, invite) = open(now);
        let proof = invite.secret.proof(&id(1), &invite.desktop_id);
        assert_eq!(
            window.accept(&id(2), &proof, now),
            Err(PairingError::BadProof)
        );
        // The real phone can still pair afterwards.
        assert_eq!(window.accept(&id(1), &proof, now), Ok(()));
    }

    #[test]
    fn window_expires_after_two_minutes() {
        let now = Instant::now();
        let (mut window, invite) = open(now);
        let phone = id(1);
        let proof = invite.secret.proof(&phone, &invite.desktop_id);
        let later = now + Duration::from_secs(120);

        assert!(!window.is_open(later));
        assert_eq!(
            window.accept(&phone, &proof, later),
            Err(PairingError::Expired)
        );
        assert_eq!(
            window.accept(&phone, &proof, now),
            Err(PairingError::AlreadyUsed)
        );
    }
}
