//! Ask a running `tawamd` for `GetState` over its IPC, for a manual check:
//! `cargo run -p tawam-desktop --example get_state -- --state DIR [pair | confirm | pick | stop]`
//!
//! `pair` opens a pairing window and prints its code; `confirm` allows every
//! phone waiting for it; `pick` opens the file chooser for the first phone;
//! `stop` ends the screen mirroring. They stand in for clicks in the window.

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("This example talks to tawamd over Windows or macOS IPC.");
}

#[cfg(any(windows, target_os = "macos"))]
#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let mut state = None;
    let mut action = None;
    while let Some(arg) = args.next() {
        if arg == "--state" {
            state = args.next().map(std::path::PathBuf::from);
        } else {
            action = Some(arg);
        }
    }
    let state = state
        .or_else(tawam_desktop::default_state_dir)
        .expect("pass --state DIR");
    let bus = tawam_desktop::ipc::connect(&state)
        .await
        .unwrap_or_else(|e| panic!("connect: {e}"));
    let tawam = tawam_desktop::dbus::TawamProxy::new(&bus)
        .await
        .expect("proxy");
    match action.as_deref() {
        Some("pair") => {
            let pairing = tawam.start_pairing().await.expect("StartPairing");
            println!("code={}", pairing.code);
        }
        Some("confirm") => {
            for device in tawam.get_state().await.expect("GetState").devices {
                if !device.confirmed {
                    tawam.confirm(&device.id).await.expect("Confirm");
                    println!("confirmed {}", device.id);
                }
            }
        }
        Some("pick") => {
            let devices = tawam.get_state().await.expect("GetState").devices;
            let id = &devices.first().expect("a paired phone").id;
            tawam.pick_and_send(id).await.expect("PickAndSend");
        }
        Some("stop") => tawam.stop_mirror().await.expect("StopMirror"),
        _ => {}
    }
    let got = tawam.get_state().await.expect("GetState");
    for device in &got.devices {
        println!(
            "device {} confirmed={} connected={}",
            device.id, device.confirmed, device.connected
        );
    }
    println!(
        "id={} name={} port={} devices={}",
        got.short_id,
        got.name,
        got.port,
        got.devices.len()
    );
}
