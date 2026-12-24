//! The phone's links to its desktops, exposed to Dart. The core itself is
//! started by the platform (Android JNI, iOS C ABI; see `crate::phone_core`);
//! these functions observe it and send it commands. What is about one desktop
//! takes its `desktop_id` ([`DesktopInfo::id`]); an ID that isn't paired is an
//! error, never another desktop.

use flutter_rust_bridge::frb;

use crate::frb_generated::StreamSink;
use crate::phone_core;
use tawam_core::protocol::v1;

/// What the link is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// Not paired, or the core isn't running.
    Idle,
    /// Paired, trying to reach the desktop.
    Searching,
    Connected,
    /// Paired, but the last attempt was refused: "the desktop didn't accept
    /// this phone". No proof it unpaired this phone, so the pairing is kept
    /// and the link keeps trying; the user can forget the desktop (`unpair`).
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopInfo {
    /// Full device ID, hex.
    pub id: String,
    /// "ABCD-EFGH-IJKL-MNOP", for the user to compare.
    pub short_id: String,
    pub name: String,
}

/// A paired desktop and the link to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairedDesktop {
    pub info: DesktopInfo,
    pub link: LinkState,
    /// Tries since the last connection, while `Searching`.
    pub attempt: u32,
    /// Remote address, while `Connected`.
    pub address: Option<String>,
    /// Last round trip, while `Connected` and once measured.
    pub rtt_ms: Option<u32>,
    /// Unix time (ms) the link was last connected (now, while connected);
    /// none if it hasn't been since the core started.
    pub last_connected_ms: Option<i64>,
    /// It takes requests to lock and sleep.
    pub power: bool,
    /// Its network cards are known, so it can be woken.
    pub can_wake: bool,
}

/// Everything the UI shows about the connections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneState {
    /// False until the platform has started the core (and always on
    /// platforms that don't run a phone core).
    pub started: bool,
    /// This phone's short ID, once started.
    pub device_id: String,
    /// The paired desktops, in the order they were paired.
    pub desktops: Vec<PairedDesktop>,
}

/// A desktop announcing itself on this network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NearbyDesktop {
    /// "ABCD-EFGH-IJKL-MNOP", as the desktop window shows it.
    pub short_id: String,
    pub name: String,
    /// `IP:port`, best first; pass them all to `pair_with_code`.
    pub addresses: Vec<String>,
}

impl PhoneState {
    pub(crate) fn not_started() -> Self {
        Self {
            started: false,
            device_id: String::new(),
            desktops: Vec::new(),
        }
    }
}

#[frb(sync)]
pub fn phone_state() -> PhoneState {
    phone_core::state()
}

/// The current state, then every change.
pub async fn watch_phone_state(sink: StreamSink<PhoneState>) {
    let mut states = phone_core::subscribe();
    loop {
        let state = states.borrow_and_update().clone();
        if sink.add(state).is_err() || states.changed().await.is_err() {
            return;
        }
    }
}

/// Desktops on this network, as they're found (for about 3 minutes). Each
/// event is the whole list so far.
pub async fn watch_nearby_desktops(sink: StreamSink<Vec<NearbyDesktop>>) -> anyhow::Result<()> {
    phone_core::get()?
        .watch_nearby(move |desktops| sink.add(desktops).is_ok())
        .await
}

/// Pairs with the desktop showing `code`, reachable at any of `addresses`
/// (`IP` or `IP:port`; typed, or from a `NearbyDesktop`), tried in order.
pub async fn pair_with_code(addresses: Vec<String>, code: String) -> anyhow::Result<DesktopInfo> {
    phone_core::get()?.pair_with_code(&addresses, &code).await
}

/// Pairs using a scanned `tawam://pair?...` link.
pub async fn pair_with_link(link: String) -> anyhow::Result<DesktopInfo> {
    phone_core::get()?.pair_with_link(&link).await
}

/// Unpairs from one desktop (telling it, if connected).
pub fn unpair(desktop_id: String) -> anyhow::Result<()> {
    phone_core::get()?.unpair(&desktop_id)
}

