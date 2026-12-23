//! The phone's own controls, from the desktop: ring it to find it, its ringer,
//! media volume, flashlight and brightness. The platform does the work
//! (`PhoneControls.kt` on Android, `PhoneControls.swift` on iPhone); these are
//! the rules for what crosses the link, which is untrusted both ways, so
//! percentages are clamped and unknown values go. A phone that has no ringer
//! or media volume says so, and the desktop must not invent them.

use crate::protocol::{Body, v1};
use v1::set_phone_control::Control;

/// One thing the desktop's user asked of the phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Start or stop ringing.
    Ring(bool),
    Ringer(v1::RingerMode),
    /// Percent.
    MediaVolume(u32),
    Torch(bool),
    /// Percent.
    Brightness(u32),
}

impl Command {
    /// From a client's words: `control` is "ring", "ringer", "media-volume",
    /// "torch" or "brightness"; `value` a percent, 0 or 1 for off or on, or a
    /// `RingerMode` for "ringer".
    pub fn parse(control: &str, value: u32) -> Option<Self> {
        match control {
            "ring" => Some(Self::Ring(value != 0)),
            "ringer" => ringer(value as i32).map(Self::Ringer),
            "media-volume" if value <= 100 => Some(Self::MediaVolume(value)),
            "torch" => Some(Self::Torch(value != 0)),
            "brightness" if value <= 100 => Some(Self::Brightness(value)),
            _ => None,
        }
    }

    /// What the desktop sent, if it makes sense.
    pub fn from_message(msg: &v1::SetPhoneControl) -> Option<Self> {
        match msg.control? {
            Control::Ring(on) => Some(Self::Ring(on)),
            Control::Ringer(mode) => ringer(mode).map(Self::Ringer),
            Control::MediaVolume(percent) => (percent <= 100).then_some(Self::MediaVolume(percent)),
            Control::Torch(on) => Some(Self::Torch(on)),
            Control::Brightness(percent) => (percent <= 100).then_some(Self::Brightness(percent)),
        }
    }

    pub fn message(self) -> Body {
        let control = match self {
            Self::Ring(on) => Control::Ring(on),
            Self::Ringer(mode) => Control::Ringer(mode as i32),
            Self::MediaVolume(percent) => Control::MediaVolume(percent),
            Self::Torch(on) => Control::Torch(on),
            Self::Brightness(percent) => Control::Brightness(percent),
        };
        Body::SetPhoneControl(v1::SetPhoneControl {
            control: Some(control),
        })
    }
}

/// A ringer mode the phone can be set to.
fn ringer(mode: i32) -> Option<v1::RingerMode> {
    v1::RingerMode::try_from(mode)
        .ok()
        .filter(|m| *m != v1::RingerMode::Unspecified)
}

/// What the phone said, safe to show.
pub fn checked(mut msg: v1::PhoneControls) -> v1::PhoneControls {
    msg.media_volume = msg.media_volume.min(100);
    msg.brightness = msg.brightness.map(|b| b.min(100));
    if v1::RingerMode::try_from(msg.ringer).is_err() {
        msg.ringer = v1::RingerMode::Unspecified as i32;
    }
    msg
}

/// Whether the phone named a ringer mode. Unspecified (or unknown) means it
/// has none, not "normal".
pub fn has_ringer(msg: &v1::PhoneControls) -> bool {
    matches!(
        v1::RingerMode::try_from(msg.ringer),
        Ok(mode) if mode != v1::RingerMode::Unspecified
    )
}

/// Whether the phone reported a media volume. Unset means yes: Android
/// always had one, before this field.
pub fn has_media_volume(msg: &v1::PhoneControls) -> bool {
    msg.media_volume_available.unwrap_or(true)
}

