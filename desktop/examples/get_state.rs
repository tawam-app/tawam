//! Ask a running `tawamd` for `GetState` over its IPC, for a manual check:
//! `cargo run -p tawam-desktop --example get_state -- --state DIR`

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("This example talks to tawamd over Windows or macOS IPC.");
}

#[cfg(any(windows, target_os = "macos"))]
#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let mut state = None;
    while let Some(arg) = args.next() {
        if arg == "--state" {
            state = args.next().map(std::path::PathBuf::from);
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
    let got = tawam.get_state().await.expect("GetState");
    println!(
        "id={} name={} port={} devices={}",
        got.short_id,
        got.name,
        got.port,
        got.devices.len()
    );
}
