//! Message framing on control and media streams: a QUIC variable-length integer
//! (RFC 9000, section 16) giving the size, then that many bytes of protobuf.

use prost::Message;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Largest frame accepted. Anything bigger belongs on a bulk stream.
pub const MAX_FRAME: usize = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("frame of {0} bytes is over the 1 MiB limit")]
    TooLarge(u64),
    #[error("stream ended in the middle of a frame")]
    Truncated,
    #[error("frame didn't decode: {0}")]
    Decode(#[from] prost::DecodeError),
    #[error(transparent)]
    Io(std::io::Error),
}

impl From<std::io::Error> for FrameError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            FrameError::Truncated
        } else {
            FrameError::Io(e)
        }
    }
}

fn encode_varint(value: u64, out: &mut Vec<u8>) {
    match value {
        0..=0x3f => out.push(value as u8),
        0x40..=0x3fff => out.extend_from_slice(&(value as u16 | 0x4000).to_be_bytes()),
        0x4000..=0x3fff_ffff => out.extend_from_slice(&(value as u32 | 0x8000_0000).to_be_bytes()),
        _ => out.extend_from_slice(&(value | 0xc000_0000_0000_0000).to_be_bytes()),
    }
}

/// Reads a varint. `Ok(None)` means the stream ended cleanly before it started.
async fn read_varint<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Option<u64>, FrameError> {
    let mut first = [0u8; 1];
    if reader.read(&mut first).await? == 0 {
        return Ok(None);
    }
    let len = 1usize << (first[0] >> 6);
    let mut bytes = [0u8; 8];
    bytes[8 - len] = first[0] & 0x3f;
    reader.read_exact(&mut bytes[8 - len + 1..]).await?;
    Ok(Some(u64::from_be_bytes(bytes)))
}

/// Writes one message as a frame.
pub async fn write_frame<W, M>(writer: &mut W, message: &M) -> Result<(), FrameError>
where
    W: AsyncWrite + Unpin,
    M: Message,
{
    let body = message.encode_to_vec();
    if body.len() > MAX_FRAME {
        return Err(FrameError::TooLarge(body.len() as u64));
    }
    let mut frame = Vec::with_capacity(body.len() + 4);
    encode_varint(body.len() as u64, &mut frame);
    frame.extend_from_slice(&body);
    writer.write_all(&frame).await?;
    Ok(())
}

/// Reads one frame. `Ok(None)` means the peer finished the stream cleanly.
pub async fn read_frame<R, M>(reader: &mut R) -> Result<Option<M>, FrameError>
where
    R: AsyncRead + Unpin,
    M: Message + Default,
{
    let Some(len) = read_varint(reader).await? else {
        return Ok(None);
    };
    if len > MAX_FRAME as u64 {
        return Err(FrameError::TooLarge(len));
    }
    let mut body = vec![0u8; len as usize];
    reader.read_exact(&mut body).await?;
    Ok(Some(M::decode(body.as_slice())?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Body, Envelope, v1::Ping};

    #[test]
    fn varints_match_rfc_9000_examples() {
        // RFC 9000, appendix A.1.
        for (value, expected) in [
            (37u64, vec![0x25]),
            (15_293, vec![0x7b, 0xbd]),
            (494_878_333, vec![0x9d, 0x7f, 0x3e, 0x7d]),
            (
                151_288_809_941_952_652,
                vec![0xc2, 0x19, 0x7c, 0x5e, 0xff, 0x14, 0xe8, 0x8c],
            ),
        ] {
            let mut out = Vec::new();
            encode_varint(value, &mut out);
            assert_eq!(out, expected, "{value}");
        }
    }

    #[tokio::test]
    async fn varints_round_trip_at_every_boundary() {
        for value in [
            0,
            63,
            64,
            16_383,
            16_384,
            (1 << 30) - 1,
            1 << 30,
            (1 << 62) - 1,
        ] {
            let mut out = Vec::new();
            encode_varint(value, &mut out);
            assert_eq!(read_varint(&mut out.as_slice()).await.unwrap(), Some(value));
        }
    }

    #[tokio::test]
    async fn frames_round_trip_back_to_back() {
        let (mut a, mut b) = tokio::io::duplex(64 * 1024);
        for nonce in [1, 2, 3] {
            let envelope = Envelope {
                id: nonce,
                body: Some(Body::Ping(Ping { nonce })),
                ..Default::default()
            };
            write_frame(&mut a, &envelope).await.unwrap();
        }
        drop(a);
        for nonce in [1, 2, 3] {
            let got: Envelope = read_frame(&mut b).await.unwrap().unwrap();
            assert_eq!(got.body, Some(Body::Ping(Ping { nonce })));
        }
        assert!(read_frame::<_, Envelope>(&mut b).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn oversized_frame_is_rejected_before_reading_it() {
        let mut header = Vec::new();
        encode_varint(MAX_FRAME as u64 + 1, &mut header);
        let result = read_frame::<_, Envelope>(&mut header.as_slice()).await;
        assert!(matches!(result, Err(FrameError::TooLarge(_))));
    }

    #[tokio::test]
    async fn truncated_frame_is_an_error() {
        let mut bytes = Vec::new();
        encode_varint(10, &mut bytes);
        bytes.extend_from_slice(&[0; 4]);
        let result = read_frame::<_, Envelope>(&mut bytes.as_slice()).await;
        assert!(matches!(result, Err(FrameError::Truncated)));
    }

    #[tokio::test]
    async fn garbage_is_a_decode_error() {
        let mut bytes = Vec::new();
        encode_varint(3, &mut bytes);
        bytes.extend_from_slice(&[0xff, 0xff, 0xff]);
        let result = read_frame::<_, Envelope>(&mut bytes.as_slice()).await;
        assert!(matches!(result, Err(FrameError::Decode(_))));
    }
}