/// What the phone sends: its controls, or only that they're turned off.
pub fn to_send(read: Option<&v1::PhoneControls>, allowed: bool) -> Option<Body> {
    let controls = if allowed {
        v1::PhoneControls {
            allowed: true,
            ..*read?
        }
    } else {
        v1::PhoneControls::default()
    };
    Some(Body::PhoneControls(controls))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_become_commands() {
        assert_eq!(Command::parse("ring", 1), Some(Command::Ring(true)));
        assert_eq!(Command::parse("ring", 0), Some(Command::Ring(false)));
        assert_eq!(
            Command::parse("ringer", v1::RingerMode::Silent as u32),
            Some(Command::Ringer(v1::RingerMode::Silent))
        );
        assert_eq!(
            Command::parse("media-volume", 100),
            Some(Command::MediaVolume(100))
        );
        assert_eq!(Command::parse("torch", 1), Some(Command::Torch(true)));
        assert_eq!(
            Command::parse("brightness", 0),
            Some(Command::Brightness(0))
        );
    }

    #[test]
    fn nonsense_words_are_refused() {
        assert_eq!(Command::parse("media-volume", 101), None);
        assert_eq!(Command::parse("brightness", 101), None);
        assert_eq!(Command::parse("ringer", 0), None);
        assert_eq!(Command::parse("ringer", 99), None);
        assert_eq!(Command::parse("airplane", 1), None);
    }

    #[test]
    fn messages_round_trip() {
        for command in [
            Command::Ring(true),
            Command::Ringer(v1::RingerMode::Vibrate),
            Command::MediaVolume(40),
            Command::Torch(false),
            Command::Brightness(70),
        ] {
            let Body::SetPhoneControl(msg) = command.message() else {
                panic!("expected SetPhoneControl");
            };
            assert_eq!(Command::from_message(&msg), Some(command));
        }
    }

    #[test]
    fn hostile_messages_are_refused() {
        let with = |control| v1::SetPhoneControl {
            control: Some(control),
        };
        assert_eq!(Command::from_message(&v1::SetPhoneControl::default()), None);
        assert_eq!(Command::from_message(&with(Control::Ringer(0))), None);
        assert_eq!(Command::from_message(&with(Control::Ringer(77))), None);
        assert_eq!(
            Command::from_message(&with(Control::MediaVolume(4000))),
            None
        );
        assert_eq!(Command::from_message(&with(Control::Brightness(101))), None);
    }

    #[test]
    fn what_the_phone_says_is_clamped() {
        let shown = checked(v1::PhoneControls {
            ringer: 77,
            media_volume: 4000,
            brightness: Some(900),
            ..Default::default()
        });
        assert_eq!(shown.ringer, v1::RingerMode::Unspecified as i32);
        assert_eq!(shown.media_volume, 100);
        assert_eq!(shown.brightness, Some(100));
        assert!(!has_ringer(&shown));
        assert!(has_media_volume(&shown));
    }

    #[test]
    fn a_phone_without_ringer_or_volume_says_so() {
        let android = v1::PhoneControls {
            ringer: v1::RingerMode::Normal as i32,
            media_volume: 40,
            ..Default::default()
        };
        assert!(has_ringer(&android));
        assert!(has_media_volume(&android));
        let iphone = v1::PhoneControls {
            ringer: v1::RingerMode::Unspecified as i32,
            media_volume: 0,
            media_volume_available: Some(false),
            torch_available: true,
            brightness: Some(50),
            ringing: false,
            ..Default::default()
        };
        assert!(!has_ringer(&iphone));
        assert!(!has_media_volume(&iphone));
        assert_eq!(iphone.brightness, Some(50));
    }

    #[test]
    fn turned_off_says_nothing_else() {
        let read = v1::PhoneControls {
            media_volume: 40,
            ringing: true,
            ..Default::default()
        };
        let Some(Body::PhoneControls(off)) = to_send(Some(&read), false) else {
            panic!("expected PhoneControls");
        };
        assert_eq!(off, v1::PhoneControls::default());
        let Some(Body::PhoneControls(on)) = to_send(Some(&read), true) else {
            panic!("expected PhoneControls");
        };
        assert!(on.allowed);
        assert_eq!(on.media_volume, 40);
        assert!(to_send(None, true).is_none());
    }
}
