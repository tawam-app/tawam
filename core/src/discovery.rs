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
use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::sync::{LazyLock, Mutex};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::sync::broadcast;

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

    /// Builds a sighting from a desktop's TXT record, or `None` if it isn't one.
    pub fn from_txt(txt: &HashMap<String, String>, addrs: Vec<SocketAddr>) -> Option<Self> {
        Some(Self {
            short_id: txt.get("id")?.clone(),
            name: txt.get("n").cloned().unwrap_or_default(),
            platform: txt.get("t").and_then(|t| parse_platform_tag(t)),
            protocol_version: txt.get("v")?.parse().ok()?,
            addrs,
        })
    }
}

/// Where this build looks for desktops. iOS feeds addresses from
/// Network.framework; every other platform uses `mdns-sd`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscoveryKind {
    Mdns,
    Platform,
}

impl DiscoveryKind {
    pub fn current() -> Self {
        if cfg!(target_os = "ios") {
            Self::Platform
        } else {
            Self::Mdns
        }
    }
}

/// Desktops the platform resolved, for every [`Browser`] on iOS (pairing,
/// reconnect, diagnosis). The latest of each is kept: the platform says it
/// once, maybe long before anyone browses.
struct Fed {
    known: HashMap<String, DiscoveredDesktop>,
    /// Capacity is small: a slow reader skips to the latest.
    news: broadcast::Sender<DiscoveredDesktop>,
}

/// Most desktops kept: what's on the network is untrusted.
const MAX_FED: usize = 64;

static FED: LazyLock<Mutex<Fed>> = LazyLock::new(|| {
    Mutex::new(Fed {
        known: HashMap::new(),
        news: broadcast::channel(32).0,
    })
});

/// Hands a desktop the platform resolved to whoever is browsing, now or
/// later. Safe to call from any thread.
pub fn feed(desktop: DiscoveredDesktop) {
    let mut fed = FED.lock().expect("lock");
    if fed.known.len() < MAX_FED || fed.known.contains_key(&desktop.short_id) {
        fed.known.insert(desktop.short_id.clone(), desktop.clone());
    }
    let _ = fed.news.send(desktop);
}

/// The desktop `short_id` stopped announcing itself.
pub fn feed_gone(short_id: &str) {
    FED.lock().expect("lock").known.remove(short_id);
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
    inner: Inner,
}

enum Inner {
    Mdns {
        daemon: ServiceDaemon,
        events: mdns_sd::Receiver<ServiceEvent>,
    },
    Platform {
        /// Found before this browser started.
        known: Vec<DiscoveredDesktop>,
        events: broadcast::Receiver<DiscoveredDesktop>,
    },
}

impl Browser {
    pub fn start() -> Result<Self, DiscoveryError> {
        match DiscoveryKind::current() {
            DiscoveryKind::Mdns => Self::mdns(),
            DiscoveryKind::Platform => Ok(Self::platform()),
        }
    }

    fn mdns() -> Result<Self, DiscoveryError> {
        let daemon = ServiceDaemon::new()?;
        let events = daemon.browse(SERVICE_TYPE)?;
        Ok(Self {
            inner: Inner::Mdns { daemon, events },
        })
    }

    /// A browser that only sees what [`feed`] delivers. Used on iOS, and in tests.
    pub fn platform() -> Self {
        let fed = FED.lock().expect("lock");
        Self {
            inner: Inner::Platform {
                known: fed.known.values().cloned().collect(),
                events: fed.news.subscribe(),
            },
        }
    }

