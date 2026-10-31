//! The pairing QR code and the proof the phone answers it with.
//!
//! ```text
//! tawam://pair?v=1&h=192.168.1.20,fd00::5&p=47120&id=<desktop ID hex>&s=<secret>&n=<name>
//! ```
//!
//! The secret never goes on the wire: the phone proves it knows it with
//! `HMAC-SHA256(secret, "tawam-pair-v1" || phone_id || desktop_id)`, binding the
//! proof to both devices so it can't be replayed for another pairing.

use std::fmt;
use std::net::IpAddr;

use data_encoding::BASE64URL_NOPAD;
use ring::hmac;
use url::Url;
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::{PairingError, random_bytes};
use crate::identity::DeviceId;

const SCHEME: &str = "tawam";
const VERSION: &str = "1";
const PROOF_LABEL: &[u8] = b"tawam-pair-v1";
const MAX_NAME_CHARS: usize = 64;
const MAX_HOSTS: usize = 8;

/// The 128-bit one-time secret in a pairing invite. Wiped from memory on drop
/// and never printed.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct PairingSecret([u8; 16]);

impl PairingSecret {
    pub fn generate() -> Self {
        let mut bytes = [0; 16];
        random_bytes(&mut bytes);
        Self(bytes)
    }

    /// The proof a phone sends in `PairRequest`.
    pub fn proof(&self, phone: &DeviceId, desktop: &DeviceId) -> [u8; 32] {
        let tag = hmac::sign(&self.key(), &proof_message(phone, desktop));
        tag.as_ref().try_into().expect("HMAC-SHA256 is 32 bytes")
    }

    /// Checks a proof in constant time.
    pub fn verify(&self, proof: &[u8], phone: &DeviceId, desktop: &DeviceId) -> bool {
        hmac::verify(&self.key(), &proof_message(phone, desktop), proof).is_ok()
    }

    fn key(&self) -> hmac::Key {
        hmac::Key::new(hmac::HMAC_SHA256, &self.0)
    }
}

impl fmt::Debug for PairingSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingSecret(..)")
    }
}

fn proof_message(phone: &DeviceId, desktop: &DeviceId) -> Vec<u8> {
    [PROOF_LABEL, phone.as_bytes(), desktop.as_bytes()].concat()
}

/// What the desktop's pairing QR code carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingInvite {
    /// Addresses the phone may try, in order. IP literals only: no DNS lookups.
    pub hosts: Vec<IpAddr>,
    pub port: u16,
    /// The desktop's device ID; the phone pins it before sending anything.
    pub desktop_id: DeviceId,
    pub secret: PairingSecret,
    /// Display name, shown on the phone while pairing.
    pub name: String,
}

