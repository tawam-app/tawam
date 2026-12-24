//! Features a build names in `Hello.capabilities` (docs/protocol.md, "Hello").
//!
//! A name is `<area>.<feature>/<n>`, or `<feature>/<n>` when there's no
//! smaller part. It is directional: each side lists what it can do, and a
//! feature is used only when both list it. Unknown names grant nothing.
//!
//! An empty list is a build from before capabilities. It is read as the
//! frozen [`legacy`] set for that platform. New builds always send
//! [`MARKER`], so a new build that supports nothing is not mistaken for one
//! of those.

use crate::Platform;
use crate::protocol::v1::{self, MediaKind};
use crate::protocol::{Body, Hello};

/// Always sent by a build that knows about capabilities. Grants no feature.
pub const MARKER: &str = "capabilities/1";

/// Clipboard text, both ways.
pub const CLIPBOARD_TEXT: &str = "clipboard.text/1";
/// Clipboard images, both ways.
pub const CLIPBOARD_IMAGE: &str = "clipboard.image/1";
/// Clipboard send/receive switches, both ways.
pub const CLIPBOARD_SETTINGS: &str = "clipboard.settings/1";
/// File drop, both ways.
pub const FILES: &str = "files/1";
/// Opening a link on the other device, both ways.
pub const LINKS: &str = "links/1";
/// Notifications shown on the desktop, dismissed or acted on from there.
pub const NOTIFY: &str = "notify/1";
/// Typed reply to a notification, desktop → phone.
pub const NOTIFY_REPLY: &str = "notify.reply/1";
/// Do Not Disturb mirrored, both ways.
pub const DND: &str = "dnd/1";
/// The phone's players, shown and controlled on the desktop.
pub const MEDIA_PHONE: &str = "media.phone/1";
/// The desktop's players, shown and controlled on the phone.
pub const MEDIA_DESKTOP: &str = "media.desktop/1";
/// The phone's call state, so the desktop can pause for a call.
pub const CALL: &str = "call/1";
/// The phone's screen, mirrored on the desktop.
pub const MIRROR: &str = "mirror/1";
/// Controlling the mirrored screen, desktop → phone.
pub const MIRROR_CONTROL: &str = "mirror.control/1";
/// The mirrored screen's sound.
pub const MIRROR_SOUND: &str = "mirror.sound/1";
/// The screen's video over a helper connection (`MediaHelper`), for phones
/// whose app can't send it itself (an iPhone's broadcast extension).
pub const MIRROR_HELPER: &str = "mirror.helper/1";
/// The phone as a webcam.
pub const WEBCAM: &str = "webcam/1";
/// The phone's battery, phone → desktop.
pub const BATTERY: &str = "battery/1";
/// Ringing the phone to find it.
pub const PHONE_RING: &str = "phone.ring/1";
/// The phone's ringer mode.
pub const PHONE_RINGER: &str = "phone.ringer/1";
/// The phone's media volume.
pub const PHONE_VOLUME: &str = "phone.volume/1";
/// The phone's flashlight.
pub const PHONE_FLASHLIGHT: &str = "phone.flashlight/1";
/// The phone's brightness.
pub const PHONE_BRIGHTNESS: &str = "phone.brightness/1";
/// A number to call, desktop → phone, as a `tel:` link.
pub const PHONE_DIAL: &str = "phone.dial/1";
/// Locking, sleeping or waking the desktop.
pub const DESKTOP_POWER: &str = "desktop.power/1";

/// What an Android phone of protocol 1 had, before capabilities. Frozen:
/// later builds must not add to this list.
const ANDROID_LEGACY: &[&str] = &[
    CLIPBOARD_TEXT,
    CLIPBOARD_IMAGE,
    CLIPBOARD_SETTINGS,
    FILES,
    LINKS,
    NOTIFY,
    NOTIFY_REPLY,
    DND,
    MEDIA_PHONE,
    MEDIA_DESKTOP,
    CALL,
    MIRROR,
    MIRROR_CONTROL,
    MIRROR_SOUND,
    WEBCAM,
    BATTERY,
    PHONE_RING,
    PHONE_RINGER,
    PHONE_VOLUME,
    PHONE_FLASHLIGHT,
    PHONE_BRIGHTNESS,
    PHONE_DIAL,
    DESKTOP_POWER,
];

