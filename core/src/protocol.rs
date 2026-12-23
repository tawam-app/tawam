//! Wire messages (generated from `proto/tawam/v1/tawam.proto`) and the rules for
//! the opening `Hello` exchange (docs/protocol.md, "Hello").

#[allow(clippy::all, missing_docs)]
pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/tawam.v1.rs"));
}

pub use v1::envelope::Body;
pub use v1::{Envelope, ErrorCode, Hello};

use crate::{PROTOCOL_VERSION, Platform};

/// Oldest protocol version this build still talks to.
pub const MIN_PROTOCOL_VERSION: u32 = 1;

/// What this device says about itself in `Hello`.
#[derive(Clone, Debug)]
pub struct LocalInfo {
    pub name: String,
    pub platform: Platform,
    pub app_version: String,
    pub capabilities: Vec<String>,
}

impl LocalInfo {
    pub fn new(name: impl Into<String>, platform: Platform) -> Self {
        Self {
            name: name.into(),
            platform,
            app_version: crate::core_version().to_string(),
            capabilities: crate::capabilities::current(platform),
        }
    }

    pub fn hello(&self) -> Hello {
        let mut hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            min_protocol_version: MIN_PROTOCOL_VERSION,
            device_name: self.name.clone(),
            app_version: self.app_version.clone(),
            capabilities: self.capabilities.clone(),
            ..Default::default()
        };
        hello.set_platform(self.platform.into());
        hello
    }
}

/// Whether two devices can talk: their version ranges must overlap.
pub fn versions_compatible(ours: &Hello, theirs: &Hello) -> bool {
    theirs.min_protocol_version <= ours.protocol_version
        && ours.min_protocol_version <= theirs.protocol_version
}

/// Features both sides support: the intersection of their capability lists
/// after an empty list is read as the legacy set for that platform.
pub fn shared_capabilities(ours: &Hello, theirs: &Hello) -> Vec<String> {
    let ours = crate::capabilities::resolved(ours);
    let theirs = crate::capabilities::resolved(theirs);
    ours.into_iter()
        .filter(|c| c != crate::capabilities::MARKER && theirs.contains(c))
        .collect()
}

impl From<Platform> for v1::Platform {
    fn from(p: Platform) -> Self {
        match p {
            Platform::Android => v1::Platform::Android,
            Platform::Linux => v1::Platform::Linux,
            Platform::Macos => v1::Platform::Macos,
            Platform::Windows => v1::Platform::Windows,
            Platform::Ios => v1::Platform::Ios,
        }
    }
}

impl TryFrom<v1::Platform> for Platform {
    type Error = ();

    fn try_from(p: v1::Platform) -> Result<Self, ()> {
        match p {
            v1::Platform::Android => Ok(Platform::Android),
            v1::Platform::Linux => Ok(Platform::Linux),
            v1::Platform::Macos => Ok(Platform::Macos),
            v1::Platform::Windows => Ok(Platform::Windows),
            v1::Platform::Ios => Ok(Platform::Ios),
            v1::Platform::Unspecified => Err(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    fn hello(version: u32, min: u32, caps: &[&str]) -> Hello {
        Hello {
            protocol_version: version,
            min_protocol_version: min,
            capabilities: caps.iter().map(|c| c.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn version_ranges_must_overlap() {
        assert!(versions_compatible(&hello(1, 1, &[]), &hello(1, 1, &[])));
        assert!(versions_compatible(&hello(2, 1, &[]), &hello(1, 1, &[])));
        assert!(versions_compatible(&hello(3, 2, &[]), &hello(2, 1, &[])));
        assert!(!versions_compatible(&hello(3, 3, &[]), &hello(2, 1, &[])));
        assert!(!versions_compatible(&hello(1, 1, &[]), &hello(3, 2, &[])));
    }

    #[test]
    fn capabilities_intersect() {
        let ours = hello(1, 1, &["notify.reply/1", "clipboard.image/1"]);
        let theirs = hello(1, 1, &["clipboard.image/1", "files.resume/1"]);
        assert_eq!(shared_capabilities(&ours, &theirs), ["clipboard.image/1"]);
    }

    #[test]
    fn hello_round_trips_with_platform() {
        let info = LocalInfo::new("Desk", Platform::Linux);
        let bytes = info.hello().encode_to_vec();
        let decoded = Hello::decode(bytes.as_slice()).unwrap();
        assert_eq!(decoded.device_name, "Desk");
        assert_eq!(Platform::try_from(decoded.platform()), Ok(Platform::Linux));
        assert_eq!(decoded.protocol_version, PROTOCOL_VERSION);
        assert!(
            decoded
                .capabilities
                .iter()
                .any(|c| c == crate::capabilities::MARKER)
        );
        assert!(
            decoded
                .capabilities
                .iter()
                .any(|c| c == crate::capabilities::CLIPBOARD_TEXT)
        );
    }

    #[test]
    fn delivery_id_and_ack_round_trip() {
        let envelope = Envelope {
            id: 3,
            delivery_id: vec![9; 16],
            body: Some(Body::Ack(v1::Ack {
                delivery_id: vec![7; 16],
            })),
            ..Default::default()
        };
        let decoded = Envelope::decode(envelope.encode_to_vec().as_slice()).unwrap();
        assert_eq!(decoded, envelope);
    }

    #[test]
    fn clipboard_set_round_trips() {
        let envelope = Envelope {
            id: 4,
            body: Some(Body::ClipboardSet(v1::ClipboardSet {
                text: "مرحبا 👋\nline two".into(),
                manual: true,
            })),
            ..Default::default()
        };
        let decoded = Envelope::decode(envelope.encode_to_vec().as_slice()).unwrap();
        assert_eq!(decoded, envelope);
    }

    #[test]
    fn unknown_body_is_ignored_not_an_error() {
        // A newer peer may send a oneof case we don't know: it decodes with no body.
        let mut bytes = Envelope {
            id: 7,
            ..Default::default()
        }
        .encode_to_vec();
        bytes.extend_from_slice(&[0xba, 0x3e, 0x00]); // field 999, wire type 2, empty
        let envelope = Envelope::decode(bytes.as_slice()).unwrap();
        assert_eq!(envelope.id, 7);
        assert!(envelope.body.is_none());
    }
}
