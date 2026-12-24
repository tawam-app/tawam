//! `tawamd`: the Tawam desktop daemon. Runs for the whole login session, keeps
//! phones connected, and serves `app.tawam.Desktop.Daemon` on the session bus
//! (on Windows, to each client over loopback; on macOS, on a private Unix
//! socket: `tawam_desktop::ipc`).
//!
//! ```text
//! tawamd [--state DIR] [--port N] [--name NAME] [--app COMMAND] [--no-tray]
//! tawamd send [--to ID] FILE...
//! ```
//!
//! `--app` is the command the tray's "Open Tawam" runs (default `tawam`; on
//! Windows, the `tawam.exe` next to `tawamd.exe`).
//! `send` asks the running `tawamd` to send files and folders to a phone (the
//! only one paired, without `--to`); file managers' "Send to" entries run it.

// No console window on Windows: tawamd runs in the background, and Explorer's
// Send to runs `tawamd send`.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tawam_core::Platform;
use tawam_core::discovery::{Advertisement, Advertiser};
use tawam_core::eventlog::EventLog;
use tawam_core::identity::DeviceIdentity;
use tawam_core::link::LinkConfig;
use tawam_core::outbox::Outbox;
use tawam_core::protocol::LocalInfo;
use tawam_core::settings::SettingsFile;
use tawam_core::transport::DEFAULT_PORT;
use tawam_core::transport::desktop::Desktop;
use tawam_core::trust::TrustStore;
use tawam_desktop::daemon::Daemon;
use tawam_desktop::dbus::TawamProxy;
use tawam_desktop::filemenu::FileMenus;
use tawam_desktop::tray;
use tokio::sync::Notify;
use zbus::Connection;

/// What phones see this desktop as.
const PLATFORM: Platform = if cfg!(windows) {
    Platform::Windows
} else if cfg!(target_os = "macos") {
    Platform::Macos
} else {
    Platform::Linux
};

/// How long phones get to read our goodbye before we exit.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(600);

/// Exit status when the device key is in the Secret Service and the user
/// didn't unlock it: tawamd.service doesn't restart on it
/// (`RestartPreventExitStatus`), which would only show the dialog again.
#[cfg(target_os = "linux")]
const EXIT_KEYRING_LOCKED: u8 = 4;

/// Why `tawamd` stopped, and the exit status that says so.
struct Exit {
    message: String,
    status: u8,
}

impl From<String> for Exit {
    fn from(message: String) -> Self {
        Self { message, status: 1 }
    }
}

impl From<&str> for Exit {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

struct Args {
    state: Option<PathBuf>,
    port: u16,
    name: Option<String>,
    app: Vec<String>,
    tray: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        state: None,
        port: DEFAULT_PORT,
        name: None,
        app: default_app(),
        tray: true,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--state" => args.state = Some(value()?.into()),
            "--port" => args.port = value()?.parse().map_err(|_| "--port: not a port")?,
            "--name" => args.name = Some(value()?),
            "--app" => args.app = value()?.split_whitespace().map(String::from).collect(),
            "--no-tray" => args.tray = false,
            "--help" | "-h" => {
                return Err("usage: tawamd [--state DIR] [--port N] [--name NAME] [--app COMMAND] [--no-tray]".into());
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(args)
}

fn main() -> ExitCode {
    #[cfg(target_os = "macos")]
    {
        macos_main()
    }
    #[cfg(not(target_os = "macos"))]
    {
        tokio_main()
    }
}

#[cfg(not(target_os = "macos"))]
fn tokio_main() -> ExitCode {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio");
    finish(runtime.block_on(async_main()))
}

/// AppKit owns the main thread when this process is the embedded agent.
/// A plain `cargo run` has no bundle, so it stays a normal tokio process.
#[cfg(target_os = "macos")]
fn macos_main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("send") || !tawam_desktop::macos_gui::has_bundle()
    {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio");
        return finish(runtime.block_on(async_main()));
    }
    tawam_desktop::macos_gui::mark_running();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("tawamd".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio");
            let result = runtime.block_on(async_main());
            tawam_desktop::macos_gui::stop();
            let _ = tx.send(result);
        })
        .expect("tawamd thread");
    tawam_desktop::macos_gui::run();
    finish(
        rx.recv()
            .unwrap_or_else(|_| Err(Exit::from("the run loop ended"))),
    )
}

