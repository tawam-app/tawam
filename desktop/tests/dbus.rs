//! `tawamd`'s D-Bus interface end to end, on a private bus: a client pairs a
//! real phone through it, confirms it, sees it connected, and unpairs it.
//! Linux only: these run a private dbus-daemon.
#![cfg(target_os = "linux")]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use tawam_core::Platform;
use tawam_core::identity::DeviceIdentity;
use tawam_core::link::LinkConfig;
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::outbox::Outbox;
use tawam_core::pairing::code::PairingCode;
use tawam_core::protocol::LocalInfo;
use tawam_core::settings::SettingsFile;
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::phone::Phone;
use tawam_core::trust::TrustStore;
use tawam_desktop::daemon::Daemon;
use tawam_desktop::dbus::{self, BUS_NAME, State, TawamProxy};
use tempfile::TempDir;

mod common;
use common::PrivateBus;

fn store(dir: &TempDir) -> TrustStore {
    TrustStore::open(dir.path().join("peers.json")).unwrap()
}

async fn wait_for_state(client: &TawamProxy<'_>, what: impl Fn(&State) -> bool) -> State {
    for _ in 0..200 {
        let state = client.get_state().await.unwrap();
        if what(&state) {
            return state;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "state never matched: {:?}",
        client.get_state().await.unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_confirm_and_unpair_over_dbus() {
    let bus = PrivateBus::start();

    // The daemon side, as tawamd sets it up.
    let desktop_dir = tempfile::tempdir().unwrap();
    let desktop = Desktop::bind(
        DeviceIdentity::generate().unwrap(),
        store(&desktop_dir),
        LocalInfo::new("Test desktop", Platform::Linux),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .unwrap();
    let port = desktop.local_addr().unwrap().port();
    let daemon = Daemon::start(
        Arc::new(desktop),
        "Test desktop".into(),
        LinkConfig::default(),
        Outbox::in_memory(),
    );
    let settings_path = desktop_dir.path().join("settings.json");
    daemon.load_settings(SettingsFile::new(&settings_path));
    let server = bus.connect().await;
    dbus::serve(daemon.clone(), &server).await.unwrap();
    server.request_name(BUS_NAME).await.unwrap();

    // A client, as the Flutter window would be.
    let client_conn = bus.connect().await;
    let client = TawamProxy::new(&client_conn).await.unwrap();
    let mut changed = client.receive_changed().await.unwrap();
    let mut paired = client.receive_device_paired().await.unwrap();

    let state = client.get_state().await.unwrap();
    assert_eq!(state.name, "Test desktop");
    assert_eq!(state.port, port);
    assert!(state.devices.is_empty());
    assert!(!state.pairing.open);

    // Settings: on by default; the clipboard isn't watched in tests.
    let settings = client.get_settings().await.unwrap();
    assert!(settings.clipboard_send && settings.clipboard_receive);
    assert!(!settings.clipboard_available);
    assert!(settings.notifications && !settings.notifications_available);
    assert!(settings.file_menus);
    let off = dbus::Settings {
        clipboard_send: false,
        file_menus: false,
        ..settings
    };
    client.set_settings(&off).await.unwrap();
    assert_eq!(client.get_settings().await.unwrap(), off);
    let saved = SettingsFile::new(&settings_path).load();
    assert!(!saved.clipboard_send && !saved.file_menus, "saved");
    tokio::time::timeout(Duration::from_secs(5), changed.next())
        .await
        .expect("Changed after SetSettings");

    let pairing = client.start_pairing().await.unwrap();
    assert!(pairing.open);
    assert_eq!(pairing.code.len(), 6);
    assert!(pairing.link.starts_with("tawam://pair?"));
    tokio::time::timeout(Duration::from_secs(5), changed.next())
        .await
        .expect("Changed after StartPairing");
    assert_eq!(client.get_state().await.unwrap().pairing, pairing);

    // A phone pairs with the code.
    let phone_dir = tempfile::tempdir().unwrap();
    let phone = Arc::new(
        Phone::new(
            DeviceIdentity::generate().unwrap(),
            store(&phone_dir),
            LocalInfo::new("Test phone", Platform::Android),
        )
        .unwrap(),
    );
    let code = PairingCode::parse(&pairing.code).unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let (peer, session) = phone.pair_with_code(addr, &code).await.unwrap();
    session.close().await;

    let signal = tokio::time::timeout(Duration::from_secs(5), paired.next())
        .await
        .expect("DevicePaired")
        .unwrap();
    let device = signal.args().unwrap().device;
    assert_eq!(device.name, "Test phone");
    assert_eq!(device.platform, "android");
    assert!(!device.confirmed);

    let state = client.get_state().await.unwrap();
    assert!(!state.pairing.open, "pairing consumed the window");
    assert_eq!(state.devices.len(), 1);

    assert!(client.confirm("not hex").await.is_err());
    client.confirm(&device.id).await.unwrap();

    // The phone's supervised link connects; the daemon reports it.
    let link = PhoneLink::spawn(
        phone.clone(),
        peer.id,
        LinkConfig::default(),
        false,
        Outbox::in_memory(),
    );
    link.set_manual_addresses(vec![addr]);
    let mut status = link.watch_status();
    tokio::time::timeout(
        Duration::from_secs(5),
        status.wait_for(|s| matches!(s, LinkStatus::Connected { .. })),
    )
    .await
    .unwrap()
    .unwrap();
    let state = wait_for_state(&client, |s| s.devices.first().is_some_and(|d| d.connected)).await;
    assert!(state.devices[0].confirmed);
    assert!(state.devices[0].last_seen > 0, "connected means seen now");
    let log = client.get_log().await.unwrap();
    assert!(
        log.contains(&format!("{} paired: Test phone", device.short_id)),
        "{log}"
    );
    assert!(
        !log.contains(&pairing.code),
        "the log never holds the pairing code"
    );

    // Unpairing from the desktop reaches the phone, and both forget.
    client.unpair(&device.id).await.unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        status.wait_for(|s| *s == LinkStatus::Unpaired),
    )
    .await
    .unwrap()
    .unwrap();
    wait_for_state(&client, |s| s.devices.is_empty()).await;
    assert!(phone.trusted_peers().is_empty());

    client.cancel_pairing().await.unwrap();
    daemon.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_closes_the_window() {
    let bus = PrivateBus::start();
    let dir = tempfile::tempdir().unwrap();
    let desktop = Desktop::bind(
        DeviceIdentity::generate().unwrap(),
        store(&dir),
        LocalInfo::new("Desk", Platform::Linux),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .unwrap();
    let port = desktop.local_addr().unwrap().port();
    let daemon = Daemon::start(
        Arc::new(desktop),
        "Desk".into(),
        LinkConfig::default(),
        Outbox::in_memory(),
    );
    let server = bus.connect().await;
    dbus::serve(daemon.clone(), &server).await.unwrap();
    server.request_name(BUS_NAME).await.unwrap();
    let client_conn = bus.connect().await;
    let client = TawamProxy::new(&client_conn).await.unwrap();

    let pairing = client.start_pairing().await.unwrap();
    assert!(client.get_state().await.unwrap().pairing.open);
    client.cancel_pairing().await.unwrap();
    assert!(!client.get_state().await.unwrap().pairing.open);

    // The cancelled code no longer pairs a phone.
    let phone_dir = tempfile::tempdir().unwrap();
    let phone = Phone::new(
        DeviceIdentity::generate().unwrap(),
        store(&phone_dir),
        LocalInfo::new("Thief", Platform::Android),
    )
    .unwrap();
    let code = PairingCode::parse(&pairing.code).unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    assert!(phone.pair_with_code(addr, &code).await.is_err());
    assert!(client.get_state().await.unwrap().devices.is_empty());
    daemon.shutdown();
}
