//! How the window and `tawamd send` reach `tawamd` on Windows, which has no
//! session bus: the same D-Bus interface ([`crate::dbus`]), over a private
//! connection per client on a loopback TCP port.
//!
//! The port is random. `tawamd` writes it with a random token to
//! [`ADDRESS_FILE`] in its state folder, which only this user can read
//! (`%LOCALAPPDATA%`). Before the D-Bus handshake each side proves it knows
//! the token, which itself never goes on the wire:
//!
//! ```text
//! client -> tawamd: nonce_c (32 random bytes)
//! tawamd -> client: nonce_s (32 random bytes), HMAC-SHA256(token, "tawam-ipc-v1 tawamd" || nonce_c || nonce_s)
//! client -> tawamd: HMAC-SHA256(token, "tawam-ipc-v1 client" || nonce_c || nonce_s)
//! ```
//!
//! `tawamd` checks the client's proof, so other users on the machine can't
//! connect; the client checks `tawamd`'s before its own proof or any call, so
//! it never talks to another user's program that took the port of a `tawamd`
//! that has quit (whose file stays behind). Only one `tawamd` runs per user: a
//! named mutex says whether one already does.
//!
//! The token is the only check. zbus would also look up the client's process
//! to read its account, but a `tawamd` can't open an elevated process (an
//! administrator's prompt), so the connection was refused ([`Client`]).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ring::hmac;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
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

/// Random bytes each side adds to the handshake.
const NONCE_LEN: usize = 32;

/// An HMAC-SHA256 tag.
const PROOF_LEN: usize = 32;

/// What each side's proof is for, so one can't be passed off as the other.
const SERVER_LABEL: &[u8] = b"tawam-ipc-v1 tawamd";
const CLIENT_LABEL: &[u8] = b"tawam-ipc-v1 client";

/// A client that doesn't prove it knows the token in this long is dropped; a
/// client gives up on a handshake after as long.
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

/// Checks that a client knows the token, then serves the interface on its
/// connection until it goes.
async fn accept(mut stream: TcpStream, token: &str, daemon: Arc<Daemon>) -> Result<(), String> {
    tokio::time::timeout(TOKEN_TIMEOUT, prove_server(&mut stream, token))
        .await
        .map_err(|_| "no token".to_string())??;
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
        .map(drop)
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
    let handshake = async move {
        prove_client(&mut stream, token).await?;
        Builder::tcp_stream(stream)
            .p2p()
            .auth_mechanism(AuthMechanism::Anonymous)
            .build()
            .await
    };
    tokio::time::timeout(TOKEN_TIMEOUT, handshake)
        .await
        .map_err(|_| zbus::Error::Failure("tawamd didn't answer".into()))?
}

/// `tawamd`'s side of the handshake: proves it knows `token`, then checks
/// that the client does.
async fn prove_server<S>(stream: &mut S, token: &str) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut client_nonce = [0u8; NONCE_LEN];
    stream
        .read_exact(&mut client_nonce)
        .await
        .map_err(|e| e.to_string())?;
    let server_nonce = nonce().map_err(|e| e.to_string())?;
    let key = key(token);
    let proof = hmac::sign(
        &key,
        &proof_message(SERVER_LABEL, &client_nonce, &server_nonce),
    );
    stream
        .write_all(&[&server_nonce[..], proof.as_ref()].concat())
        .await
        .map_err(|e| e.to_string())?;
    let mut client_proof = [0u8; PROOF_LEN];
    stream
        .read_exact(&mut client_proof)
        .await
        .map_err(|e| e.to_string())?;
    hmac::verify(
        &key,
        &proof_message(CLIENT_LABEL, &client_nonce, &server_nonce),
        &client_proof,
    )
    .map_err(|_| "wrong token".to_string())
}

/// A client's side of the handshake: checks that what answers knows `token`,
/// so it's this user's `tawamd`, then proves the client does too.
async fn prove_client<S>(stream: &mut S, token: &str) -> zbus::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let client_nonce = nonce()?;
    stream.write_all(&client_nonce).await?;
    let mut reply = [0u8; NONCE_LEN + PROOF_LEN];
    stream.read_exact(&mut reply).await?;
    let (server_nonce, proof) = reply.split_at(NONCE_LEN);
    let key = key(token);
    hmac::verify(
        &key,
        &proof_message(SERVER_LABEL, &client_nonce, server_nonce),
        proof,
    )
    .map_err(|_| zbus::Error::Failure("what answers on tawamd's port isn't tawamd".into()))?;
    let proof = hmac::sign(
        &key,
        &proof_message(CLIENT_LABEL, &client_nonce, server_nonce),
    );
    stream.write_all(proof.as_ref()).await?;
    Ok(())
}

fn key(token: &str) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes())
}

fn proof_message(label: &[u8], client_nonce: &[u8], server_nonce: &[u8]) -> Vec<u8> {
    [label, client_nonce, server_nonce].concat()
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

fn nonce() -> std::io::Result<[u8; NONCE_LEN]> {
    let mut bytes = [0u8; NONCE_LEN];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(bytes)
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
    }

    #[tokio::test]
    async fn both_sides_prove_the_token() {
        let token = new_token().unwrap();
        let (mut client, mut server) = tokio::io::duplex(1024);
        let (client, server) = tokio::join!(
            prove_client(&mut client, &token),
            prove_server(&mut server, &token)
        );
        client.unwrap();
        server.unwrap();
    }

    #[tokio::test]
    async fn a_listener_without_the_token_is_refused_and_gets_nothing() {
        let token = new_token().unwrap();
        let (client_end, mut impostor_end) = tokio::io::duplex(1024);
        let client = async move {
            let mut stream = client_end;
            prove_client(&mut stream, &token).await
        };
        let impostor = async {
            let mut client_nonce = [0u8; NONCE_LEN];
            impostor_end.read_exact(&mut client_nonce).await.unwrap();
            impostor_end
                .write_all(&[0u8; NONCE_LEN + PROOF_LEN])
                .await
                .unwrap();
            let mut rest = Vec::new();
            impostor_end.read_to_end(&mut rest).await.unwrap();
            rest
        };
        let (client, rest) = tokio::join!(client, impostor);
        assert!(client.is_err());
        assert!(rest.is_empty());
    }

    #[tokio::test]
    async fn a_tawamd_with_another_token_is_refused() {
        let (ours, theirs) = (new_token().unwrap(), new_token().unwrap());
        let (client_end, mut server_end) = tokio::io::duplex(1024);
        let client = async move {
            let mut stream = client_end;
            prove_client(&mut stream, &ours).await
        };
        let (client, server) = tokio::join!(client, prove_server(&mut server_end, &theirs));
        assert!(client.is_err());
        assert!(server.is_err());
    }

    #[tokio::test]
    async fn a_client_without_the_token_is_refused() {
        let token = new_token().unwrap();
        let (mut client_end, mut server_end) = tokio::io::duplex(1024);
        let client = async {
            client_end.write_all(&[0u8; NONCE_LEN]).await.unwrap();
            let mut reply = [0u8; NONCE_LEN + PROOF_LEN];
            client_end.read_exact(&mut reply).await.unwrap();
            client_end.write_all(&[0u8; PROOF_LEN]).await.unwrap();
        };
        let ((), server) = tokio::join!(client, prove_server(&mut server_end, &token));
        assert_eq!(server, Err("wrong token".to_string()));
    }
}
