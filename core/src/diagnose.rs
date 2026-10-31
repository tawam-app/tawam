//! "Why isn't it connecting?": turns what the phone can observe into likely
//! causes, most likely first. Pure, so every rule is tested here; gathering
//! the facts (mDNS, the link, Android's network state) is the app's job.

use std::net::{IpAddr, SocketAddr};

use crate::link::phone::FailureKind;

/// A network the phone is on, as an address and prefix length
/// (`192.168.1.5/24`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Subnet {
    pub addr: IpAddr,
    pub prefix: u8,
}

impl Subnet {
    /// Parses `address/prefix`.
    pub fn parse(s: &str) -> Option<Self> {
        let (addr, prefix) = s.split_once('/')?;
        let addr: IpAddr = addr.parse().ok()?;
        let prefix: u8 = prefix.parse().ok()?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        (prefix <= max).then_some(Self { addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX.checked_shl(32 - self.prefix as u32).unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX.checked_shl(128 - self.prefix as u32).unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// What the phone saw while checking.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub connected: bool,
    /// On Wi-Fi or Ethernet; `None` when unknown (not Android).
    pub on_lan: Option<bool>,
    /// A VPN is on: it can route local traffic away from the LAN.
    pub vpn: bool,
    /// The networks the phone is on (Wi-Fi/Ethernet), empty if unknown.
    pub subnets: Vec<Subnet>,
    /// Where the paired desktop announced itself over mDNS, if it did.
    pub announced: Option<Vec<SocketAddr>>,
    /// Other Tawam desktops seen over mDNS: multicast works here.
    pub other_desktops: usize,
    /// Why the last connection attempt failed.
    pub failure: Option<FailureKind>,
    /// Where the desktop was last reached.
    pub last_addr: Option<SocketAddr>,
}

/// A likely cause, with what to do about it (the app words it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    Connected,
    /// Not on Wi-Fi (or Ethernet).
    NoNetwork,
    /// A VPN is on.
    Vpn,
    /// One side needs updating; `update_desktop` says which.
    UpdateNeeded {
        update_desktop: bool,
    },
    /// The desktop announces itself but doesn't answer on `port`: its
    /// firewall most likely drops Tawam's UDP port.
    Firewall {
        port: u16,
    },
    /// The desktop was last at an address outside the phone's networks.
    DifferentNetwork,
    /// Other desktops are visible but not this one: it's off, asleep, or
    /// Tawam isn't running there.
    DesktopNotRunning,
    /// Nothing visible at all: the desktop is off or the network keeps
    /// devices apart (guest Wi-Fi, client isolation, blocked multicast).
    NotFound,
    /// Another device has the desktop's old address; it moved.
    AddressChanged,
    /// Nothing specific; the error, if any.
    Unknown {
        detail: Option<String>,
    },
}

/// Whether `addr` is on one of `subnets`; `None` if there's nothing to compare.
pub fn same_network(addr: SocketAddr, subnets: &[Subnet]) -> Option<bool> {
    if subnets.is_empty() {
        return None;
    }
    let ip = addr.ip().to_canonical();
    // Link-local IPv6 says nothing about which network it's on.
    if let IpAddr::V6(v6) = ip
        && v6.segments()[0] & 0xffc0 == 0xfe80
    {
        return None;
    }
    let comparable: Vec<_> = subnets
        .iter()
        .filter(|s| s.addr.is_ipv4() == ip.is_ipv4())
        .collect();
    if comparable.is_empty() {
        return None;
    }
    Some(comparable.iter().any(|s| s.contains(ip)))
}

/// The likely causes, most likely first; never empty.
pub fn conclude(facts: &Facts) -> Vec<Finding> {
    if facts.connected {
        return vec![Finding::Connected];
    }
    if facts.on_lan == Some(false) {
        return vec![Finding::NoNetwork];
    }
    let mut out = Vec::new();
    if let Some(FailureKind::VersionMismatch { ours, theirs }) = &facts.failure {
        out.push(Finding::UpdateNeeded {
            update_desktop: theirs < ours,
        });
    }
    if facts.vpn {
        out.push(Finding::Vpn);
    }
    if !out.is_empty() && facts.failure.as_ref().is_some_and(is_version) {
        return out; // It answered: the network is fine.
    }
    match &facts.announced {
        Some(addrs) => {
            if matches!(
                facts.failure,
                Some(FailureKind::NoAnswer | FailureKind::NoAddress)
            ) {
                let port = addrs
                    .first()
                    .map_or(crate::transport::DEFAULT_PORT, |a| a.port());
                out.push(Finding::Firewall { port });
            }
        }
        None => {
            if facts
                .last_addr
                .and_then(|a| same_network(a, &facts.subnets))
                == Some(false)
            {
                out.push(Finding::DifferentNetwork);
            }
            out.push(if facts.other_desktops > 0 {
                Finding::DesktopNotRunning
            } else {
                Finding::NotFound
            });
            if facts.failure == Some(FailureKind::WrongDevice) {
                out.push(Finding::AddressChanged);
            }
        }
    }
    if out.is_empty() {
        out.push(Finding::Unknown {
            detail: match &facts.failure {
                Some(FailureKind::Other(e)) => Some(e.clone()),
                _ => None,
            },
        });
    }
    out
}

fn is_version(kind: &FailureKind) -> bool {
    matches!(kind, FailureKind::VersionMismatch { .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subnet(s: &str) -> Subnet {
        Subnet::parse(s).unwrap()
    }

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn home() -> Facts {
        Facts {
            on_lan: Some(true),
            subnets: vec![subnet("192.168.1.23/24")],
            last_addr: Some(addr("192.168.1.10:47120")),
            failure: Some(FailureKind::NoAnswer),
            ..Facts::default()
        }
    }

    #[test]
    fn subnets_parse_and_match() {
        let net = subnet("192.168.1.23/24");
        assert!(net.contains("192.168.1.200".parse().unwrap()));
        assert!(!net.contains("192.168.2.1".parse().unwrap()));
        assert!(net.contains("::ffff:192.168.1.9".parse().unwrap()));
        assert!(subnet("10.0.0.1/0").contains("8.8.8.8".parse().unwrap()));
        assert!(subnet("fd00::5/64").contains("fd00::9".parse().unwrap()));
        assert!(!subnet("fd00::5/64").contains("fd01::9".parse().unwrap()));
        assert_eq!(Subnet::parse("192.168.1.1/33"), None);
        assert_eq!(Subnet::parse("192.168.1.1"), None);
        assert_eq!(Subnet::parse("nonsense/24"), None);
    }

    #[test]
    fn same_network_needs_something_comparable() {
        let nets = [subnet("192.168.1.23/24")];
        assert_eq!(same_network(addr("192.168.1.10:1"), &nets), Some(true));
        assert_eq!(same_network(addr("10.0.0.4:1"), &nets), Some(false));
        assert_eq!(same_network(addr("[fd00::1]:1"), &nets), None);
        assert_eq!(
            same_network(addr("[fe80::1]:1"), &[subnet("fe80::2/64")]),
            None
        );
        assert_eq!(same_network(addr("10.0.0.4:1"), &[]), None);
    }

    #[test]
    fn connected_is_all_there_is() {
        let facts = Facts {
            connected: true,
            vpn: true,
            ..home()
        };
        assert_eq!(conclude(&facts), [Finding::Connected]);
    }

    #[test]
    fn no_network_trumps_everything_else() {
        let facts = Facts {
            on_lan: Some(false),
            vpn: true,
            ..home()
        };
        assert_eq!(conclude(&facts), [Finding::NoNetwork]);
    }

    #[test]
    fn announced_but_silent_is_the_firewall() {
        let facts = Facts {
            announced: Some(vec![addr("192.168.1.10:47121")]),
            ..home()
        };
        assert_eq!(conclude(&facts), [Finding::Firewall { port: 47121 }]);
    }

    #[test]
    fn unseen_with_others_around_means_not_running() {
        let facts = Facts {
            other_desktops: 1,
            ..home()
        };
        assert_eq!(conclude(&facts), [Finding::DesktopNotRunning]);
    }

    #[test]
    fn nothing_seen_at_all() {
        assert_eq!(conclude(&home()), [Finding::NotFound]);
    }

    #[test]
    fn last_address_elsewhere_is_another_network() {
        let facts = Facts {
            last_addr: Some(addr("10.0.0.4:47120")),
            ..home()
        };
        assert_eq!(
            conclude(&facts),
            [Finding::DifferentNetwork, Finding::NotFound]
        );
    }

    #[test]
    fn someone_else_at_the_old_address() {
        let facts = Facts {
            failure: Some(FailureKind::WrongDevice),
            ..home()
        };
        assert_eq!(
            conclude(&facts),
            [Finding::NotFound, Finding::AddressChanged]
        );
    }

    #[test]
    fn version_mismatch_says_which_side_to_update() {
        let older_desktop = Facts {
            failure: Some(FailureKind::VersionMismatch { ours: 2, theirs: 1 }),
            ..home()
        };
        assert_eq!(
            conclude(&older_desktop),
            [Finding::UpdateNeeded {
                update_desktop: true
            }]
        );
        let older_phone = Facts {
            failure: Some(FailureKind::VersionMismatch { ours: 1, theirs: 2 }),
            vpn: true,
            ..home()
        };
        assert_eq!(
            conclude(&older_phone),
            [
                Finding::UpdateNeeded {
                    update_desktop: false
                },
                Finding::Vpn
            ]
        );
    }

    #[test]
    fn vpn_comes_first_when_unseen() {
        let facts = Facts {
            vpn: true,
            ..home()
        };
        assert_eq!(conclude(&facts), [Finding::Vpn, Finding::NotFound]);
    }

    #[test]
    fn announced_and_failing_otherwise_is_unknown() {
        let facts = Facts {
            announced: Some(vec![addr("192.168.1.10:47120")]),
            failure: Some(FailureKind::Other("framing error".into())),
            ..home()
        };
        assert_eq!(
            conclude(&facts),
            [Finding::Unknown {
                detail: Some("framing error".into())
            }]
        );
    }
}