/// The UI came to the foreground: retry now rather than after the backoff.
#[frb(sync)]
pub fn nudge() {
    if let Ok(core) = phone_core::get() {
        core.nudge("app opened");
    }
}

/// The clipboard switches, on either device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipboardSettings {
    /// Send what's copied here to the other device.
    pub send: bool,
    /// Put what's copied on the other device on this one's clipboard.
    pub receive: bool,
    /// Whether this device can sync its clipboard at all (false on a desktop
    /// with neither Wayland data-control nor X11 to reach it through).
    pub available: bool,
}

/// The clipboard switches of one desktop.
pub fn clipboard_settings(desktop_id: String) -> anyhow::Result<ClipboardSettings> {
    let s = phone_core::get()?.desktop_settings(&desktop_id)?;
    Ok(ClipboardSettings {
        send: s.clipboard_send,
        receive: s.clipboard_receive,
        available: true,
    })
}

/// Saves one desktop's switches, and tells it so its own match.
pub fn set_clipboard_settings(
    desktop_id: String,
    settings: ClipboardSettings,
) -> anyhow::Result<()> {
    phone_core::get()?.set_clipboard_switches(&desktop_id, settings.send, settings.receive)
}

/// One desktop's switches now, then each time they change from its side.
pub async fn watch_clipboard_settings(desktop_id: String, sink: StreamSink<ClipboardSettings>) {
    let mut changes = phone_core::subscribe_clipboard_settings();
    let mut last = None;
    loop {
        changes.borrow_and_update();
        // Another desktop's change wakes this too: say only what's new.
        if let Ok(settings) = clipboard_settings(desktop_id.clone()) {
            if last != Some(settings) {
                last = Some(settings);
                if sink.add(settings).is_err() {
                    return;
                }
            }
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

/// An app that has posted notifications on this phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationApp {
    pub package: String,
    pub name: String,
    /// Whether its notifications go to the desktop.
    pub enabled: bool,
    /// A password manager, bank or the like: off until the user turns it on.
    pub sensitive: bool,
}

/// Whether notifications go to the desktop at all (Android must also allow
/// Tawam to read them).
pub fn notifications_enabled(desktop_id: String) -> anyhow::Result<bool> {
    Ok(phone_core::get()?
        .desktop_settings(&desktop_id)?
        .notifications)
}

pub fn set_notifications_enabled(desktop_id: String, enabled: bool) -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_desktop_settings(&desktop_id, |s| s.notifications = enabled)
}

/// Apps that have posted notifications since Tawam could read them, by name.
pub fn notification_apps() -> anyhow::Result<Vec<NotificationApp>> {
    let mut apps: Vec<NotificationApp> = phone_core::get()?
        .notification_apps()
        .into_iter()
        .map(|(package, name, enabled)| NotificationApp {
            sensitive: tawam_core::notifications::sensitive_app(&package),
            package,
            name,
            enabled,
        })
        .collect();
    apps.sort_by_key(|a| a.name.to_lowercase());
    Ok(apps)
}

/// Turns one app's notifications on or off.
pub fn set_notification_app_enabled(package: String, enabled: bool) -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_settings(|s| s.set_app_notifications(&package, enabled))
}

/// Whether notifications that look like one-time codes go with their
/// contents hidden.
pub fn notification_hide_codes() -> anyhow::Result<bool> {
    Ok(phone_core::get()?.settings().notification_hide_codes)
}

pub fn set_notification_hide_codes(enabled: bool) -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_settings(|s| s.notification_hide_codes = enabled)
}

/// Whether Do Not Disturb follows the desktop's, and the other way round.
pub fn dnd_mirror_enabled(desktop_id: String) -> anyhow::Result<bool> {
    Ok(phone_core::get()?.desktop_settings(&desktop_id)?.dnd_mirror)
}

pub fn set_dnd_mirror_enabled(desktop_id: String, enabled: bool) -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_desktop_settings(&desktop_id, |s| s.dnd_mirror = enabled)
}

/// Whether what the phone plays shows on the desktop, to pause and skip
/// from there.
pub fn media_share_enabled(desktop_id: String) -> anyhow::Result<bool> {
    Ok(phone_core::get()?
        .desktop_settings(&desktop_id)?
        .media_share)
}