/// What a Linux or Windows desktop of protocol 1 had, before capabilities.
/// Frozen: later builds must not add to this list.
const DESKTOP_LEGACY: &[&str] = ANDROID_LEGACY;

/// What a Linux or Windows desktop does now: the legacy set, and a screen
/// over a helper connection.
const DESKTOP: &[&str] = &[
    CLIPBOARD_TEXT,
    CLIPBOARD_IMAGE,
    CLIPBOARD_SETTINGS,
    FILES,
    LINKS,
    NOTIFY,
    NOTIFY_REPLY,
    DND,
    MEDIA_PHONE,
    MEDIA_DESKTOP,
    CALL,
    MIRROR,
    MIRROR_CONTROL,
    MIRROR_SOUND,
    MIRROR_HELPER,
    WEBCAM,
    BATTERY,
    PHONE_RING,
    PHONE_RINGER,
    PHONE_VOLUME,
    PHONE_FLASHLIGHT,
    PHONE_BRIGHTNESS,
    PHONE_DIAL,
    DESKTOP_POWER,
];

/// What an iPhone does so far, mostly while the app is open. No ringer,
/// media volume or Do Not Disturb: iOS gives apps none of them. The screen
/// and what apps play come from a broadcast extension over a helper
/// connection; never control of it.
const IOS: &[&str] = &[
    CLIPBOARD_TEXT,
    CLIPBOARD_IMAGE,
    CLIPBOARD_SETTINGS,
    FILES,
    LINKS,
    MIRROR,
    MIRROR_SOUND,
    MIRROR_HELPER,
    WEBCAM,
    BATTERY,
    PHONE_RING,
    PHONE_FLASHLIGHT,
    PHONE_BRIGHTNESS,
    PHONE_DIAL,
    DESKTOP_POWER,
];

/// What the Mac desktop does so far: the phone's players, but not the Mac's
/// own (macOS has no public way to see them); no Do Not Disturb yet. The
/// webcam shows in its window only: no virtual camera for other apps yet.
/// Each is added here when it works.
const MACOS: &[&str] = &[
    NOTIFY,
    NOTIFY_REPLY,
    CLIPBOARD_TEXT,
    CLIPBOARD_IMAGE,
    CLIPBOARD_SETTINGS,
    FILES,
    LINKS,
    MEDIA_PHONE,
    CALL,
    MIRROR,
    MIRROR_CONTROL,
    MIRROR_SOUND,
    MIRROR_HELPER,
    WEBCAM,
    BATTERY,
    PHONE_RING,
    PHONE_RINGER,
    PHONE_VOLUME,
    PHONE_FLASHLIGHT,
    PHONE_BRIGHTNESS,
    PHONE_DIAL,
    DESKTOP_POWER,
];

/// Features this build lists for `platform`, including [`MARKER`].
pub fn current(platform: Platform) -> Vec<String> {
    let mut names = vec![MARKER.to_string()];
    names.extend(features(platform).iter().map(|s| (*s).to_string()));
    names
}

/// The iPhone's list, including the marker. A new iPhone is not read as a
/// legacy Android: it never shipped without capabilities.
pub fn ios() -> Vec<String> {
    current(Platform::Ios)
}

/// Features `platform` has today, without the marker.
fn features(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Android => ANDROID_LEGACY,
        Platform::Linux | Platform::Windows => DESKTOP,
        Platform::Macos => MACOS,
        Platform::Ios => IOS,
    }
}

/// What a build from before capabilities had, for `platform`. No marker.
pub fn legacy(platform: Platform) -> Vec<String> {
    match platform {
        Platform::Android => ANDROID_LEGACY.iter().map(|s| (*s).to_string()).collect(),
        Platform::Linux | Platform::Windows => {
            DESKTOP_LEGACY.iter().map(|s| (*s).to_string()).collect()
        }
        // Never shipped without capabilities.
        Platform::Macos | Platform::Ios => Vec::new(),
    }
}