async fn async_main() -> Result<(), Exit> {
    #[cfg(target_os = "macos")]
    tawam_desktop::macos_gui::use_runtime();
    if std::env::args().nth(1).as_deref() == Some("send") {
        send(std::env::args().skip(2).collect())
            .await
            .map_err(Exit::from)
    } else {
        run().await
    }
}

fn finish(result: Result<(), Exit>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tawamd: {}", e.message);
            ExitCode::from(e.status)
        }
    }
}

/// `tawamd send [--to ID] FILE...`: hands the files to the running daemon
/// (D-Bus starts it if needed) and returns; they go when the phone is there.
async fn send(args: Vec<String>) -> Result<(), String> {
    let mut to = None;
    let mut paths = Vec::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--to" => to = Some(it.next().ok_or("--to needs a device ID")?),
            "--help" | "-h" => return Err("usage: tawamd send [--to ID] FILE...".into()),
            _ => paths.push(
                std::path::absolute(&arg)
                    .map_err(|e| format!("{arg}: {e}"))?
                    .to_string_lossy()
                    .into_owned(),
            ),
        }
    }
    if paths.is_empty() {
        return Err("nothing to send".into());
    }
    let bus = daemon_connection().await?;
    let tawam = TawamProxy::new(&bus)
        .await
        .map_err(|e| format!("D-Bus: {e}"))?;
    let id = match to {
        Some(id) => id,
        None => {
            let state = tawam.get_state().await.map_err(|e| e.to_string())?;
            let mut phones = state.devices.into_iter().filter(|d| d.confirmed);
            match (phones.next(), phones.next()) {
                (Some(phone), None) => phone.id,
                (None, _) => return Err("no phone is paired".into()),
                (Some(_), Some(_)) => return Err("several phones are paired: pass --to ID".into()),
            }
        }
    };
    tawam
        .send_files_with_notice(&id, &paths)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

async fn run() -> Result<(), Exit> {
    let args = parse_args()?;
    let state = args
        .state
        .or_else(tawam_desktop::default_state_dir)
        .ok_or("no state directory: pass --state")?;
    // Paths under it reach other programs (app icons for the notification
    // server), which don't share our working directory.
    let state = std::path::absolute(&state).map_err(|e| format!("state directory: {e}"))?;
    create_private_dir(&state)?;
    let name = args.name.unwrap_or_else(tawam_desktop::device_name);

    let instance = claim_instance(&state).await?;
    let (identity, key_note) = instance.identity(&state).await?;
    let trust =
        TrustStore::open(state.join("peers.json")).map_err(|e| format!("paired devices: {e}"))?;
    let id = identity.id();
    // [::] takes IPv4 too (dual-stack); fall back to IPv4 only.
    let local = LocalInfo::new(name.clone(), PLATFORM);
    let desktop = Desktop::bind(
        identity,
        trust,
        local,
        SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), args.port),
    )
    .map_err(|e| format!("can't listen on UDP {}: {e}", args.port))?;
    let desktop = Arc::new(desktop);
    let port = desktop.local_addr().map_err(|e| e.to_string())?.port();

    let daemon = Daemon::start_with_log(
        desktop,
        name.clone(),
        LinkConfig::default(),
        Outbox::open(state.join("outbox")),
        event_log(&state),
    );
    if let Some(note) = key_note {
        daemon.log(note);
    }
    daemon.load_settings(SettingsFile::new(state.join("settings.json")));
    if let Err(e) = daemon.watch_clipboard() {
        daemon.log(format!("clipboard sync unavailable: {e}"));
    }
    #[cfg(target_os = "macos")]
    let app = mac_app_command(args.app.clone(), &state, args.port);
    #[cfg(not(target_os = "macos"))]
    let app = args.app.clone();
    daemon.set_app_command(app);
    if let Some(menus) = FileMenus::detect() {
        daemon.sync_file_menus(menus);
    }
    instance.serve(&daemon, &state).await?;

    let _advertiser = Advertiser::start(&Advertisement {
        id,
        name: name.clone(),
        platform: PLATFORM,
        port,
    })
    .map_err(|e| daemon.log(format!("mDNS unavailable, phones need the address: {e}")))
    .ok();
    daemon.log(format!("tawamd: {name} ({}) on UDP {port}", id.short()));

    let quit = Arc::new(Notify::new());
    let _tray = if args.tray {
        tray::show(daemon.clone(), quit.clone()).await
    } else {
        None
    };

    tokio::select! {
        _ = wait_for_exit_signal() => {}
        _ = quit.notified() => {}
    }
    daemon.log("tawamd: shutting down");
    daemon.shutdown();
    tokio::time::sleep(SHUTDOWN_GRACE).await;
    Ok(())
}

