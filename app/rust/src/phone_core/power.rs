//! The desktop's power, the phone's side: asks it to lock or sleep, and wakes
//! it with a magic packet. `tawam_core::power` keeps the rules.

#![cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]

use std::net::{Ipv4Addr, UdpSocket};

use anyhow::{bail, Context};
use tawam_core::power;
use tawam_core::protocol::{v1, Body};

use super::{paired_with, CurrentLink, PhoneCore};

impl PhoneCore {
    /// What a desktop says about its power: whether it takes requests, and
    /// its network cards, kept for when it's asleep.
    pub(super) fn power_info_received(
        &self,
        current: &mut CurrentLink,
        msg: &v1::DesktopPowerInfo,
    ) {
        current.state.power = current.connected && msg.allowed;
        let macs = power::clean_macs(msg.macs.iter().map(String::as_str));
        if current.settings.wake_macs != macs {
            if let Err(e) = current.change_settings(|s| s.wake_macs = macs) {
                self.log(format!("couldn't keep the desktop's addresses: {e}"));
            }
        }
    }

    /// Asks the desktop `desktop_id` to lock or sleep.
    pub fn desktop_power(
        &self,
        desktop_id: &str,
        action: v1::DesktopPowerAction,
    ) -> anyhow::Result<()> {
        let links = self.lock_links();
        let current = paired_with(&links, desktop_id)?;
        if !current.connected {
            bail!("the desktop isn't connected");
        }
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

    /// Sends a magic packet to each network card of the desktop `desktop_id`,
    /// over the network this phone is on.
    pub fn wake_desktop(&self, desktop_id: &str) -> anyhow::Result<()> {
        let macs = self.desktop_settings(desktop_id)?.wake_macs;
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
pub(super) fn wake_broadcast_available() -> bool {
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
