//! The phone's battery on the desktop: what's worth sending, and when to
//! alert. Android reports the battery far more often than it changes, so the
//! phone sends only changes; the desktop alerts once per low or full spell.

use crate::protocol::{Body, v1};

/// Alert at this percent or below, while not charging.
pub const LOW_PERCENT: u32 = 20;

/// The low alert can come again once the battery is above this, so that
/// hovering around [`LOW_PERCENT`] doesn't repeat it.
const LOW_CLEARS_ABOVE: u32 = 25;

/// The full alert can come again once the battery is below this.
const FULL_CLEARS_BELOW: u32 = 95;

/// The phone's battery, as read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub percent: u32,
    pub charging: bool,
}

impl Battery {
    /// What the other side sent, if it makes sense.
    pub fn from_message(msg: &v1::BatteryStatus) -> Option<Self> {
        (msg.percent <= 100).then_some(Self {
            percent: msg.percent,
            charging: msg.charging,
        })
    }

    fn message(self) -> Body {
        Body::BatteryStatus(v1::BatteryStatus {
            percent: self.percent,
            charging: self.charging,
        })
    }
}

/// Phone: the battery as last read.
#[derive(Debug, Default)]
pub struct Reporter {
    last: Option<Battery>,
}

impl Reporter {
    /// The platform read the battery: what to send, if it changed.
    pub fn read(&mut self, battery: Battery) -> Option<Body> {
        if self.last == Some(battery) || battery.percent > 100 {
            return None;
        }
        self.last = Some(battery);
        Some(battery.message())
    }

    /// A connection came up: what to tell the desktop, if it's known yet.
    pub fn connected(&self) -> Option<Body> {
        self.last.map(Battery::message)
    }
}

/// What to tell the user about a battery reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
    Low,
    Full,
}

/// Desktop: one phone's alerts. Kept across reconnects, so a phone that
/// drops off and comes back at 18 % doesn't alert again.
#[derive(Debug, Default)]
pub struct Alerts {
    low_shown: bool,
    full_shown: bool,
}

impl Alerts {
    pub fn update(&mut self, battery: Battery) -> Option<Alert> {
        if battery.charging || battery.percent > LOW_CLEARS_ABOVE {
            self.low_shown = false;
        }
        if !battery.charging || battery.percent < FULL_CLEARS_BELOW {
            self.full_shown = false;
        }
        if !battery.charging && battery.percent <= LOW_PERCENT && !self.low_shown {
            self.low_shown = true;
            return Some(Alert::Low);
        }
        if battery.charging && battery.percent == 100 && !self.full_shown {
            self.full_shown = true;
            return Some(Alert::Full);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on_battery(percent: u32) -> Battery {
        Battery {
            percent,
            charging: false,
        }
    }

    fn charging(percent: u32) -> Battery {
        Battery {
            percent,
            charging: true,
        }
    }

    #[test]
    fn sends_only_changes() {
        let mut reporter = Reporter::default();
        assert!(reporter.connected().is_none());
        assert!(reporter.read(on_battery(50)).is_some());
        assert!(reporter.read(on_battery(50)).is_none());
        assert!(reporter.read(charging(50)).is_some());
        assert!(reporter.read(charging(51)).is_some());
        assert!(reporter.connected().is_some());
    }

    #[test]
    fn nonsense_is_dropped_both_ways() {
        let mut reporter = Reporter::default();
        assert!(reporter.read(on_battery(101)).is_none());
        let msg = v1::BatteryStatus {
            percent: 4000,
            charging: false,
        };
        assert_eq!(Battery::from_message(&msg), None);
    }

    #[test]
    fn low_alerts_once_until_it_recovers() {
        let mut alerts = Alerts::default();
        assert_eq!(alerts.update(on_battery(21)), None);
        assert_eq!(alerts.update(on_battery(20)), Some(Alert::Low));
        assert_eq!(alerts.update(on_battery(19)), None);
        // Hovering around the line stays quiet.
        assert_eq!(alerts.update(on_battery(22)), None);
        assert_eq!(alerts.update(on_battery(20)), None);
        // Charged a little and unplugged: it's news again.
        assert_eq!(alerts.update(charging(21)), None);
        assert_eq!(alerts.update(on_battery(20)), Some(Alert::Low));
    }

    #[test]
    fn low_stays_quiet_while_charging() {
        let mut alerts = Alerts::default();
        assert_eq!(alerts.update(charging(5)), None);
    }

    #[test]
    fn full_alerts_once_per_charge() {
        let mut alerts = Alerts::default();
        assert_eq!(alerts.update(charging(99)), None);
        assert_eq!(alerts.update(charging(100)), Some(Alert::Full));
        assert_eq!(alerts.update(charging(100)), None);
        assert_eq!(alerts.update(charging(98)), None);
        assert_eq!(alerts.update(charging(100)), None);
        assert_eq!(alerts.update(on_battery(100)), None);
        assert_eq!(alerts.update(charging(100)), Some(Alert::Full));
    }
}