/// The names to use for a peer: [`legacy`] if they sent none, else what they
/// sent (unknown names kept, but they grant nothing we check for).
pub fn resolved(hello: &Hello) -> Vec<String> {
    if hello.capabilities.is_empty() {
        let platform = Platform::try_from(hello.platform()).unwrap_or(Platform::Android);
        legacy(platform)
    } else {
        hello.capabilities.clone()
    }
}

/// Names from this device's [`crate::protocol::LocalInfo`]. Empty means this
/// side is being tested as a build from before capabilities.
pub fn resolved_local(platform: Platform, capabilities: &[String]) -> Vec<String> {
    if capabilities.is_empty() {
        legacy(platform)
    } else {
        capabilities.to_vec()
    }
}

/// Whether both sides list `name`. The marker is not a feature.
pub fn both_support(ours: &[String], theirs: &[String], name: &str) -> bool {
    name != MARKER && ours.iter().any(|c| c == name) && theirs.iter().any(|c| c == name)
}

fn both_any(ours: &[String], theirs: &[String], names: &[&str]) -> bool {
    names.iter().any(|n| both_support(ours, theirs, n))
}

const PHONE_CONTROLS: &[&str] = &[
    PHONE_RING,
    PHONE_RINGER,
    PHONE_VOLUME,
    PHONE_FLASHLIGHT,
    PHONE_BRIGHTNESS,
];

const CLIPBOARD_ANY: &[&str] = &[CLIPBOARD_TEXT, CLIPBOARD_IMAGE, CLIPBOARD_SETTINGS];

const MEDIA_SESSION: &[&str] = &[MIRROR, WEBCAM];

const HELPER: &[&str] = &[MIRROR, MIRROR_HELPER];

/// Which side is deciding whether a message may go or be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Phone,
    Desktop,
}

/// Connection messages, always allowed.
fn connection_message(body: &Body) -> bool {
    matches!(
        body,
        Body::Hello(_)
            | Body::Ping(_)
            | Body::Pong(_)
            | Body::PowerState(_)
            | Body::Error(_)
            | Body::Ack(_)
            | Body::PairRequest(_)
            | Body::PairResult(_)
            | Body::PairCodeStart(_)
            | Body::PairCodeReply(_)
            | Body::PairCodeConfirm(_)
            | Body::Unpair(_)
            | Body::Allowed(_)
    )
}

/// The capability a feature message needs, when one name is enough.
fn needed(body: &Body, sender: Role) -> Need {
    match body {
        Body::ClipboardSet(_) => Need::One(CLIPBOARD_TEXT),
        Body::ClipboardSettings(_) => Need::Any(CLIPBOARD_ANY),
        Body::OpenUrl(open) => {
            if open
                .url
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case("tel:"))
            {
                Need::One(PHONE_DIAL)
            } else {
                Need::One(LINKS)
            }
        }
        Body::FileOffer(_) | Body::FileAnswer(_) | Body::FileDone(_) | Body::FileCancel(_) => {
            Need::One(FILES)
        }
        Body::NotificationPosted(_)
        | Body::NotificationRemoved(_)
        | Body::NotificationAction(_) => Need::One(NOTIFY),
        Body::NotificationReply(_) => Need::One(NOTIFY_REPLY),
        Body::DoNotDisturb(_) => Need::One(DND),
        Body::CallState(_) => Need::One(CALL),
        Body::MediaPlayers(_) | Body::MediaCommand(_) => Need::One(match sender {
            Role::Phone => {
                // Phone sends its players, or a command for the desktop's.
                if matches!(body, Body::MediaPlayers(_)) {
                    MEDIA_PHONE
                } else {
                    MEDIA_DESKTOP
                }
            }
            Role::Desktop => {
                if matches!(body, Body::MediaPlayers(_)) {
                    MEDIA_DESKTOP
                } else {
                    MEDIA_PHONE
                }
            }
        }),
        Body::MediaStart(start) => Need::One(if start.kind() == MediaKind::Camera {
            WEBCAM
        } else {
            MIRROR
        }),
        Body::MediaStop(_) | Body::MediaControl(_) | Body::MediaInfo(_) => Need::Any(MEDIA_SESSION),
        Body::MediaInput(_) => Need::One(MIRROR_CONTROL),
        // Each goes one way only.
        Body::MediaHelper(_) if sender == Role::Phone => Need::All(HELPER),
        Body::MediaHelperReady(_) if sender == Role::Desktop => Need::All(HELPER),
        Body::BatteryStatus(_) => Need::One(BATTERY),
        Body::PhoneControls(_) => Need::Any(PHONE_CONTROLS),
        Body::SetPhoneControl(msg) => Need::One(control_cap(msg)),
        Body::DesktopPower(_) | Body::DesktopPowerInfo(_) => Need::One(DESKTOP_POWER),
        _ => Need::Never,
    }
}