impl PairingInvite {
    pub fn to_uri(&self) -> String {
        let hosts = self
            .hosts
            .iter()
            .map(IpAddr::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let mut url = Url::parse(&format!("{SCHEME}://pair")).expect("static URL parses");
        url.query_pairs_mut()
            .append_pair("v", VERSION)
            .append_pair("h", &hosts)
            .append_pair("p", &self.port.to_string())
            .append_pair("id", &self.desktop_id.to_hex())
            .append_pair("s", &BASE64URL_NOPAD.encode(&self.secret.0))
            .append_pair("n", &self.name);
        url.into()
    }

    /// Parses a scanned QR code. Rejects anything unexpected rather than guessing.
    pub fn parse(uri: &str) -> Result<Self, PairingError> {
        let url = Url::parse(uri).map_err(|_| PairingError::BadInvite("not a URL"))?;
        if url.scheme() != SCHEME || url.host_str() != Some("pair") {
            return Err(PairingError::BadInvite("not a Tawam pairing link"));
        }

        let mut version = None;
        let mut hosts = None;
        let mut port = None;
        let mut desktop_id = None;
        let mut secret = None;
        let mut name = None;
        for (key, value) in url.query_pairs() {
            let slot = match key.as_ref() {
                "v" => &mut version,
                "h" => &mut hosts,
                "p" => &mut port,
                "id" => &mut desktop_id,
                "s" => &mut secret,
                "n" => &mut name,
                _ => continue, // newer invites may add fields
            };
            if slot.replace(value.into_owned()).is_some() {
                return Err(PairingError::BadInvite("duplicate field"));
            }
        }
        let field = |v: Option<String>, what| v.ok_or(PairingError::BadInvite(what));

        if field(version, "missing version")? != VERSION {
            return Err(PairingError::BadInvite("unsupported version"));
        }
        let hosts = field(hosts, "missing hosts")?
            .split(',')
            .map(|h| h.parse::<IpAddr>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| PairingError::BadInvite("host is not an IP address"))?;
        if hosts.is_empty() || hosts.len() > MAX_HOSTS {
            return Err(PairingError::BadInvite("wrong number of hosts"));
        }
        let port = field(port, "missing port")?
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or(PairingError::BadInvite("bad port"))?;
        let desktop_id = DeviceId::from_hex(&field(desktop_id, "missing device ID")?)
            .map_err(|_| PairingError::BadInvite("bad device ID"))?;
        let secret = BASE64URL_NOPAD
            .decode(field(secret, "missing secret")?.as_bytes())
            .ok()
            .and_then(|b| <[u8; 16]>::try_from(b).ok())
            .map(PairingSecret)
            .ok_or(PairingError::BadInvite("bad secret"))?;
        let name = field(name, "missing name")?;
        if name.trim().is_empty() || name.chars().count() > MAX_NAME_CHARS {
            return Err(PairingError::BadInvite("bad name"));
        }

        Ok(Self {
            hosts,
            port,
            desktop_id,
            secret,
            name,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(byte: u8) -> DeviceId {
        DeviceId::from_hex(&format!("{byte:02x}").repeat(32)).unwrap()
    }

    fn invite() -> PairingInvite {
        PairingInvite {
            hosts: vec!["192.168.1.20".parse().unwrap(), "fd00::5".parse().unwrap()],
            port: 47120,
            desktop_id: id(0xd1),
            secret: PairingSecret::generate(),
            name: "Kim's laptop & co".into(),
        }
    }

    #[test]
    fn uri_round_trips() {
        let original = invite();
        let uri = original.to_uri();
        assert!(uri.starts_with("tawam://pair?v=1&"));
        assert_eq!(PairingInvite::parse(&uri).unwrap(), original);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let uri = format!("{}&future=1", invite().to_uri());
        assert!(PairingInvite::parse(&uri).is_ok());
    }

    #[test]
    fn rejects_bad_invites() {
        let good = invite().to_uri();
        let cases = [
            ("https://pair?v=1", "not a Tawam pairing link"),
            (&good.replace("v=1", "v=2"), "unsupported version"),
            (
                &good.replace("192.168.1.20", "evil.example"),
                "host is not an IP address",
            ),
            (&good.replace("p=47120", "p=0"), "bad port"),
            (&good.replace("p=47120", "p=99999"), "bad port"),
            (&good.replace("&s=", "&s=AAAA&x="), "bad secret"),
            (&format!("{good}&v=1"), "duplicate field"),
            (&good.replace("&n=", "&x="), "missing name"),
        ];
        for (uri, reason) in cases {
            assert_eq!(
                PairingInvite::parse(uri),
                Err(PairingError::BadInvite(reason)),
                "{uri}"
            );
        }
    }

    #[test]
    fn proof_verifies_only_for_the_same_devices_and_secret() {
        let secret = PairingSecret::generate();
        let (phone, desktop) = (id(1), id(2));
        let proof = secret.proof(&phone, &desktop);
        assert!(secret.verify(&proof, &phone, &desktop));

        // Swapped roles, another phone, another secret, or a tampered proof all fail.
        assert!(!secret.verify(&proof, &desktop, &phone));
        assert!(!secret.verify(&proof, &id(3), &desktop));
        assert!(!PairingSecret::generate().verify(&proof, &phone, &desktop));
        let mut tampered = proof;
        tampered[0] ^= 1;
        assert!(!secret.verify(&tampered, &phone, &desktop));
        assert!(!secret.verify(&proof[..16], &phone, &desktop));
    }

    #[test]
    fn secret_is_never_printed() {
        let invite = invite();
        let printed = format!("{invite:?}");
        assert!(!printed.contains(&BASE64URL_NOPAD.encode(&invite.secret.0)));
    }
}
