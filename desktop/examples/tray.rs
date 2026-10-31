//! Show the tray icon with made-up phones, without a running `tawamd`:
//! `cargo run -p tawam-desktop --example tray [seconds-per-state]`. It cycles
//! connected → away → waiting to be allowed → pairing, and prints menu picks.

#![cfg_attr(not(target_os = "linux"), allow(unused))]

#[cfg(target_os = "linux")]
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "linux")]
use ksni::TrayMethods;
use tawam_desktop::dbus::{Device, Pairing, State};
#[cfg(target_os = "linux")]
use tawam_desktop::tray::Tray;

// The Windows tray has no stand-alone demo.
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This example shows the Linux tray.");
}

fn phone(connected: bool, confirmed: bool, last_seen: u64) -> Device {
    Device {
        name: "Pixel 8".into(),
        short_id: "ABCD-EFGH-IJKL-MNOP".into(),
        platform: "android".into(),
        connected,
        confirmed,
        last_seen,
        ..Default::default()
    }
}

#[cfg(target_os = "linux")]
#[tokio::main]
async fn main() {
    let secs = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let states = [
        (
            "connected",
            vec![phone(true, true, now)],
            Pairing::default(),
        ),
        (
            "away",
            vec![phone(false, true, now - 420)],
            Pairing::default(),
        ),
        ("waiting", vec![phone(true, false, now)], Pairing::default()),
        (
            "pairing",
            vec![],
            Pairing {
                open: true,
                code: "482913".into(),
                ..Default::default()
            },
        ),
    ];
    let tray = Tray {
        state: State::default(),
        now,
        on_action: Arc::new(|action| println!("picked: {action:?}")),
    };
    let handle = match tray.spawn().await {
        Ok(h) => h,
        Err(e) => return eprintln!("no tray: {e}"),
    };
    for (name, devices, pairing) in states.into_iter().cycle() {
        println!("state: {name}");
        handle
            .update(move |t| {
                t.state = State {
                    devices,
                    pairing,
                    ..Default::default()
                }
            })
            .await;
        tokio::time::sleep(Duration::from_secs(secs)).await;
    }
}
