//! One live connection: its control stream, the peer's identity and `Hello`.

use quinn::{Connection, RecvStream, SendStream};

use super::framing::{read_frame, write_frame};
use super::{TransportError, close_code};
use crate::identity::DeviceId;
use crate::outbox::DeliveryId;
use crate::protocol::v1::Error as ErrorMessage;
use crate::protocol::{Body, Envelope, ErrorCode, Hello, LocalInfo, versions_compatible};

/// Longest a graceful close waits for the peer to read our last messages and
/// close its side.
const LINGER: std::time::Duration = std::time::Duration::from_millis(500);

pub struct Session {
    connection: Connection,
    send: SendStream,
    recv: RecvStream,
    peer: DeviceId,
    peer_hello: Hello,
    next_id: u64,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("peer", &self.peer)
            .field("remote", &self.connection.remote_address())
            .finish_non_exhaustive()
    }
}

impl Session {
    pub(super) fn new(
        connection: Connection,
        (send, recv): (SendStream, RecvStream),
        peer: DeviceId,
        peer_hello: Hello,
    ) -> Self {
        Self {
            connection,
            send,
            recv,
            peer,
            peer_hello,
            next_id: 1,
        }
    }

    /// The other device, as proven by its certificate.
    pub fn peer(&self) -> DeviceId {
        self.peer
    }