/// This desktop's own services, and the name clients reach it by: the
/// session bus on Linux.
#[cfg(target_os = "linux")]
struct Instance {
    bus: Connection,
}

/// Connects to the session bus; fails if `tawamd` already runs there.
#[cfg(target_os = "linux")]
async fn claim_instance(_state: &std::path::Path) -> Result<Instance, String> {
    use tawam_desktop::dbus::BUS_NAME;
    let bus = Connection::session()
        .await
        .map_err(|e| format!("no session bus: {e}"))?;
    // Checked again when claiming the name in `serve`; this just gives a
    // clear message before the port clash would.
    if let Ok(dbus) = zbus::fdo::DBusProxy::new(&bus).await
        && dbus
            .name_has_owner(BUS_NAME.try_into().expect("valid bus name"))
            .await
            .unwrap_or(false)
    {
        return Err("already running".into());
    }
    Ok(Instance { bus })
}

#[cfg(target_os = "linux")]
impl Instance {
    /// This desktop's identity, its key in the Secret Service
    /// (`tawam_desktop::keyring`), and what to log about where the key is.
    async fn identity(
        &self,
        state: &std::path::Path,
    ) -> Result<(DeviceIdentity, Option<String>), Exit> {
        match tawam_desktop::keyring::load_or_create(&self.bus, state).await {
            Ok(loaded) => Ok((loaded.identity, loaded.note)),
            Err(failed) => Err(Exit {
                message: format!("device identity: {failed}"),
                status: if failed.stayed_locked {
                    EXIT_KEYRING_LOCKED
                } else {
                    1
                },
            }),
        }
    }

    /// Notifications, Do Not Disturb, media and files through the desktop's
    /// D-Bus services, then `app.tawam.Desktop.Daemon` on the bus.
    async fn serve(&self, daemon: &Arc<Daemon>, state: &std::path::Path) -> Result<(), String> {
        use tawam_desktop::dbus::{self, BUS_NAME};
        use zbus::fdo::{RequestNameFlags, RequestNameReply};
        let bus = &self.bus;
        if let Err(e) = daemon.show_notifications(bus, state.join("icons")).await {
            daemon.log(format!(
                "no notification server, phones' notifications won't show: {e}"
            ));
        }
        if let Err(e) = daemon.mirror_dnd(Some(bus)).await {
            daemon.log(format!("Do Not Disturb won't be mirrored: {e}"));
        }
        daemon.serve_media(bus, state);
        daemon.serve_files(
            state.join("transfers"),
            tawam_desktop::files::receive_dir(),
            Some(bus.clone()),
        );
        // Export before claiming the name: a client started by D-Bus activation
        // calls as soon as the name appears.
        dbus::serve(daemon.clone(), bus)
            .await
            .map_err(|e| format!("D-Bus: {e}"))?;
        match bus
            .request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into())
            .await
        {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => Ok(()),
            Ok(_) | Err(zbus::Error::NameTaken) => {
                daemon.shutdown();
                Err("already running".into())
            }
            Err(e) => Err(format!("D-Bus name: {e}")),
        }
    }
}