    /// The next desktop found (or re-announced). `None` if browsing stopped.
    pub async fn next(&mut self) -> Option<DiscoveredDesktop> {
        match &mut self.inner {
            Inner::Mdns { events, .. } => loop {
                match events.recv_async().await.ok()? {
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
                        sort_addrs(&mut addrs);
                        if let Some(desktop) = DiscoveredDesktop::from_txt(&txt, addrs) {
                            return Some(desktop);
                        }
                    }
                    _ => continue,
                }
            },
            Inner::Platform { known, events } => loop {
                if let Some(desktop) = known.pop() {
                    return Some(desktop);
                }
                match events.recv().await {
                    Ok(desktop) => return Some(desktop),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            },
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Inner::Mdns { daemon, .. } = &self.inner {
            let _ = daemon.stop_browse(SERVICE_TYPE);
            let _ = daemon.shutdown();
        }
    }
}

/// IPv4 first: more reliable on home networks than link-local IPv6.
pub fn sort_addrs(addrs: &mut [SocketAddr]) {
    addrs.sort_by_key(|a| (a.is_ipv6(), *a));
}

/// Parses an address the user typed: `192.168.1.5`, `192.168.1.5:47120`,
/// `fd00::5` or `[fd00::5]:47120`. Without a port, the default port is used.
/// Link-local IPv6 keeps its interface: `[fe80::1%4]:47120`.
pub fn parse_manual_address(input: &str) -> Result<SocketAddr, DiscoveryError> {
    let input = input.trim();
    if let Ok(addr) = input.parse::<SocketAddr>() {
        return Ok(addr);
    }
    if let Some(addr) = parse_scoped(input) {
        return Ok(addr);
    }
    let bare = input.trim_start_matches('[').trim_end_matches(']');
    // A leftover `%scope` means the scoped parse failed.
    if bare.contains('%') {
        return Err(DiscoveryError::BadAddress);
    }
    bare.parse::<IpAddr>()
        .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
        .map_err(|_| DiscoveryError::BadAddress)
}

/// `[fe80::1%4]:47120`, `fe80::1%4`, or `[fe80::1%4]`.
fn parse_scoped(input: &str) -> Option<SocketAddr> {
    let (host, port) = if let Some(rest) = input.strip_prefix('[') {
        if let Some((inside, port)) = rest.split_once("]:") {
            (inside, port.parse().ok()?)
        } else {
            (rest.strip_suffix(']')?, DEFAULT_PORT)
        }
    } else if input.contains('%') && !input.contains("]:") {
        // Bare IPv6 with a scope; a trailing `:port` would be ambiguous.
        (input, DEFAULT_PORT)
    } else {
        return None;
    };
    let (ip, scope) = host.split_once('%')?;
    let ip: Ipv6Addr = ip.parse().ok()?;
    let scope_id: u32 = scope.parse().ok()?;
    Some(SocketAddr::V6(SocketAddrV6::new(ip, port, 0, scope_id)))
}

/// `IP:port`, keeping an IPv6 interface scope (`[fe80::1%4]:47120`) that
/// [`SocketAddr`]'s `Display` drops. IPv4-mapped addresses become IPv4.
pub fn format_addr(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V6(v6) if v6.scope_id() != 0 => {
            format!("[{}%{}]:{}", v6.ip(), v6.scope_id(), v6.port())
        }
        other => SocketAddr::new(other.ip().to_canonical(), other.port()).to_string(),
    }
}

/// A dialable address that kept its IPv6 scope after canonicalising IPv4.
pub fn canonical_addr(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V6(v6) => match v6.ip().to_canonical() {
            IpAddr::V4(v4) => SocketAddr::new(IpAddr::V4(v4), v6.port()),
            IpAddr::V6(ip) => SocketAddr::V6(SocketAddrV6::new(
                ip,
                v6.port(),
                v6.flowinfo(),
                v6.scope_id(),
            )),
        },
        v4 => v4,
    }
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
        let scoped = parse_manual_address("[fe80::1%4]:47120").unwrap();
        assert_eq!(format_addr(scoped), "[fe80::1%4]:47120");
        assert_eq!(
            parse_manual_address("fe80::1%4").unwrap(),
            parse_manual_address("[fe80::1%4]").unwrap()
        );
        assert!(parse_manual_address("fe80::1%en0").is_err());
    }

    #[test]
    fn format_keeps_ipv6_scope_and_canonicalises_mapped_ipv4() {
        let scoped: SocketAddr = parse_manual_address("[fe80::abcd%7]:5000").unwrap();
        assert_eq!(format_addr(scoped), "[fe80::abcd%7]:5000");
        assert_eq!(canonical_addr(scoped), scoped);
        let mapped: SocketAddr = "[::ffff:192.168.1.5]:47120".parse().unwrap();
        assert_eq!(format_addr(mapped), "192.168.1.5:47120");
        assert_eq!(canonical_addr(mapped), "192.168.1.5:47120".parse().unwrap());
    }

    #[tokio::test]
    async fn fed_desktops_reach_platform_browsers() {
        let mut browser = Browser::platform();
        let ad = ad();
        let found = DiscoveredDesktop {
            short_id: ad.id.short(),
            name: ad.name.clone(),
            platform: Some(Platform::Linux),
            protocol_version: crate::PROTOCOL_VERSION,
            addrs: vec!["192.168.1.20:47120".parse().unwrap()],
        };
        feed(found.clone());
        let got = tokio::time::timeout(std::time::Duration::from_secs(1), browser.next())
            .await
            .expect("fed desktop in time")
            .expect("browser open");
        assert_eq!(got, found);
        assert!(got.is(&ad.id));

        // One that starts later, the pairing screen say, hears of it too.
        let mut later = Browser::platform();
        let got = tokio::time::timeout(std::time::Duration::from_secs(1), later.next())
            .await
            .expect("known desktop in time");
        assert_eq!(got, Some(found.clone()));
        feed_gone(&found.short_id);
        let mut after = Browser::platform();
        let none = tokio::time::timeout(std::time::Duration::from_millis(50), after.next());
        assert!(none.await.is_err());
    }

    #[test]
    fn discovery_kind_is_mdns_off_ios() {
        if cfg!(target_os = "ios") {
            assert_eq!(DiscoveryKind::current(), DiscoveryKind::Platform);
        } else {
            assert_eq!(DiscoveryKind::current(), DiscoveryKind::Mdns);
        }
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
