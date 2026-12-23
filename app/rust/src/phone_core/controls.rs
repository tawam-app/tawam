//! The phone's controls, the phone's side: tells the desktop what they are
//! now, and hands what the desktop asks to the platform (`PhoneControls.kt`,
//! `PhoneControls.swift`). `tawam_core::phone_controls` keeps the rules.

#![cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]

use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};

use tawam_core::phone_controls::{self, Command};
use tawam_core::protocol::v1;
use tokio::sync::watch;

use super::mirror::wake;
use super::{CurrentLink, PhoneCore, MAX_COMMANDS};

static CONTROL_COMMANDS: Mutex<VecDeque<Command>> = Mutex::new(VecDeque::new());
/// Bumped when there are [`take_control_commands`] to run.
static CONTROL_WAKE: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);

pub fn take_control_commands() -> Vec<Command> {
    CONTROL_COMMANDS.lock().expect("lock").drain(..).collect()
}

/// Bumped whenever there are [`take_control_commands`].
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub fn subscribe_control_commands() -> watch::Receiver<u64> {
    CONTROL_WAKE.subscribe()
}

fn queue(command: Command) {
    let mut queue = CONTROL_COMMANDS.lock().expect("lock");
    if queue.len() >= MAX_COMMANDS {
        queue.pop_front();
    }
    queue.push_back(command);
    drop(queue);
    CONTROL_WAKE.send_modify(|n| *n += 1);
    wake();
}

impl PhoneCore {
    /// The phone's controls as read now: tell the desktop if they changed.
    pub fn phone_controls_changed(&self, read: v1::PhoneControls) {
        let link = self.lock_link();
        let mut controls = self.controls.lock().expect("lock");
        if controls.as_ref() == Some(&read) {
            return;
        }
        *controls = Some(read);
        if let Some(current) = link.as_ref().filter(|c| c.connected) {
            self.send_controls(current, controls.as_ref());
        }
    }

    pub(super) fn controls_connected(&self, current: &CurrentLink) {
        self.send_controls(current, self.controls.lock().expect("lock").as_ref());
    }

    /// The switch may have changed: tell the desktop, and stop any ringing it
    /// started if it's now off.
    pub(super) fn controls_settings_changed(&self) {
        let link = self.lock_link();
        if let Some(current) = link.as_ref().filter(|c| c.connected) {
            self.send_controls(current, self.controls.lock().expect("lock").as_ref());
        }
        if !self.settings().phone_controls {
            queue(Command::Ring(false));
        }
    }

    fn send_controls(&self, current: &CurrentLink, read: Option<&v1::PhoneControls>) {
        if let Some(body) = phone_controls::to_send(read, self.settings().phone_controls) {
            current.link.send(body);
        }
    }

    pub(super) fn control_received(&self, msg: &v1::SetPhoneControl) {
        if !self.settings().phone_controls {
            return;
        }
        if let Some(command) = Command::from_message(msg) {
            queue(command);
        }
    }
}