enum Need {
    One(&'static str),
    Any(&'static [&'static str]),
    All(&'static [&'static str]),
    /// Unknown or unmapped: do not send or use.
    Never,
}

fn control_cap(msg: &v1::SetPhoneControl) -> &'static str {
    match msg.control {
        Some(v1::set_phone_control::Control::Ring(_)) => PHONE_RING,
        Some(v1::set_phone_control::Control::Ringer(_)) => PHONE_RINGER,
        Some(v1::set_phone_control::Control::MediaVolume(_)) => PHONE_VOLUME,
        Some(v1::set_phone_control::Control::Torch(_)) => PHONE_FLASHLIGHT,
        Some(v1::set_phone_control::Control::Brightness(_)) => PHONE_BRIGHTNESS,
        None => "",
    }
}

fn need_met(need: Need, ours: &[String], theirs: &[String]) -> bool {
    match need {
        Need::One(name) => both_support(ours, theirs, name),
        Need::Any(names) => both_any(ours, theirs, names),
        Need::All(names) => names.iter().all(|n| both_support(ours, theirs, n)),
        Need::Never => false,
    }
}

/// Whether `sender` may send `body` to a peer, given both resolved lists.
pub fn may_send(body: &Body, ours: &[String], theirs: &[String], sender: Role) -> bool {
    connection_message(body) || need_met(needed(body, sender), ours, theirs)
}

/// Whether a message from `sender` may be used, given both resolved lists.
pub fn may_receive(body: &Body, ours: &[String], theirs: &[String], sender: Role) -> bool {
    may_send(body, ours, theirs, sender)
}

/// Clipboard images go on a bulk stream; both sides must list [`CLIPBOARD_IMAGE`].
pub fn may_clipboard_image(ours: &[String], theirs: &[String]) -> bool {
    both_support(ours, theirs, CLIPBOARD_IMAGE)
}

