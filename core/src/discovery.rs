//! Finding desktops on the local network (docs/protocol.md, "Discovery").
//!
//! The desktop advertises `_tawam._udp` over mDNS; the phone browses for it.
//! Discovery only suggests addresses: whoever answers must still pass the TLS
//! pin, so a spoofed mDNS record can't do more than waste connection attempts
//! (and, if it refuses the phone, show "didn't accept this phone" meanwhile).
//!
//! On Android, browsing also needs a `WifiManager.MulticastLock` held by the app
//! (Kotlin side), or the OS filters incoming multicast.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::Platform;
use crate::identity::DeviceId;
use crate::transport::DEFAULT_PORT;

/// DNS-SD service type, fully qualified as mdns-sd expects.
pub const SERVICE_TYPE: &str = "_tawam._udp.local.";

/// Longest name put in the TXT record (TXT strings max out at 255 bytes).
const MAX_TXT_NAME_BYTES: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    #[error("mDNS failed: {0}")]
    Mdns(#[from] mdns_sd::Error),
    #[error("not an IP address or IP:port")]
    BadAddress,
}

/// What a desktop announces about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advertisement {
    pub id: DeviceId,
    pub name: String,
    pub platform: Platform,
    pub port: u16,
}

impl Advertisement {
    /// TXT record: protocol version, short device ID, display name, platform.
    fn txt(&self) -> HashMap<String, String> {
        let mut name = self.name.clone();
        while name.len() > MAX_TXT_NAME_BYTES {
            name.pop();
        }
        HashMap::from([
            ("v".to_string(), crate::PROTOCOL_VERSION.to_string()),
            ("id".to_string(), self.id.short()),
            ("n".to_string(), name),
            ("t".to_string(), platform_tag(self.platform).to_string()),
        ])
    }
}

/// A desktop seen on the network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredDesktop {
    /// Short device ID (`ABCD-EFGH-IJKL-MNOP`); compare with [`DeviceId::short`].
    pub short_id: String,
    pub name: String,
    pub platform: Option<Platform>,
    pub protocol_version: u32,
    pub addrs: Vec<SocketAddr>,
}

impl DiscoveredDesktop {
    /// Whether this is the paired desktop `id`. The short ID is only a hint; the
    /// TLS pin checks the full ID when connecting.
    pub fn is(&self, id: &DeviceId) -> bool {
        self.short_id == id.short()
    }

    fn from_txt(txt: &HashMap<String, String>, addrs: Vec<SocketAddr>) -> Option<Self> {
        Some(Self {
            short_id: txt.get("id")?.clone(),
            name: txt.get("n").cloned().unwrap_or_default(),
            platform: txt.get("t").and_then(|t| parse_platform_tag(t)),
            protocol_version: txt.get("v")?.parse().ok()?,
            addrs,
        })
    }
}

fn platform_tag(platform: Platform) -> &'static str {
    match platform {
        Platform::Android => "android",
        Platform::Linux => "linux",
        Platform::Macos => "macos",
        Platform::Windows => "windows",
        Platform::Ios => "ios",
    }
}

fn parse_platform_tag(tag: &str) -> Option<Platform> {
    Some(match tag {
        "android" => Platform::Android,
        "linux" => Platform::Linux,
        "macos" => Platform::Macos,
        "windows" => Platform::Windows,
        "ios" => Platform::Ios,
        _ => return None,
    })
}