    pub fn peer_hello(&self) -> &Hello {
        &self.peer_hello
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Sends a message on the control stream; returns its envelope ID.
    pub async fn send(&mut self, body: Body) -> Result<u64, TransportError> {
        let id = self.next_id;
        self.next_id += 1;
        send_body(&mut self.send, id, None, body).await?;
        Ok(id)
    }

    /// Next message on the control stream. Messages of a type this build doesn't
    /// know are skipped (a newer peer may send optional ones); `Error` from the
    /// peer becomes [`TransportError::Remote`].
    pub async fn recv(&mut self) -> Result<Envelope, TransportError> {
        recv_known(&mut self.recv).await
    }

    /// Tells the peer why, then closes the connection.
    pub async fn close_with_error(mut self, code: ErrorCode, message: &str) {
        fail(&mut self.send, &self.connection, code, message).await;
    }

    /// Closes the connection normally, after giving messages already sent a
    /// moment to arrive (closing at once would discard them).
    pub async fn close(self) {
        self.split().0.close().await;
    }

    /// Separates sending from receiving, so a task can wait on incoming
    /// messages while another sends. Reading a frame takes several awaits and
    /// isn't cancel-safe, so the reader belongs on its own task, never inside a
    /// `select!` branch that may be dropped.
    pub fn split(self) -> (SessionSender, SessionReader) {
        let sender = SessionSender {
            connection: self.connection,
            send: self.send,
            peer: self.peer,
            next_id: self.next_id,
        };
        (sender, SessionReader { recv: self.recv })
    }
}

/// The sending half of a [`Session`].
pub struct SessionSender {
    connection: Connection,
    send: SendStream,
    peer: DeviceId,
    next_id: u64,
}

impl SessionSender {
    pub fn peer(&self) -> DeviceId {
        self.peer
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Sends a message on the control stream; returns its envelope ID.
    pub async fn send(&mut self, body: Body) -> Result<u64, TransportError> {
        let id = self.next_id;
        self.next_id += 1;
        send_body(&mut self.send, id, None, body).await?;
        Ok(id)
    }

    /// Sends an outbox message, tagged with its delivery ID so the peer acks
    /// it and recognises it if it comes again.
    pub async fn send_delivery(
        &mut self,
        delivery: DeliveryId,
        body: Body,
    ) -> Result<u64, TransportError> {
        let id = self.next_id;
        self.next_id += 1;
        send_body(&mut self.send, id, Some(delivery), body).await?;
        Ok(id)
    }

    /// Closes the connection after our last messages have been *read*, for the
    /// side that ends things. Finishes the stream, then waits for the peer to
    /// close once it reads to the end. (Waiting only for the peer's QUIC acks
    /// isn't enough: a close that arrives first makes the peer discard data it
    /// has received but not yet read.)
    pub async fn close(mut self) {
        let _ = self.send.finish();
        let _ = tokio::time::timeout(LINGER, self.connection.closed()).await;
        self.connection.close(quinn::VarInt::from_u32(0), b"bye");
    }

    /// Closes at once. For a link judged dead, or for the side that has just
    /// read the peer's final message (it's the peer that lingers).
    pub fn abort(self) {
        self.connection.close(quinn::VarInt::from_u32(0), b"bye");
    }
}

/// The receiving half of a [`Session`]. Not cancel-safe: see [`Session::split`].
pub struct SessionReader {
    recv: RecvStream,
}

impl SessionReader {
    /// Same as [`Session::recv`].
    pub async fn recv(&mut self) -> Result<Envelope, TransportError> {
        recv_known(&mut self.recv).await
    }
}

pub(super) async fn send_body(
    send: &mut SendStream,
    id: u64,
    delivery: Option<DeliveryId>,
    body: Body,
) -> Result<(), TransportError> {
    let envelope = Envelope {
        id,
        delivery_id: delivery.map(|d| d.as_bytes().to_vec()).unwrap_or_default(),
        body: Some(body),
        ..Default::default()
    };
    write_frame(send, &envelope).await?;
    Ok(())
}

pub(super) async fn recv_known(recv: &mut RecvStream) -> Result<Envelope, TransportError> {
    loop {
        let envelope: Envelope = read_frame(recv).await?.ok_or(TransportError::Closed)?;
        match envelope.body {
            None => continue,
            Some(Body::Error(e)) => {
                return Err(TransportError::Remote {
                    code: e.code(),
                    message: e.message,
                });
            }
            Some(_) => return Ok(envelope),
        }
    }
}

/// Sends `Error` and closes, best effort: the peer may already be gone.
pub(super) async fn fail(
    send: &mut SendStream,
    connection: &Connection,
    code: ErrorCode,
    message: &str,
) {
    let mut error = ErrorMessage {
        message: message.to_string(),
        ..Default::default()
    };
    error.set_code(code);
    let _ = send_body(send, 0, None, Body::Error(error)).await;
    let _ = send.finish();
    // Let the peer read the error and hang up first (see SessionSender::close).
    let _ = tokio::time::timeout(LINGER, connection.closed()).await;
    connection.close(close_code(code), message.as_bytes());
}

/// Sends our `Hello` and reads theirs (the dialer goes first), then checks versions.
pub(super) async fn exchange_hello(
    connection: &Connection,
    send: &mut SendStream,
    recv: &mut RecvStream,
    local: &LocalInfo,
    we_speak_first: bool,
) -> Result<Hello, TransportError> {
    let ours = local.hello();
    if we_speak_first {
        send_body(send, 0, None, Body::Hello(ours.clone())).await?;
    }
    let theirs = match recv_known(recv).await?.body {
        Some(Body::Hello(hello)) => hello,
        _ => return Err(TransportError::Unexpected("expected Hello")),
    };
    // Both Hellos are always exchanged before judging versions, so whichever side
    // is newer sees the other's version and can explain the mismatch.
    if !we_speak_first {
        send_body(send, 0, None, Body::Hello(ours.clone())).await?;
    }
    if !versions_compatible(&ours, &theirs) {
        // Only the side with the newer version explains; the other just sees the close.
        if ours.protocol_version > theirs.protocol_version {
            fail(
                send,
                connection,
                ErrorCode::VersionMismatch,
                "no shared version",
            )
            .await;
        }
        return Err(TransportError::VersionMismatch {
            ours: ours.protocol_version,
            theirs: theirs.protocol_version,
        });
    }
    Ok(theirs)
}
