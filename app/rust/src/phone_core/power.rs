//! The desktop's power, the phone's side: asks it to lock or sleep, and wakes
//! it with a magic packet. `tawam_core::power` keeps the rules.

#![cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]

use std::net::{Ipv4Addr, UdpSocket};
use std::sync::atomic::Ordering;

use anyhow::{bail, Context};
use tawam_core::power;
use tawam_core::protocol::{v1, Body};

use super::{PhoneCore, STATE};

impl PhoneCore {
    /// What the desktop says about its power: whether it takes requests, and
    /// its network cards, kept for when it's asleep.
    pub(super) fn power_info_received(&self, msg: &v1::DesktopPowerInfo) {
        self.desktop_power.store(msg.allowed, Ordering::Relaxed);
        let macs = power::clean_macs(msg.macs.iter().map(String::as_str));
        if self.settings().wake_macs != macs {
            // Only the addresses: the rest is whatever the user has set now.
            if let Err(e) = self.update_settings(|s| s.wake_macs = macs) {
                self.log(format!("couldn't keep the desktop's addresses: {e}"));
            }
        }
        let can_wake = !self.settings().wake_macs.is_empty() && wake_broadcast_available();
        STATE.send_modify(|state| {
            state.desktop_power = msg.allowed;
            state.can_wake_desktop = can_wake;
        });
    }

    /// Asks the desktop to lock or sleep.
    pub fn desktop_power(&self, action: v1::DesktopPowerAction) -> anyhow::Result<()> {
        let link = self.lock_link();
        let Some(current) = link.as_ref().filter(|c| c.connected) else {
            bail!("the desktop isn't connected");
        };
        if current
            .link
            .refuses(tawam_core::capabilities::DESKTOP_POWER)
        {
            bail!("the desktop doesn't take power requests");
        }
        let mut msg = v1::DesktopPower::default();
        msg.set_action(action);
        current.link.send(Body::DesktopPower(msg));
        Ok(())
    }

    /// Sends a magic packet to each of the desktop's network cards, over the
    /// network this phone is on.
    pub fn wake_desktop(&self) -> anyhow::Result<()> {
        let macs = self.settings().wake_macs;
        if macs.is_empty() {
            bail!("the desktop hasn't said how to wake it yet");
        }
        match send_magic_packets(&macs) {
            Ok(()) => {
                self.log("sent a wake-up to the desktop");
                Ok(())
            }
            Err(e) => {
                #[cfg(target_os = "ios")]
                {
                    bail!(
                        "this iPhone can't send Wake-on-LAN yet: Apple's multicast entitlement isn't in this build ({e:#})"
                    );
                }
                #[cfg(not(target_os = "ios"))]
                {
                    Err(e)
                }
            }
        }
    }
}

/// Whether this phone can send a Wake-on-LAN broadcast. Android can. An
/// iPhone needs Apple's multicast entitlement, which this build does not
/// have: hide the button until it does.
fn wake_broadcast_available() -> bool {
    !cfg!(target_os = "ios")
}

fn send_magic_packets(macs: &[String]) -> anyhow::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).context("opening a socket")?;
    socket.set_broadcast(true).context("allowing broadcast")?;
    let mut sent = false;
    for mac in macs.iter().filter_map(|m| power::parse_mac(m)) {
        sent |= socket
            .send_to(
                &power::magic_packet(mac),
                (Ipv4Addr::BROADCAST, power::WAKE_PORT),
            )
            .is_ok();
    }
    if !sent {
        bail!("couldn't reach the network; is Wi-Fi on?");
    }
    Ok(())
}
