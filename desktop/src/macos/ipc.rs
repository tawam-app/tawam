//! How the window and `tawamd send` reach `tawamd` on macOS, which has no
//! session bus: the same D-Bus interface ([`crate::dbus`]), peer-to-peer on a
//! private Unix socket.
//!
//! The socket lives in a directory only this user can enter (mode 0700). Both
//! ends check the peer's user ID, so another account on the Mac can't talk
//! to this `tawamd` or impersonate it. Any program of *this* user can: see
//! [docs/security.md](../../../docs/security.md).
//!
//! One `tawamd` runs per state folder, so one per user normally (a lock file). A leftover socket whose owner
//! has quit is removed and bound again. Unix socket paths are short
//! (`sun_path` is 104 bytes on macOS): if the state folder's path wouldn't
//! fit, the socket goes under a short directory in `$TMPDIR`.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::net::{UnixListener, UnixStream};
use zbus::conn::Builder;
use zbus::{Connection, Guid};

use crate::daemon::Daemon;

/// In the state folder: the socket path, when it isn't the default one.
pub const SOCKET_FILE: &str = "daemon-socket";

/// The socket's name in its directory.
const SOCKET_NAME: &str = "tawamd.sock";

/// `sun_path` on macOS is 104 bytes, including the trailing NUL.
const MAX_SOCKET_PATH: usize = 103;

/// Held while this `tawamd` runs; the next one sees it and exits.
pub struct Instance {
    _lock: File,
    socket: PathBuf,
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Claims `state` for this `tawamd`; `None` if one already runs on it. The
/// lock is always in `state`: `$TMPDIR`, where the socket may go, isn't the
/// same for every way of starting it.
pub fn claim_instance(state: &Path) -> io::Result<Option<Instance>> {
    let lock_path = state.join("tawamd.lock");
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)?;
    // SAFETY: `lock` stays open for as long as `Instance` lives; flock is
    // released when the process exits even if we don't unlock.
    let rc = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::WouldBlock {
            Ok(None)
        } else {
            Err(e)
        };
    }
    Ok(Some(Instance {
        _lock: lock,
        socket: socket_path(state)?,
    }))
}

/// Listens for clients and serves `daemon` to each; writes where to find it
/// into `state`. Returns once listening.
pub async fn serve(daemon: Arc<Daemon>, state: &Path) -> io::Result<()> {
    let socket = socket_path(state)?;
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    bind_fresh(&socket).await?;
    let listener = UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    std::fs::write(state.join(SOCKET_FILE), socket.to_string_lossy().as_bytes())?;
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                // Out of file descriptors, say: don't spin until it passes.
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                continue;
            };
            let daemon = daemon.clone();
            tokio::spawn(async move {
                if let Err(e) = accept(stream, daemon.clone()).await {
                    daemon.log(format!("client refused: {e}"));
                }
            });
        }
    });
    Ok(())
}

/// Binds `socket`, replacing a leftover whose owner is gone.
async fn bind_fresh(socket: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(socket) {
        Ok(meta) if meta.file_type().is_socket() => match UnixStream::connect(socket).await {
            Ok(_) => {
                return Err(io::Error::new(io::ErrorKind::AddrInUse, "already running"));
            }
            Err(_) => {
                std::fs::remove_file(socket)?;
            }
        },
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{} exists and isn't a socket",
                socket.display()
            )));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(())
}

/// Checks the client's user ID, then serves the interface on its connection
/// until it goes.
async fn accept(stream: UnixStream, daemon: Arc<Daemon>) -> Result<(), String> {
    use futures_util::StreamExt;

    check_peer(&stream).map_err(|e| e.to_string())?;
    let builder = Builder::unix_stream(stream)
        .server(Guid::generate())
        .map_err(|e| e.to_string())?
        .p2p();
    let connection = crate::dbus::serve_on(builder, daemon.clone())
        .map_err(|e| e.to_string())?
        .build()
        .await
        .map_err(|e| e.to_string())?;
    let signals = crate::dbus::forward_signals(daemon, &connection)
        .await
        .map_err(|e| e.to_string())?;
    // The stream ends when the client goes; until then it only watches.
    let mut messages = zbus::MessageStream::from(&connection);
    while let Some(Ok(_)) = messages.next().await {}
    for task in signals {
        task.abort();
    }
    Ok(())
}