/// On Windows: the named mutex that keeps `tawamd` to one per user.
#[cfg(windows)]
struct Instance {
    _claim: tawam_desktop::ipc::Instance,
}

#[cfg(windows)]
async fn claim_instance(_state: &std::path::Path) -> Result<Instance, String> {
    let claim = tawam_desktop::ipc::claim_instance().ok_or("already running")?;
    Ok(Instance { _claim: claim })
}

#[cfg(windows)]
impl Instance {
    /// This desktop's identity, its key sealed with DPAPI
    /// (`tawam_desktop::keyring`).
    async fn identity(
        &self,
        state: &std::path::Path,
    ) -> Result<(DeviceIdentity, Option<String>), Exit> {
        use tawam_core::identity::{SealedKeyStore, load_or_create};
        let store = SealedKeyStore::new(state.join("identity.json"), tawam_desktop::keyring::Dpapi);
        let identity = load_or_create(&store).map_err(|e| format!("device identity: {e}"))?;
        Ok((identity, None))
    }

    /// Toasts, Do Not Disturb, media and files, then the interface for
    /// clients over loopback.
    async fn serve(&self, daemon: &Arc<Daemon>, state: &std::path::Path) -> Result<(), String> {
        if let Err(e) = daemon.show_toasts(state.join("icons")) {
            daemon.log(format!("phones' notifications won't show: {e}"));
        }
        match tawam_desktop::mpris::Players::open().await {
            Ok(players) => daemon.serve_media(&players, state),
            Err(e) => daemon.log(format!("no media control: {e}")),
        }
        if let Err(e) = daemon.mirror_dnd(None).await {
            daemon.log(format!("Do Not Disturb won't be mirrored: {e}"));
        }
        daemon.serve_files(
            state.join("transfers"),
            tawam_desktop::files::receive_dir(),
            None,
        );
        tawam_desktop::ipc::serve(daemon.clone(), state)
            .await
            .map_err(|e| format!("can't serve clients: {e}"))
    }
}

/// On macOS: the lock that keeps `tawamd` to one per user, and the state
/// folder clients find the socket from.
#[cfg(target_os = "macos")]
struct Instance {
    _claim: tawam_desktop::ipc::Instance,
    state: PathBuf,
}

#[cfg(target_os = "macos")]
async fn claim_instance(state: &std::path::Path) -> Result<Instance, String> {
    let claim = tawam_desktop::ipc::claim_instance(state)
        .map_err(|e| format!("can't lock {}: {e}", state.display()))?
        .ok_or("already running")?;
    Ok(Instance {
        _claim: claim,
        state: state.to_path_buf(),
    })
}

#[cfg(target_os = "macos")]
impl Instance {
    /// This desktop's identity, its key in the login Keychain
    /// (`tawam_desktop::keyring`).
    async fn identity(
        &self,
        state: &std::path::Path,
    ) -> Result<(DeviceIdentity, Option<String>), Exit> {
        match tawam_desktop::keyring::load_or_create(state) {
            Ok(loaded) => Ok((loaded.identity, loaded.note)),
            Err(failed) => Err(format!("device identity: {failed}").into()),
        }
    }

    /// Notifications, media, files, honest logs for what this slice can't
    /// do, then the interface on the private Unix socket.
    async fn serve(&self, daemon: &Arc<Daemon>, state: &std::path::Path) -> Result<(), String> {
        if let Err(e) = daemon.show_macos(state.join("icons")) {
            daemon.log(format!("phones' notifications won't show: {e}"));
        }
        match tawam_desktop::mpris::Players::open().await {
            Ok(players) => daemon.serve_media(&players, state),
            Err(e) => daemon.log(format!("no media control: {e}")),
        }
        daemon.log(
            "the Mac's own players can't go to phones or pause for calls: macOS has no public \
             way to see them",
        );
        daemon.log("Do Not Disturb won't be mirrored: it isn't on this Mac yet");
        daemon.serve_files(
            state.join("transfers"),
            tawam_desktop::files::receive_dir(),
            None,
        );
        tawam_desktop::ipc::serve(daemon.clone(), &self.state)
            .await
            .map_err(|e| format!("can't serve clients: {e}"))
    }
}