/// File bytes go on a bulk stream; both sides must list [`FILES`].
pub fn may_files(ours: &[String], theirs: &[String]) -> bool {
    both_support(ours, theirs, FILES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::v1::Platform as ProtoPlatform;

    fn hello(platform: ProtoPlatform, caps: &[&str]) -> Hello {
        let mut hello = Hello {
            capabilities: caps.iter().map(|c| (*c).to_string()).collect(),
            ..Default::default()
        };
        hello.set_platform(platform);
        hello
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn current_lists_always_include_the_marker() {
        assert!(current(Platform::Android).iter().any(|c| c == MARKER));
        assert!(current(Platform::Linux).iter().any(|c| c == MARKER));
        assert!(current(Platform::Windows).iter().any(|c| c == MARKER));
        assert_eq!(ios(), current(Platform::Ios));
        assert!(ios().iter().any(|c| c == MARKER));
        assert!(ios().iter().any(|c| c == FILES));
        assert!(ios().iter().any(|c| c == LINKS));
        assert!(ios().iter().any(|c| c == CLIPBOARD_TEXT));
        assert!(!ios().iter().any(|c| c == NOTIFY));
        assert!(ios().iter().any(|c| c == BATTERY));
        assert!(ios().iter().any(|c| c == PHONE_RING));
        assert!(ios().iter().any(|c| c == PHONE_FLASHLIGHT));
        assert!(ios().iter().any(|c| c == PHONE_BRIGHTNESS));
        assert!(ios().iter().any(|c| c == PHONE_DIAL));
        assert!(ios().iter().any(|c| c == DESKTOP_POWER));
        assert!(!ios().iter().any(|c| c == PHONE_RINGER));
        assert!(!ios().iter().any(|c| c == PHONE_VOLUME));
        assert!(!ios().iter().any(|c| c == DND));
        assert!(ios().iter().any(|c| c == WEBCAM));
        assert!(ios().iter().any(|c| c == MIRROR));
        assert!(ios().iter().any(|c| c == MIRROR_HELPER));
        assert!(ios().iter().any(|c| c == MIRROR_SOUND));
        assert!(!ios().iter().any(|c| c == MIRROR_CONTROL));
        assert!(!legacy(Platform::Android).iter().any(|c| c == MARKER));
    }

    #[test]
    fn empty_list_is_the_legacy_set_for_that_platform() {
        let android = hello(ProtoPlatform::Android, &[]);
        let linux = hello(ProtoPlatform::Linux, &[]);
        assert_eq!(resolved(&android), legacy(Platform::Android));
        assert_eq!(resolved(&linux), legacy(Platform::Linux));
        assert!(resolved(&android).iter().any(|c| c == NOTIFY_REPLY));
        assert!(!resolved(&android).iter().any(|c| c == MARKER));
    }

    #[test]
    fn old_and_new_keep_every_feature() {
        let old_phone = resolved(&hello(ProtoPlatform::Android, &[]));
        let new_desktop = current(Platform::Linux);
        assert!(both_support(&new_desktop, &old_phone, CLIPBOARD_TEXT));
        assert!(both_support(&new_desktop, &old_phone, NOTIFY_REPLY));
        assert!(both_support(&new_desktop, &old_phone, PHONE_RING));

        let new_phone = current(Platform::Android);
        let old_desktop = resolved(&hello(ProtoPlatform::Linux, &[]));
        assert!(both_support(&new_phone, &old_desktop, FILES));
        assert!(both_support(&new_phone, &old_desktop, BATTERY));
        assert!(both_support(&new_phone, &old_desktop, DESKTOP_POWER));
    }

    #[test]
    fn new_and_new_share_the_current_features() {
        let phone = current(Platform::Android);
        let desktop = current(Platform::Windows);
        assert!(both_support(&phone, &desktop, MIRROR));
        assert!(!both_support(&phone, &desktop, MARKER));
        assert!(phone.iter().any(|c| c == MARKER) && desktop.iter().any(|c| c == MARKER));
    }

    #[test]
    fn marker_only_grants_nothing() {
        let phone = names(&[MARKER]);
        let desktop = current(Platform::Linux);
        assert!(!both_support(&phone, &desktop, CLIPBOARD_TEXT));
        assert!(!both_support(&phone, &desktop, NOTIFY));
        assert!(!may_send(
            &Body::ClipboardSet(v1::ClipboardSet {
                text: "hi".into(),
                manual: false,
            }),
            &desktop,
            &phone,
            Role::Desktop,
        ));
    }

    #[test]
    fn an_iphone_offers_only_what_works_there() {
        let phone = ios();
        let desktop = current(Platform::Linux);
        assert!(both_support(&phone, &desktop, BATTERY));
        assert!(both_support(&phone, &desktop, PHONE_RING));
        assert!(both_support(&phone, &desktop, PHONE_FLASHLIGHT));
        assert!(both_support(&phone, &desktop, PHONE_BRIGHTNESS));
        assert!(both_support(&phone, &desktop, PHONE_DIAL));
        assert!(both_support(&phone, &desktop, DESKTOP_POWER));
        assert!(!both_support(&phone, &desktop, PHONE_RINGER));
        assert!(!both_support(&phone, &desktop, PHONE_VOLUME));
        assert!(!both_support(&phone, &desktop, DND));
        assert!(both_support(&phone, &desktop, FILES));
        assert!(both_support(&phone, &desktop, LINKS));
        assert!(both_support(&phone, &desktop, CLIPBOARD_TEXT));
        assert!(both_support(&phone, &desktop, CLIPBOARD_IMAGE));
        assert!(!both_support(&phone, &desktop, NOTIFY));
        let ringer = Body::SetPhoneControl(v1::SetPhoneControl {
            control: Some(v1::set_phone_control::Control::Ringer(
                v1::RingerMode::Silent as i32,
            )),
        });
        let ring = Body::SetPhoneControl(v1::SetPhoneControl {
            control: Some(v1::set_phone_control::Control::Ring(true)),
        });
        assert!(!may_send(&ringer, &desktop, &phone, Role::Desktop));
        assert!(may_send(&ring, &desktop, &phone, Role::Desktop));
        // The camera and the screen. An old desktop's screen request is
        // taken too, and refused by the app: it can't take a helper.
        let old_desktop = resolved(&hello(ProtoPlatform::Linux, &[]));
        let start = |kind: MediaKind| {
            let mut start = v1::MediaStart::default();
            start.set_kind(kind);
            Body::MediaStart(start)
        };
        let offer = Body::MediaHelper(v1::MediaHelper::default());
        assert!(may_send(&offer, &phone, &desktop, Role::Phone));
        assert!(!may_send(&offer, &phone, &old_desktop, Role::Phone));
        for desktop in [&desktop, &old_desktop] {
            assert!(may_receive(
                &start(MediaKind::Camera),
                &phone,
                desktop,
                Role::Desktop
            ));
            assert!(may_receive(
                &start(MediaKind::Screen),
                &phone,
                desktop,
                Role::Desktop
            ));
            assert!(may_send(
                &Body::MediaStop(v1::MediaStop::default()),
                &phone,
                desktop,
                Role::Phone,
            ));
            assert!(!may_receive(
                &Body::MediaInput(v1::MediaInput::default()),
                &phone,
                desktop,
                Role::Desktop,
            ));
        }
        assert!(may_send(
            &Body::PhoneControls(v1::PhoneControls {
                allowed: true,
                ringing: true,
                ..Default::default()
            }),
            &phone,
            &desktop,
            Role::Phone,
        ));
    }

    #[test]
    fn a_mac_offers_only_what_works_there() {
        let phone = current(Platform::Android);
        let mac = current(Platform::Macos);
        assert!(both_support(&phone, &mac, FILES));
        assert!(both_support(&phone, &mac, NOTIFY_REPLY));
        assert!(both_support(&phone, &mac, MIRROR));
        assert!(both_support(&phone, &mac, MIRROR_CONTROL));
        assert!(both_support(&phone, &mac, MIRROR_SOUND));
        assert!(both_support(&phone, &mac, WEBCAM));
        assert!(both_support(&phone, &mac, MEDIA_PHONE));
        assert!(!both_support(&phone, &mac, MEDIA_DESKTOP));
        assert!(!both_support(&phone, &mac, DND));
        // The phone's players go to the Mac; the Mac has none to send.
        let players = Body::MediaPlayers(v1::MediaPlayers::default());
        let command = Body::MediaCommand(v1::MediaCommand::default());
        assert!(may_send(&players, &phone, &mac, Role::Phone));
        assert!(may_send(&command, &mac, &phone, Role::Desktop));
        assert!(!may_send(&players, &mac, &phone, Role::Desktop));
        assert!(!may_send(&command, &phone, &mac, Role::Phone));
        // A released Android phone (no list) gets them too.
        let old = resolved(&hello(ProtoPlatform::Android, &[]));
        assert!(both_support(&old, &mac, MIRROR_SOUND));
        assert!(both_support(&old, &mac, MEDIA_PHONE));
    }

    #[test]
    fn unknown_names_grant_nothing() {
        let listed = names(&[MARKER, "made.up/1", "clipboard.image/2"]);
        let desktop = current(Platform::Linux);
        assert!(!both_support(&listed, &desktop, CLIPBOARD_TEXT));
        assert!(!both_support(&listed, &desktop, CLIPBOARD_IMAGE));
        let with_known = names(&[MARKER, "made.up/1", CLIPBOARD_TEXT]);
        assert!(both_support(&with_known, &desktop, CLIPBOARD_TEXT));
        assert!(!both_support(&with_known, &desktop, FILES));
    }

    #[test]
    fn unsupported_feature_is_not_sent() {
        let desktop = current(Platform::Linux);
        let phone = names(&[MARKER, CLIPBOARD_TEXT]);
        let image_settings = Body::ClipboardSettings(v1::ClipboardSettings::default());
        // Settings ride with any clipboard capability.
        assert!(may_send(&image_settings, &desktop, &phone, Role::Desktop));
        assert!(!may_send(
            &Body::FileOffer(v1::FileOffer::default()),
            &desktop,
            &phone,
            Role::Desktop,
        ));
        assert!(!may_send(
            &Body::BatteryStatus(v1::BatteryStatus {
                percent: 50,
                charging: false,
            }),
            &phone,
            &desktop,
            Role::Phone,
        ));
        // Connection messages always go.
        assert!(may_send(
            &Body::Ping(v1::Ping { nonce: 1 }),
            &desktop,
            &phone,
            Role::Desktop,
        ));
    }

    #[test]
    fn tel_links_need_dial_not_just_links() {
        let desktop = current(Platform::Linux);
        let no_dial = names(&[MARKER, LINKS]);
        let tel = Body::OpenUrl(v1::OpenUrl {
            url: "tel:+15550100".into(),
            sent_at_ms: 0,
        });
        let web = Body::OpenUrl(v1::OpenUrl {
            url: "https://example.com".into(),
            sent_at_ms: 0,
        });
        assert!(may_send(&web, &desktop, &no_dial, Role::Desktop));
        assert!(!may_send(&tel, &desktop, &no_dial, Role::Desktop));
    }

    #[test]
    fn a_helper_needs_both_sides_to_list_it_and_goes_one_way() {
        let offer = Body::MediaHelper(v1::MediaHelper::default());
        let ready = Body::MediaHelperReady(v1::MediaHelperReady::default());
        let desktop = current(Platform::Linux);
        assert!(desktop.iter().any(|c| c == MIRROR_HELPER));
        assert!(
            current(Platform::Windows)
                .iter()
                .any(|c| c == MIRROR_HELPER)
        );
        let mut phone = current(Platform::Android);
        // A phone that doesn't list it: nothing goes.
        assert!(!may_send(&offer, &phone, &desktop, Role::Phone));
        assert!(!may_send(&ready, &desktop, &phone, Role::Desktop));
        phone.push(MIRROR_HELPER.into());
        assert!(may_send(&offer, &phone, &desktop, Role::Phone));
        assert!(may_receive(&offer, &desktop, &phone, Role::Phone));
        assert!(may_send(&ready, &desktop, &phone, Role::Desktop));
        // Each the other way is never right.
        assert!(!may_receive(&offer, &phone, &desktop, Role::Desktop));
        assert!(!may_receive(&ready, &desktop, &phone, Role::Phone));
        // The screen itself is needed too.
        let no_screen = names(&[MARKER, MIRROR_HELPER]);
        assert!(!may_send(&offer, &no_screen, &desktop, Role::Phone));
        // Never assumed: no old build lists it. The iPhone does.
        for old in [
            resolved(&hello(ProtoPlatform::Linux, &[])),
            resolved(&hello(ProtoPlatform::Windows, &[])),
            resolved(&hello(ProtoPlatform::Android, &[])),
        ] {
            assert!(!old.iter().any(|c| c == MIRROR_HELPER));
            assert!(!may_send(&ready, &desktop, &old, Role::Desktop));
            assert!(!may_receive(&offer, &desktop, &old, Role::Phone));
        }
        assert!(current(Platform::Macos).iter().any(|c| c == MIRROR_HELPER));
        assert!(ios().iter().any(|c| c == MIRROR_HELPER));
        assert!(may_send(&offer, &ios(), &desktop, Role::Phone));
        assert!(may_send(&ready, &desktop, &ios(), Role::Desktop));
    }

    #[test]
    fn legacy_lists_stay_as_they_shipped() {
        // Frozen: a peer that sent none had exactly these.
        assert_eq!(legacy(Platform::Linux), names(DESKTOP_LEGACY));
        assert_eq!(legacy(Platform::Windows), names(DESKTOP_LEGACY));
        assert_eq!(legacy(Platform::Android), names(ANDROID_LEGACY));
        let mut now = names(DESKTOP_LEGACY);
        now.push(MIRROR_HELPER.into());
        let mut desktop = names(DESKTOP);
        now.sort();
        desktop.sort();
        assert_eq!(desktop, now);
    }
}