/// Keeps a desktop advertised until dropped.
pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advertiser {
    /// Advertises on every network interface, following address changes.
    pub fn start(ad: &Advertisement) -> Result<Self, DiscoveryError> {
        let daemon = ServiceDaemon::new()?;
        let instance = ad.id.short();
        let host = format!("tawam-{}.local.", instance.to_lowercase());
        let info = ServiceInfo::new(SERVICE_TYPE, &instance, &host, "", ad.port, ad.txt())?
            .enable_addr_auto();
        let fullname = info.get_fullname().to_string();
        daemon.register(info)?;
        Ok(Self { daemon, fullname })
    }
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        // Send the goodbye packet so phones drop us from their lists quickly.
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

/// Streams desktops as they appear. Stops browsing when dropped.
pub struct Browser {
    daemon: ServiceDaemon,
    events: mdns_sd::Receiver<ServiceEvent>,
}

impl Browser {
    pub fn start() -> Result<Self, DiscoveryError> {
        let daemon = ServiceDaemon::new()?;
        let events = daemon.browse(SERVICE_TYPE)?;
        Ok(Self { daemon, events })
    }

    /// The next desktop found (or re-announced). `None` if browsing stopped.
    pub async fn next(&mut self) -> Option<DiscoveredDesktop> {
        loop {
            match self.events.recv_async().await.ok()? {
                ServiceEvent::ServiceResolved(service) => {
                    let txt: HashMap<String, String> = service
                        .get_properties()
                        .iter()
                        .map(|p| (p.key().to_string(), p.val_str().to_string()))
                        .collect();
                    let port = service.get_port();
                    let mut addrs: Vec<SocketAddr> = service
                        .get_addresses()
                        .iter()
                        .map(|ip| SocketAddr::new(ip.to_ip_addr(), port))
                        .collect();
                    // IPv4 first: more reliable on home networks than link-local IPv6.
                    addrs.sort_by_key(|a| (a.is_ipv6(), *a));
                    if let Some(desktop) = DiscoveredDesktop::from_txt(&txt, addrs) {
                        return Some(desktop);
                    }
                }
                _ => continue,
            }
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.daemon.stop_browse(SERVICE_TYPE);
        let _ = self.daemon.shutdown();
    }
}

/// Parses an address the user typed: `192.168.1.5`, `192.168.1.5:47120`,
/// `fd00::5` or `[fd00::5]:47120`. Without a port, the default port is used.
pub fn parse_manual_address(input: &str) -> Result<SocketAddr, DiscoveryError> {
    let input = input.trim();
    if let Ok(addr) = input.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let bare = input.trim_start_matches('[').trim_end_matches(']');
    bare.parse::<IpAddr>()
        .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
        .map_err(|_| DiscoveryError::BadAddress)
}

/// Addresses to try for a paired desktop, best first, without duplicates:
/// the last address that worked (usually still right, and needs no waiting),
/// then any the user typed, then what mDNS found.
pub fn candidate_addrs(
    last_known: Option<SocketAddr>,
    manual: &[SocketAddr],
    discovered: &[SocketAddr],
) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for addr in last_known.iter().chain(manual).chain(discovered) {
        if !out.contains(addr) {
            out.push(*addr);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::DeviceIdentity;

    fn ad() -> Advertisement {
        Advertisement {
            id: DeviceIdentity::generate().unwrap().id(),
            name: "Kim's laptop".into(),
            platform: Platform::Linux,
            port: 47120,
        }
    }

    #[test]
    fn txt_round_trips() {
        let ad = ad();
        let addrs = vec!["192.168.1.20:47120".parse().unwrap()];
        let found = DiscoveredDesktop::from_txt(&ad.txt(), addrs.clone()).unwrap();
        assert!(found.is(&ad.id));
        assert_eq!(found.name, "Kim's laptop");
        assert_eq!(found.platform, Some(Platform::Linux));
        assert_eq!(found.protocol_version, crate::PROTOCOL_VERSION);
        assert_eq!(found.addrs, addrs);
    }

    #[test]
    fn records_without_id_or_version_are_ignored() {
        let mut txt = ad().txt();
        txt.remove("id");
        assert!(DiscoveredDesktop::from_txt(&txt, vec![]).is_none());
        let mut txt = ad().txt();
        txt.insert("v".into(), "x".into());
        assert!(DiscoveredDesktop::from_txt(&txt, vec![]).is_none());
    }

    #[test]
    fn long_names_are_cut_on_a_char_boundary() {
        let mut ad = ad();
        ad.name = "توأم".repeat(100); // 8 bytes per repeat
        let name = &ad.txt()["n"];
        assert!(name.len() <= MAX_TXT_NAME_BYTES);
        assert!(name.chars().all(|c| "توأم".contains(c)));
    }

    #[test]
    fn manual_addresses() {
        let p = |s| parse_manual_address(s).unwrap().to_string();
        assert_eq!(p("192.168.1.5"), "192.168.1.5:47120");
        assert_eq!(p(" 192.168.1.5:5000 "), "192.168.1.5:5000");
        assert_eq!(p("fd00::5"), "[fd00::5]:47120");
        assert_eq!(p("[fd00::5]"), "[fd00::5]:47120");
        assert_eq!(p("[fd00::5]:5000"), "[fd00::5]:5000");
        assert!(parse_manual_address("laptop.local").is_err());
        assert!(parse_manual_address("192.168.1.5:99999").is_err());
    }

    #[test]
    fn candidates_are_ordered_and_unique() {
        let a: SocketAddr = "10.0.0.1:47120".parse().unwrap();
        let b: SocketAddr = "10.0.0.2:47120".parse().unwrap();
        let c: SocketAddr = "10.0.0.3:47120".parse().unwrap();
        assert_eq!(candidate_addrs(Some(b), &[c], &[a, b, c]), vec![b, c, a]);
        assert_eq!(candidate_addrs(None, &[], &[a]), vec![a]);
    }

    /// Real multicast on this machine's interfaces. Ignored by default because
    /// CI runners and containers often block multicast; run with
    /// `cargo test -p tawam-core -- --ignored mdns`.
    #[tokio::test]
    #[ignore]
    async fn mdns_advertise_and_browse() {
        let ad = ad();
        let _advertiser = Advertiser::start(&ad).unwrap();
        let mut browser = Browser::start().unwrap();
        let found = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let desktop = browser.next().await.expect("browser running");
                if desktop.is(&ad.id) {
                    return desktop;
                }
            }
        })
        .await
        .expect("desktop found within 10 s");
        assert_eq!(found.name, "Kim's laptop");
        assert!(found.addrs.iter().all(|a| a.port() == 47120));
        assert!(!found.addrs.is_empty());
    }
}