/// Connects to the running `tawamd` whose state is in `state`. The Flutter
/// bridge will use this.
pub async fn connect(state: &Path) -> zbus::Result<Connection> {
    let socket = read_socket_path(state).map_err(|e| zbus::Error::Failure(e.to_string()))?;
    let stream = UnixStream::connect(&socket)
        .await
        .map_err(|_| zbus::Error::Failure("the Tawam service (tawamd) isn't running".into()))?;
    check_peer(&stream)?;
    Builder::unix_stream(stream).p2p().build().await
}

/// The peer must be this user.
fn check_peer(stream: &UnixStream) -> zbus::Result<()> {
    let cred = stream.peer_cred().map_err(zbus::Error::from)?;
    if !same_user(cred.uid(), our_uid()) {
        return Err(zbus::Error::Failure(
            "the other end of the Tawam socket isn't this user".into(),
        ));
    }
    Ok(())
}

/// Whether a peer with `peer` as its user ID may talk to us (`ours`).
pub fn same_user(peer: u32, ours: u32) -> bool {
    peer == ours
}

fn our_uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// The directory the socket and lock live in: `state/ipc` when its socket
/// path fits, else a short directory under `$TMPDIR`.
pub fn socket_dir(state: &Path) -> io::Result<PathBuf> {
    let preferred = state.join("ipc");
    let preferred_sock = preferred.join(SOCKET_NAME);
    if path_fits(&preferred_sock) {
        return Ok(preferred);
    }
    Ok(short_dir(state))
}

/// Where the socket is, given `state`.
pub fn socket_path(state: &Path) -> io::Result<PathBuf> {
    Ok(socket_dir(state)?.join(SOCKET_NAME))
}

fn read_socket_path(state: &Path) -> io::Result<PathBuf> {
    match std::fs::read_to_string(state.join(SOCKET_FILE)) {
        Ok(path) => {
            let path = PathBuf::from(path.trim());
            if path.as_os_str().is_empty() {
                return Err(io::Error::other(format!("{SOCKET_FILE}: empty")));
            }
            Ok(path)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => socket_path(state),
        Err(e) => Err(e),
    }
}

fn path_fits(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().len() <= MAX_SOCKET_PATH
}

fn short_dir(state: &Path) -> PathBuf {
    let hash = hash_path(state);
    let name = format!("tawam-{}-{hash:08x}", our_uid());
    let tmp = std::env::var_os("TMPDIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let dir = tmp.join(&name);
    if path_fits(&dir.join(SOCKET_NAME)) {
        dir
    } else {
        PathBuf::from("/tmp").join(name)
    }
}

fn hash_path(path: &Path) -> u32 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish() as u32
}

/// Removes a leftover socket at `path` if nothing is listening. Used by tests.
#[cfg(test)]
pub async fn clear_stale(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => match UnixStream::connect(path).await {
            Ok(_) => Ok(false),
            Err(_) => {
                std::fs::remove_file(path)?;
                Ok(true)
            }
        },
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener as StdListener;

    #[test]
    fn only_this_user_is_admitted() {
        assert!(same_user(501, 501));
        assert!(!same_user(0, 501));
        assert!(!same_user(502, 501));
    }

    #[test]
    fn a_long_state_path_uses_a_short_socket() {
        let long = PathBuf::from("/").join("a".repeat(120));
        let sock = socket_path(&long).unwrap();
        assert!(
            path_fits(&sock),
            "{} is {} bytes",
            sock.display(),
            sock.as_os_str().len()
        );
        assert_ne!(sock.parent().unwrap(), long.join("ipc"));
    }

    #[test]
    fn a_short_state_path_keeps_the_socket_there() {
        let dir = tempfile::tempdir().unwrap();
        let sock = socket_path(dir.path()).unwrap();
        if path_fits(&dir.path().join("ipc").join(SOCKET_NAME)) {
            assert_eq!(sock, dir.path().join("ipc").join(SOCKET_NAME));
        }
        assert!(path_fits(&sock));
    }

    #[tokio::test]
    async fn a_stale_socket_is_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stale.sock");
        {
            let listener = StdListener::bind(&path).unwrap();
            drop(listener);
        }
        assert!(path.exists());
        assert!(clear_stale(&path).await.unwrap());
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn a_live_socket_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.sock");
        let _listener = UnixListener::bind(&path).unwrap();
        assert!(!clear_stale(&path).await.unwrap());
        assert!(path.exists());
    }

    #[test]
    fn a_second_claim_sees_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let first = claim_instance(dir.path()).unwrap().expect("first");
        assert!(claim_instance(dir.path()).unwrap().is_none());
        drop(first);
        assert!(claim_instance(dir.path()).unwrap().is_some());
        // Not "already running": the folder just isn't there.
        assert!(claim_instance(&dir.path().join("missing")).is_err());
    }
}