pub fn set_media_share_enabled(desktop_id: String, enabled: bool) -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_desktop_settings(&desktop_id, |s| s.media_share = enabled)
}

/// Whether the desktop may ask to show this phone's screen (the user still
/// says yes each time).
pub fn screen_mirror_enabled(desktop_id: String) -> anyhow::Result<bool> {
    Ok(phone_core::get()?
        .desktop_settings(&desktop_id)?
        .screen_mirror)
}

pub fn set_screen_mirror_enabled(desktop_id: String, enabled: bool) -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_desktop_settings(&desktop_id, |s| s.screen_mirror = enabled)
}

/// Asks a connected desktop to lock its screen.
pub fn lock_desktop(desktop_id: String) -> anyhow::Result<()> {
    phone_core::get()?.desktop_power(&desktop_id, v1::DesktopPowerAction::Lock)
}

/// Asks a connected desktop to go to sleep.
pub fn sleep_desktop(desktop_id: String) -> anyhow::Result<()> {
    phone_core::get()?.desktop_power(&desktop_id, v1::DesktopPowerAction::Sleep)
}

/// Wakes a sleeping desktop with Wake-on-LAN.
pub fn wake_desktop(desktop_id: String) -> anyhow::Result<()> {
    phone_core::get()?.wake_desktop(&desktop_id)
}

/// Whether the desktop may ring this phone and set its ringer, media volume,
/// flashlight and brightness.
pub fn phone_controls_enabled(desktop_id: String) -> anyhow::Result<bool> {
    Ok(phone_core::get()?
        .desktop_settings(&desktop_id)?
        .phone_controls)
}

pub fn set_phone_controls_enabled(desktop_id: String, enabled: bool) -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_desktop_settings(&desktop_id, |s| s.phone_controls = enabled)
}

/// Whether the phone's sound goes along with its screen.
pub fn screen_sound_enabled(desktop_id: String) -> anyhow::Result<bool> {
    Ok(phone_core::get()?
        .desktop_settings(&desktop_id)?
        .screen_sound)
}

pub fn set_screen_sound_enabled(desktop_id: String, enabled: bool) -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_desktop_settings(&desktop_id, |s| s.screen_sound = enabled)
}

/// Whether the desktop's mirror window may tap and type on this phone (Android's
/// accessibility service for it must be on too).
pub fn screen_control_enabled(desktop_id: String) -> anyhow::Result<bool> {
    Ok(phone_core::get()?
        .desktop_settings(&desktop_id)?
        .screen_control)
}

pub fn set_screen_control_enabled(desktop_id: String, enabled: bool) -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_desktop_settings(&desktop_id, |s| s.screen_control = enabled)
}

/// Whether the desktop may ask to use this phone's camera as a webcam (the
/// user still says yes each time).
pub fn camera_enabled(desktop_id: String) -> anyhow::Result<bool> {
    Ok(phone_core::get()?.desktop_settings(&desktop_id)?.camera)
}

pub fn set_camera_enabled(desktop_id: String, enabled: bool) -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_desktop_settings(&desktop_id, |s| s.camera = enabled)
}

/// Whether files the desktop sends are taken (saved to Download/Tawam).
pub fn files_receive_enabled(desktop_id: String) -> anyhow::Result<bool> {
    Ok(phone_core::get()?
        .desktop_settings(&desktop_id)?
        .files_receive)
}

pub fn set_files_receive_enabled(desktop_id: String, enabled: bool) -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_desktop_settings(&desktop_id, |s| s.files_receive = enabled)
}

/// Whether links the desktop sends show as notifications to tap.
pub fn links_enabled(desktop_id: String) -> anyhow::Result<bool> {
    let settings = phone_core::get()?.desktop_settings(&desktop_id)?;
    Ok(settings.links != tawam_core::links::LinkPolicy::Off)
}

pub fn set_links_enabled(desktop_id: String, enabled: bool) -> anyhow::Result<()> {
    use tawam_core::links::LinkPolicy;
    let core = phone_core::get()?;
    core.update_desktop_settings(&desktop_id, |s| {
        s.links = if enabled {
            LinkPolicy::Ask
        } else {
            LinkPolicy::Off
        };
    })
}

