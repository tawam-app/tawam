//! Turning the desktop's media down for a phone's call, against this
//! session's real sound server: a `tawamd` daemon, an in-process phone that
//! says it's ringing and then that the call is over, and two silent streams
//! of the test's own. Every stream playing is turned down for a few seconds
//! (and back up), so it's opt-in:
//!
//! ```sh
//! cargo test -p tawam-desktop --test call_volume_live -- --ignored
//! ```
//!
//! Linux needs PipeWire or PulseAudio, `pactl` 16 or later and `paplay`;
//! Windows plays its silence with PowerShell, and must run in the user's
//! desktop session (not an SSH one), where the audio sessions are.

use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use tawam_core::Platform;
use tawam_core::identity::DeviceIdentity;
use tawam_core::link::LinkConfig;
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::{Body, LocalInfo, v1};
use tawam_core::settings::{Settings, SettingsFile};
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::phone::Phone;
use tawam_core::trust::TrustStore;
use tawam_desktop::daemon::Daemon;
use tawam_desktop::volume;

const FULL: u32 = 65536;

/// A silent stereo stream, killed when dropped.
struct Silence(Child);

impl Silence {
    /// Plays silence; returns it and the sound server's name for its stream.
    fn play(dir: &Path) -> (Self, String) {
        let wav = dir.join("silence.wav");
        if !wav.exists() {
            // 60 s of 16-bit stereo silence at 44.1 kHz.
            let data = 44_100 * 4 * 60u32;
            let mut bytes = Vec::new();
            bytes.extend_from_slice(b"RIFF");
            bytes.extend_from_slice(&(36 + data).to_le_bytes());
            bytes.extend_from_slice(b"WAVEfmt ");
            bytes.extend_from_slice(&16u32.to_le_bytes());
            bytes.extend_from_slice(&1u16.to_le_bytes());
            bytes.extend_from_slice(&2u16.to_le_bytes());
            bytes.extend_from_slice(&44_100u32.to_le_bytes());
            bytes.extend_from_slice(&(44_100 * 4u32).to_le_bytes());
            bytes.extend_from_slice(&4u16.to_le_bytes());
            bytes.extend_from_slice(&16u16.to_le_bytes());
            bytes.extend_from_slice(b"data");
            bytes.extend_from_slice(&data.to_le_bytes());
            bytes.resize(bytes.len() + data as usize, 0);
            std::fs::write(&wav, bytes).unwrap();
        }
        let before: Vec<String> = playing_ids();
        #[cfg(target_os = "linux")]
        let child = Command::new("paplay")
            .arg("--client-name=tawam-call-test")
            .arg(&wav)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("paplay is needed");
        #[cfg(target_os = "macos")]
        let child = Command::new("false")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("this live test isn't for macOS");
        #[cfg(windows)]
        let child = Command::new("powershell")
            .args(["-NoProfile", "-Command"])
            .arg(format!(
                "(New-Object Media.SoundPlayer '{}').PlayLooping(); Start-Sleep 120",
                wav.display()
            ))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("powershell");
        let silence = Self(child);
        for _ in 0..100 {
            if let Some(id) = playing_ids().into_iter().find(|id| !before.contains(id)) {
                return (silence, id);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the silence never played");
    }
}

impl Drop for Silence {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn playing_ids() -> Vec<String> {
    volume::playing()
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect()
}

/// Whether `id` is at `want` on every channel, give or take 1 % (Windows
/// keeps volumes as floats).
fn at(id: &str, want: u32) -> bool {
    volume::volume(id)
        .is_some_and(|v| !v.is_empty() && v.iter().all(|&c| c.abs_diff(want) <= FULL / 100))
}

/// Waits until `id`'s volume is `want` on every channel.
async fn volume_becomes(id: &str, want: u32) {
    for _ in 0..60 {
        if at(id, want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("stream {id} at {:?}, not {want}", volume::volume(id));
}

/// A daemon that turns streams down to 20 % for calls, with its state in
/// `state`, and a phone connected to it.
async fn daemon_and_phone(state: &Path) -> (Arc<Daemon>, PhoneLink) {
    let settings = SettingsFile::new(state.join("settings.json"));
    settings
        .save(&Settings {
            media_call_lower: true,
            media_call_volume: 20,
            ..Settings::default()
        })
        .unwrap();
    let desktop = Desktop::bind(
        DeviceIdentity::generate().unwrap(),
        TrustStore::open(state.join("peers.json")).unwrap(),
        LocalInfo::new("Test desktop", Platform::Linux),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .unwrap();
    let addr = desktop.local_addr().unwrap();
    let code = desktop.open_code_pairing();
    let daemon = Daemon::start(
        Arc::new(desktop),
        "Test desktop".into(),
        LinkConfig::default(),
        Outbox::in_memory(),
    );
    daemon.load_settings(settings);
    #[cfg(target_os = "linux")]
    let players = zbus::Connection::session().await.unwrap();
    #[cfg(any(windows, target_os = "macos"))]
    let players = tawam_desktop::mpris::Players::open().await.unwrap();
    daemon.serve_media(&players, state);

    let phone_dir = tempfile::tempdir().unwrap();
    let phone = Arc::new(
        Phone::new(
            DeviceIdentity::generate().unwrap(),
            TrustStore::open(phone_dir.path().join("peers.json")).unwrap(),
            LocalInfo::new("Test phone", Platform::Android),
        )
        .unwrap(),
    );
    let (peer, session) = phone.pair_with_code(addr, &code).await.unwrap();
    session.close().await;
    daemon.confirm(&phone.id().to_hex()).unwrap();
    let link = PhoneLink::spawn(
        phone.clone(),
        peer.id,
        LinkConfig::default(),
        false,
        Outbox::in_memory(),
    );
    link.set_manual_addresses(vec![addr]);
    tokio::time::timeout(
        Duration::from_secs(5),
        link.watch_status()
            .wait_for(|s| matches!(s, LinkStatus::Connected { .. })),
    )
    .await
    .unwrap()
    .unwrap();
    // Let the daemon see the connection.
    tokio::time::sleep(Duration::from_millis(300)).await;
    (daemon, link)
}

fn call(link: &PhoneLink, phase: v1::CallPhase) {
    let mut state = v1::CallState::default();
    state.set_phase(phase);
    link.send(Body::CallState(state));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "turns every playing stream down for a few seconds"]
async fn a_call_turns_streams_down_and_back_up() {
    assert!(volume::available(), "the sound server answers");
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let (_a, a) = Silence::play(dir.path());
    let (_b, b) = Silence::play(dir.path());
    volume::set(&a, &[FULL, FULL]);
    volume::set(&b, &[FULL, FULL]);
    let (daemon, link) = daemon_and_phone(&state).await;

    // Ringing: both go down to 20 %, and the crash file says so.
    call(&link, v1::CallPhase::Ringing);
    volume_becomes(&a, FULL / 5).await;
    volume_becomes(&b, FULL / 5).await;
    let file = state.join("call-volume.json");
    assert!(file.exists(), "kept for a crash");
    // Answering is the same call: nothing more happens.
    call(&link, v1::CallPhase::InCall);
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(at(&a, FULL / 5));

    // The user moves b during the call: it stays where they put it.
    volume::set(&b, &[FULL / 2, FULL / 2]);
    call(&link, v1::CallPhase::Idle);
    volume_becomes(&a, FULL).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(at(&b, FULL / 2), "b stays where the user put it");
    assert!(!file.exists(), "nothing left turned down");

    // Stopping during a call turns them straight back up.
    volume::set(&b, &[FULL, FULL]);
    call(&link, v1::CallPhase::Ringing);
    volume_becomes(&a, FULL / 5).await;
    volume_becomes(&b, FULL / 5).await;
    let crashed = std::fs::read(&file).unwrap();
    daemon.shutdown();
    assert!(at(&a, FULL) && at(&b, FULL), "back up on stopping");
    assert!(!file.exists());

    // A crash during a call: the next start puts it right.
    let after = dir.path().join("after-crash");
    std::fs::create_dir_all(&after).unwrap();
    std::fs::write(after.join("call-volume.json"), crashed).unwrap();
    volume::set(&a, &[FULL / 5, FULL / 5]);
    volume::set(&b, &[FULL / 5, FULL / 5]);
    let (daemon, _link) = daemon_and_phone(&after).await;
    volume_becomes(&a, FULL).await;
    volume_becomes(&b, FULL).await;
    assert!(!after.join("call-volume.json").exists());
    daemon.shutdown();
}
