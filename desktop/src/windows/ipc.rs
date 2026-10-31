//! How the window and `tawamd send` reach `tawamd` on Windows, which has no
//! session bus: the same D-Bus interface ([`crate::dbus`]), over a private
//! connection per client on a loopback TCP port.
//!
//! The port is random. `tawamd` writes it with a random token to
//! [`ADDRESS_FILE`] in its state folder, which only this user can read
//! (`%LOCALAPPDATA%`); a client sends the token first, so other users on the
//! machine can't connect. Only one `tawamd` runs per user: a named mutex says
//! whether one already does.
//!
//! The token is the only check. zbus would also look up the client's process
//! to read its account, but a `tawamd` can't open an elevated process (an
//! administrator's prompt), so the connection was refused ([`Client`]).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::OwnedReadHalf;
use tokio::net::{TcpListener, TcpStream};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::HSTRING;
use zbus::conn::Builder;
use zbus::conn::socket::{BoxedSplit, ReadHalf, Split, WriteHalf};
use zbus::{AuthMechanism, Connection, Guid};

use crate::daemon::Daemon;

/// In the state folder: "PORT TOKEN".
pub const ADDRESS_FILE: &str = "daemon-address";

/// Hex characters in a token (32 random bytes).
const TOKEN_LEN: usize = 64;

/// A client that doesn't send its token in this long is dropped; a client
/// gives up on a handshake after as long.
const TOKEN_TIMEOUT: Duration = Duration::from_secs(5);

/// Held while this `tawamd` runs; the next one sees it and exits.
pub struct Instance(#[allow(dead_code)] HANDLE);

// The mutex handle is only ever closed, by Windows, when the process exits.
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

/// Claims this user's `tawamd`; `None` if one already runs.
pub fn claim_instance() -> Option<Instance> {
    let name = HSTRING::from(format!("Local\\{}", crate::dbus::BUS_NAME));
    let handle = unsafe { CreateMutexW(None, true, &name) }.ok()?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return None;
    }
    Some(Instance(handle))
}

/// Listens for clients and serves `daemon` to each; writes where to find it
/// into `state`. Returns once listening.
pub async fn serve(daemon: Arc<Daemon>, state: &Path) -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let token = new_token()?;
    std::fs::write(state.join(ADDRESS_FILE), format!("{port} {token}"))?;
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let daemon = daemon.clone();
            let token = token.clone();
            tokio::spawn(async move {
                if let Err(e) = accept(stream, &token, daemon.clone()).await {
                    daemon.log(format!("client refused: {e}"));
                }
            });
        }
    });
    Ok(())
}

/// Checks a client's token, then serves the interface on its connection
/// until it goes.
async fn accept(mut stream: TcpStream, token: &str, daemon: Arc<Daemon>) -> Result<(), String> {
    let mut sent = [0u8; TOKEN_LEN];
    tokio::time::timeout(TOKEN_TIMEOUT, stream.read_exact(&mut sent))
        .await
        .map_err(|_| "no token".to_string())?
        .map_err(|e| e.to_string())?;
    if !same(&sent, token.as_bytes()) {
        return Err("wrong token".into());
    }
    let (read, write) = stream.into_split();
    let socket: BoxedSplit = Split::new(
        Box::new(Client(read)),
        Box::new(write) as Box<dyn WriteHalf>,
    );
    let builder = Builder::socket(socket)
        .server(Guid::generate())
        .map_err(|e| e.to_string())?
        .p2p()
        .auth_mechanism(AuthMechanism::Anonymous);
    let connection = crate::dbus::serve_on(builder, daemon.clone())
        .map_err(|e| e.to_string())?
        .build()
        .await
        .map_err(|e| e.to_string())?;
    crate::dbus::forward_signals(daemon, &connection)
        .await
        .map_err(|e| e.to_string())
}

/// A client's side of the connection, as zbus reads it, with no credentials:
/// the token said who it is.
#[derive(Debug)]
struct Client(OwnedReadHalf);

#[async_trait::async_trait]
impl ReadHalf for Client {
    async fn recvmsg(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.recvmsg(buf).await
    }
}

/// Connects to the running `tawamd` whose state is in `state`.
pub async fn connect(state: &Path) -> zbus::Result<Connection> {
    let address = std::fs::read_to_string(state.join(ADDRESS_FILE))
        .map_err(|_| zbus::Error::Failure("the Tawam service (tawamd) isn't running".into()))?;
    let (port, token) = address
        .trim()
        .split_once(' ')
        .and_then(|(p, t)| Some((p.parse::<u16>().ok()?, t)))
        .filter(|(_, t)| t.len() == TOKEN_LEN)
        .ok_or_else(|| zbus::Error::Failure(format!("{ADDRESS_FILE}: not an address")))?;
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|_| zbus::Error::Failure("the Tawam service (tawamd) isn't running".into()))?;
    stream.write_all(token.as_bytes()).await?;
    let handshake = Builder::tcp_stream(stream)
        .p2p()
        .auth_mechanism(AuthMechanism::Anonymous)
        .build();
    tokio::time::timeout(TOKEN_TIMEOUT, handshake)
        .await
        .map_err(|_| zbus::Error::Failure("tawamd didn't answer".into()))?
}

/// Lets `tawamd` bring a window forward (a file dialog, or a window it starts).
/// Windows lets only the app in front say who else may come forward, so the
/// Tawam window calls this just before asking.
pub fn let_daemon_take_focus() {
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

fn new_token() -> std::io::Result<String> {
    let mut bytes = [0u8; TOKEN_LEN / 2];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Compares in constant time.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_hex_and_differ() {
        let (a, b) = (new_token().unwrap(), new_token().unwrap());
        assert_eq!(a.len(), TOKEN_LEN);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert!(same(a.as_bytes(), a.as_bytes()));
        assert!(!same(a.as_bytes(), b.as_bytes()));
    }
}