/// Whether the first-run steps are done (or were skipped). True when the
/// core isn't running: there's nothing to set up then.
#[frb(sync)]
pub fn onboarded() -> bool {
    phone_core::get().map_or(true, |core| core.settings().onboarded)
}

pub fn finish_onboarding() -> anyhow::Result<()> {
    let core = phone_core::get()?;
    core.update_settings(|s| s.onboarded = true)
}

/// The connection log (no message contents), oldest first, for a bug report.
pub fn export_log() -> anyhow::Result<String> {
    Ok(phone_core::get()?.export_log())
}

/// The phone's network, as Android reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkInfo {
    /// On Wi-Fi or Ethernet; none if unknown.
    pub on_lan: Option<bool>,
    pub vpn: bool,
    /// Wi-Fi/Ethernet addresses with prefix length, e.g. `192.168.1.5/24`.
    pub subnets: Vec<String>,
}

/// A likely reason the phone can't reach its desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Connected,
    NoNetwork,
    Vpn,
    UpdateDesktop,
    UpdatePhone,
    /// The desktop announces itself but doesn't answer: its firewall.
    Firewall,
    DifferentNetwork,
    DesktopNotRunning,
    NotFound,
    AddressChanged,
    Unknown,
}

/// What "Why isn't it connecting?" found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnosis {
    /// Most likely first; never empty.
    pub causes: Vec<Cause>,
    /// The UDP port the firewall must let through, for `Firewall`.
    pub port: u16,
    /// The error, for `Unknown`.
    pub detail: Option<String>,
    /// Where the desktop was last reached.
    pub last_address: Option<String>,
    /// The addresses just tried.
    pub tried: Vec<String>,
}

/// Retries one desktop now and looks around for a few seconds (up to about
/// 20), then says what's most likely wrong.
pub async fn diagnose(desktop_id: String, network: NetworkInfo) -> anyhow::Result<Diagnosis> {
    use tawam_core::diagnose::{conclude, Facts, Finding, Subnet};
    let core = phone_core::get()?;
    let facts = core
        .diagnose(
            &desktop_id,
            Facts {
                on_lan: network.on_lan,
                vpn: network.vpn,
                subnets: network
                    .subnets
                    .iter()
                    .filter_map(|s| Subnet::parse(s))
                    .collect(),
                ..Facts::default()
            },
        )
        .await?;
    let mut port = tawam_core::transport::DEFAULT_PORT;
    let mut detail = None;
    let causes = conclude(&facts)
        .into_iter()
        .map(|finding| match finding {
            Finding::Connected => Cause::Connected,
            Finding::NoNetwork => Cause::NoNetwork,
            Finding::Vpn => Cause::Vpn,
            Finding::UpdateNeeded {
                update_desktop: true,
            } => Cause::UpdateDesktop,
            Finding::UpdateNeeded {
                update_desktop: false,
            } => Cause::UpdatePhone,
            Finding::Firewall { port: p } => {
                port = p;
                Cause::Firewall
            }
            Finding::DifferentNetwork => Cause::DifferentNetwork,
            Finding::DesktopNotRunning => Cause::DesktopNotRunning,
            Finding::NotFound => Cause::NotFound,
            Finding::AddressChanged => Cause::AddressChanged,
            Finding::Unknown { detail: d } => {
                detail = d;
                Cause::Unknown
            }
        })
        .collect();
    Ok(Diagnosis {
        causes,
        port,
        detail,
        last_address: facts.last_addr.map(|a| a.to_string()),
        tried: core
            .tried_addresses(&desktop_id)?
            .iter()
            .map(|a| a.to_string())
            .collect(),
    })
}

/// Also tries `address` (`IP` or `IP:port`, as the desktop window shows it)
/// to reach one paired desktop.
pub fn set_desktop_address(desktop_id: String, address: String) -> anyhow::Result<()> {
    phone_core::get()?.set_desktop_address(&desktop_id, &address)
}