/// A connection to the running `tawamd`.
#[cfg(target_os = "linux")]
async fn daemon_connection() -> Result<Connection, String> {
    Connection::session()
        .await
        .map_err(|e| format!("no session bus: {e}"))
}

#[cfg(windows)]
async fn daemon_connection() -> Result<Connection, String> {
    let state = tawam_desktop::default_state_dir().ok_or("no LOCALAPPDATA")?;
    tawam_desktop::ipc::connect(&state)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
async fn daemon_connection() -> Result<Connection, String> {
    let state = default_state_for_client()?;
    tawam_desktop::ipc::connect(&state)
        .await
        .map_err(|e| e.to_string())
}

/// `tawamd send` uses the default state folder; `--state` isn't parsed for
/// `send` on the other platforms either.
#[cfg(target_os = "macos")]
fn default_state_for_client() -> Result<PathBuf, String> {
    tawam_desktop::default_state_dir().ok_or_else(|| "no HOME".into())
}

/// Where connects, disconnects and pairing are recorded: stderr, which is the
/// journal.
#[cfg(target_os = "linux")]
fn event_log(_state: &std::path::Path) -> EventLog {
    EventLog::in_memory().echo_to_stderr()
}

/// Windows and macOS have no journal: `tawamd.log` in the state folder,
/// rotated as the phone's `link.log` is.
#[cfg(any(windows, target_os = "macos"))]
fn event_log(state: &std::path::Path) -> EventLog {
    EventLog::with_file(state.join("tawamd.log")).echo_to_stderr()
}

/// What the tray's "Open Tawam" runs by default.
#[cfg(target_os = "linux")]
fn default_app() -> Vec<String> {
    vec!["tawam".into()]
}

/// The window inside `Tawam.app`, opened with `open -a`. The helper lives at
/// `Tawam.app/Contents/Helpers/TawamDaemon.app/Contents/MacOS/tawamd`.
#[cfg(target_os = "macos")]
fn default_app() -> Vec<String> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| tawam_desktop::macos_app_command(&exe))
        .unwrap_or_else(|| vec!["tawam".into()])
}

/// `open` doesn't pass the environment on, so the window learns this
/// tawamd's state folder and port from its arguments; otherwise a test
/// tawamd's "Open Tawam" would start one on the real folder.
#[cfg(target_os = "macos")]
fn mac_app_command(app: Vec<String>, state: &std::path::Path, port: u16) -> Vec<String> {
    tawam_desktop::macos_app_with_state(app, state, port, DEFAULT_PORT)
}

/// The window, `tawam.exe`, installed next to `tawamd.exe`.
#[cfg(windows)]
fn default_app() -> Vec<String> {
    vec![
        std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join("tawam.exe")))
            .map_or_else(|| "tawam.exe".into(), |p| p.display().to_string()),
    ]
}

#[cfg(not(windows))]
fn create_private_dir(dir: &std::path::Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))
}

/// `%LOCALAPPDATA%` is the user's own already.
#[cfg(windows)]
fn create_private_dir(dir: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

#[cfg(not(windows))]
async fn wait_for_exit_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

/// Ctrl+C, or Windows closing the session.
#[cfg(windows)]
async fn wait_for_exit_signal() {
    let (Ok(mut close), Ok(mut shutdown)) = (
        tokio::signal::windows::ctrl_close(),
        tokio::signal::windows::ctrl_shutdown(),
    ) else {
        let _ = tokio::signal::ctrl_c().await;
        return;
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = close.recv() => {}
        _ = shutdown.recv() => {}
    }
}
