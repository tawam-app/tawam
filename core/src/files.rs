//! File drop rules shared by phone and desktop (docs/files.md): limits, what
//! an offer may contain, cleaning the names the other side sends, where a file
//! goes while it's coming and once it's in, and the bulk stream format (header,
//! bytes, BLAKE3 hash of the whole file).

use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use ring::rand::{SecureRandom, SystemRandom};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWrite, AsyncWriteExt};

use crate::protocol::v1::{self, FileRefusal};
use crate::transport::framing::{self, FrameError};

pub const TRANSFER_ID_LEN: usize = 16;
/// Most files in one offer; a bigger selection goes as several transfers.
pub const MAX_FILES: usize = 1000;
/// Most bytes of encoded offer.
pub const MAX_OFFER: usize = 512 * 1024;
/// Longest folder or file name, in bytes.
pub const MAX_NAME: usize = 255;
/// Deepest folder nesting in a sent folder.
pub const MAX_DEPTH: usize = 8;
/// Space left free on the receiver after a transfer.
pub const KEEP_FREE: u64 = 1024 * 1024 * 1024;
/// Both sides give up on an unfinished transfer after this.
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
pub const HASH_LEN: usize = 32;
/// Most bytes of encoded bulk header (it's 3 small fields).
const MAX_HEADER: usize = 64;
const PART_SUFFIX: &str = ".tawam-part";
const CHUNK: usize = 256 * 1024;

pub type TransferId = [u8; TRANSFER_ID_LEN];

pub fn new_transfer_id() -> TransferId {
    let mut id = [0u8; TRANSFER_ID_LEN];
    SystemRandom::new()
        .fill(&mut id)
        .expect("the system has randomness");
    id
}

/// Short form of a transfer ID for file names and logs.
pub fn short_id(id: &TransferId) -> String {
    data_encoding::HEXLOWER.encode(&id[..4])
}

/// An offer that passed [`check_offer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incoming {
    pub id: TransferId,
    /// Cleaned relative path and size, in the offer's order.
    pub files: Vec<(PathBuf, u64)>,
    pub total: u64,
}

/// Checks an offer from the other side and cleans its names.
pub fn check_offer(offer: &v1::FileOffer) -> Result<Incoming, FileRefusal> {
    use prost::Message;
    let id: TransferId = offer
        .transfer_id
        .as_slice()
        .try_into()
        .map_err(|_| FileRefusal::Invalid)?;
    if offer.files.is_empty() || offer.files.len() > MAX_FILES || offer.encoded_len() > MAX_OFFER {
        return Err(FileRefusal::Invalid);
    }
    let mut total: u64 = 0;
    let mut files = Vec::with_capacity(offer.files.len());
    for f in &offer.files {
        total = total.checked_add(f.size).ok_or(FileRefusal::Invalid)?;
        files.push((clean_path(&f.name), f.size));
    }
    Ok(Incoming { id, files, total })
}

/// Whether `total` more bytes fit in `free`, keeping [`KEEP_FREE`] spare.
pub fn fits(total: u64, free: u64) -> bool {
    total.saturating_add(KEEP_FREE) <= free
}

/// Turns a name from the other side into a safe relative path: each part
/// cleaned (see [`clean_name`]), empty and `.`/`..` parts dropped, at most
/// [`MAX_DEPTH`] folders deep. Never absolute, never empty.
pub fn clean_path(name: &str) -> PathBuf {
    let parts: Vec<String> = name.split(['/', '\\']).filter_map(clean_name).collect();
    let Some((file, folders)) = parts.split_last() else {
        return PathBuf::from("file");
    };
    let mut path: PathBuf = folders.iter().take(MAX_DEPTH).collect();
    path.push(file);
    path
}

/// One folder or file name, cleaned: no control characters, separators or
/// NUL; no leading dots (no hidden files, no `..`); no trailing dots or
/// spaces; at most [`MAX_NAME`] bytes, keeping the extension. `None` if
/// nothing is left.
pub fn clean_name(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | '\0'))
        .collect();
    let name = name
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' ']);
    if name.is_empty() {
        return None;
    }
    if name.len() <= MAX_NAME {
        return Some(name.to_string());
    }
    // Too long: shorten the stem, keep a short extension.
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 16 => (stem, Some(ext)),
        _ => (name, None),
    };
    let room = MAX_NAME - ext.map_or(0, |e| e.len() + 1);
    let mut end = room.min(stem.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    Some(match ext {
        Some(ext) => format!("{}.{ext}", &stem[..end]),
        None => stem[..end].to_string(),
    })
}

/// Where a file of transfer `id` is kept while it's coming: a hidden file
/// next to where it'll go, so a resumed transfer finds it again.
pub fn part_path(dir: &Path, rel: &Path, id: &TransferId) -> PathBuf {
    let name = rel
        .file_name()
        .map_or("file".into(), |n| n.to_string_lossy());
    let part = format!(".{name}.{}{PART_SUFFIX}", short_id(id));
    match rel.parent() {
        Some(parent) => dir.join(parent).join(part),
        None => dir.join(part),
    }
}

/// Where a finished file goes: `dir/rel`, or `name (1).ext`, `name (2).ext`,
/// … if that's taken. Never an existing file.
pub fn unique_path(dir: &Path, rel: &Path) -> PathBuf {
    debug_assert!(rel.components().all(|c| matches!(c, Component::Normal(_))));
    let wanted = dir.join(rel);
    if !wanted.exists() {
        return wanted;
    }
    let name = rel
        .file_name()
        .map_or("file".into(), |n| n.to_string_lossy());
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (name.to_string(), String::new()),
    };
    let folder = wanted.parent().map(Path::to_path_buf).unwrap_or_default();
    (1..)
        .map(|n| folder.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("some number is free")
}

/// Splits files to send into offers within [`MAX_FILES`] and [`MAX_OFFER`],
/// each with a new transfer ID.
pub fn offers(files: Vec<v1::FileEntry>) -> Vec<v1::FileOffer> {
    use prost::Message;
    let mut out = Vec::new();
    let mut current = v1::FileOffer {
        transfer_id: new_transfer_id().to_vec(),
        files: Vec::new(),
    };
    // Leaves room for the ID and each entry's own framing.
    let mut size = 32;
    for f in files {
        let entry = f.encoded_len() + 8;
        if !current.files.is_empty()
            && (current.files.len() == MAX_FILES || size + entry > MAX_OFFER)
        {
            out.push(std::mem::replace(
                &mut current,
                v1::FileOffer {
                    transfer_id: new_transfer_id().to_vec(),
                    files: Vec::new(),
                },
            ));
            size = 32;
        }
        size += entry;
        current.files.push(f);
    }
    if !current.files.is_empty() {
        out.push(current);
    }
    out
}

#[derive(Debug, thiserror::Error)]
pub enum BulkError {
    #[error("bad bulk header: {0}")]
    Header(#[from] FrameError),
    #[error("bulk stream ended early")]
    Short,
    #[error("bulk stream has more than the file")]
    Long,
    #[error("file changed or arrived damaged (hash mismatch)")]
    Hash,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Opens a bulk stream: writes its header.
pub async fn write_header<W: AsyncWrite + Unpin>(
    stream: &mut W,
    header: &v1::BulkHeader,
) -> Result<(), BulkError> {
    framing::write_frame(stream, header).await?;
    Ok(())
}

/// Reads a bulk stream's header.
pub async fn read_header<R: AsyncRead + Unpin>(
    stream: &mut R,
) -> Result<v1::BulkHeader, BulkError> {
    let mut limited = stream.take(MAX_HEADER as u64 + 2);
    framing::read_frame(&mut limited)
        .await?
        .ok_or(BulkError::Short)
}

/// Sends one file's bytes from `offset` on, then the hash of the whole file.
/// `file` is read from its start (the part before `offset` only for the
/// hash). `progress` gets the bytes sent so far, `offset` included. Fails
/// with [`BulkError::Short`] if the file is shorter than `size`.
pub async fn send_file<W, F>(
    stream: &mut W,
    file: &mut F,
    offset: u64,
    size: u64,
    mut progress: impl FnMut(u64),
) -> Result<(), BulkError>
where
    W: AsyncWrite + Unpin,
    F: AsyncRead + Unpin,
{
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    let mut done: u64 = 0;
    while done < size {
        let want = (size - done).min(CHUNK as u64) as usize;
        let n = file.read(&mut buf[..want]).await?;
        if n == 0 {
            return Err(BulkError::Short);
        }
        let chunk = &buf[..n];
        hasher.update(chunk);
        // Only the part the receiver doesn't have.
        let skip = offset.saturating_sub(done).min(n as u64) as usize;
        if skip < n {
            stream.write_all(&chunk[skip..]).await?;
        }
        done += n as u64;
        if done > offset {
            progress(done);
        }
    }
    stream.write_all(hasher.finalize().as_bytes()).await?;
    Ok(())
}

/// Receives one file into `part`, which holds its first `offset` bytes
/// already (resume). Checks the hash at the end of the stream against the
/// whole file. `progress` gets the bytes in so far, `offset` included.
pub async fn receive_file<R, F>(
    stream: &mut R,
    part: &mut F,
    offset: u64,
    size: u64,
    mut progress: impl FnMut(u64),
) -> Result<(), BulkError>
where
    R: AsyncRead + Unpin,
    F: AsyncRead + AsyncWrite + AsyncSeek + Unpin,
{
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    part.seek(io::SeekFrom::Start(0)).await?;
    let mut kept = (&mut *part).take(offset);
    let mut have: u64 = 0;
    loop {
        let n = kept.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        have += n as u64;
    }
    if have != offset {
        return Err(BulkError::Short);
    }
    let mut done = offset;
    while done < size {
        let want = (size - done).min(CHUNK as u64) as usize;
        let n = stream.read(&mut buf[..want]).await?;
        if n == 0 {
            return Err(BulkError::Short);
        }
        hasher.update(&buf[..n]);
        part.write_all(&buf[..n]).await?;
        done += n as u64;
        progress(done);
    }
    part.flush().await?;
    let mut hash = [0u8; HASH_LEN];
    stream
        .read_exact(&mut hash)
        .await
        .map_err(|_| BulkError::Short)?;
    if stream.read(&mut [0u8; 1]).await? != 0 {
        return Err(BulkError::Long);
    }
    if hash != *hasher.finalize().as_bytes() {
        return Err(BulkError::Hash);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, size: u64) -> v1::FileEntry {
        v1::FileEntry {
            name: name.into(),
            size,
        }
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_path("photo.jpg"), Path::new("photo.jpg"));
        assert_eq!(
            clean_path("Trip/day 1/photo.jpg"),
            Path::new("Trip/day 1/photo.jpg")
        );
        assert_eq!(clean_path("../../etc/passwd"), Path::new("etc/passwd"));
        assert_eq!(clean_path("/abs/olute"), Path::new("abs/olute"));
        assert_eq!(
            clean_path("C:\\Windows\\x.dll"),
            Path::new("C:/Windows/x.dll")
        );
        assert_eq!(clean_path(".bashrc"), Path::new("bashrc"));
        assert_eq!(clean_path("a\u{0}b\nc. "), Path::new("abc"));
        assert_eq!(clean_path(".."), Path::new("file"));
        assert_eq!(clean_path(""), Path::new("file"));
        let deep = "d/".repeat(20) + "f";
        assert_eq!(clean_path(&deep).components().count(), MAX_DEPTH + 1);
        let long = format!("{}.tar.gz", "é".repeat(300));
        let cleaned = clean_name(&long).unwrap();
        assert!(
            cleaned.len() <= MAX_NAME && cleaned.ends_with(".gz"),
            "{cleaned}"
        );
    }

    #[test]
    fn offers_are_checked() {
        let ok = v1::FileOffer {
            transfer_id: vec![7; TRANSFER_ID_LEN],
            files: vec![entry("a.txt", 3), entry("../b", 4)],
        };
        let incoming = check_offer(&ok).unwrap();
        assert_eq!(incoming.total, 7);
        assert_eq!(incoming.files[1].0, Path::new("b"));
        let bad_id = v1::FileOffer {
            transfer_id: vec![7; 3],
            ..ok.clone()
        };
        assert_eq!(check_offer(&bad_id), Err(FileRefusal::Invalid));
        let overflow = v1::FileOffer {
            files: vec![entry("a", u64::MAX), entry("b", 1)],
            ..ok.clone()
        };
        assert_eq!(check_offer(&overflow), Err(FileRefusal::Invalid));
        let empty = v1::FileOffer {
            files: vec![],
            ..ok
        };
        assert_eq!(check_offer(&empty), Err(FileRefusal::Invalid));
        assert!(fits(10, KEEP_FREE + 10));
        assert!(!fits(11, KEEP_FREE + 10));
    }

    #[test]
    fn big_selections_split() {
        let files: Vec<_> = (0..2500).map(|i| entry(&format!("f{i}"), 1)).collect();
        let offers = offers(files);
        assert_eq!(
            offers.iter().map(|o| o.files.len()).collect::<Vec<_>>(),
            [1000, 1000, 500]
        );
        assert_ne!(offers[0].transfer_id, offers[1].transfer_id);
        let long: Vec<_> = (0..900)
            .map(|i| entry(&format!("{i}{}", "x".repeat(1000)), 1))
            .collect();
        for offer in self::offers(long) {
            assert!(check_offer(&offer).is_ok());
        }
    }

    #[test]
    fn finished_files_never_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let rel = Path::new("photo.jpg");
        assert_eq!(unique_path(dir.path(), rel), dir.path().join("photo.jpg"));
        std::fs::write(dir.path().join("photo.jpg"), b"x").unwrap();
        std::fs::write(dir.path().join("photo (1).jpg"), b"x").unwrap();
        assert_eq!(
            unique_path(dir.path(), rel),
            dir.path().join("photo (2).jpg")
        );
        std::fs::write(dir.path().join("README"), b"x").unwrap();
        assert_eq!(
            unique_path(dir.path(), Path::new("README")),
            dir.path().join("README (1)")
        );
        let part = part_path(dir.path(), Path::new("Trip/a.jpg"), &[0xab; 16]);
        assert_eq!(part, dir.path().join("Trip/.a.jpg.abababab.tawam-part"));
    }

    async fn round_trip(data: &[u8], offset: u64) -> (Result<(), BulkError>, Vec<u8>) {
        let (mut tx, mut rx) = tokio::io::duplex(64 * 1024);
        let header = v1::BulkHeader {
            transfer_id: vec![1; 16],
            index: 2,
            offset,
            ..Default::default()
        };
        let sent = data.to_vec();
        let size = data.len() as u64;
        let sender = tokio::spawn(async move {
            write_header(&mut tx, &header).await.unwrap();
            send_file(&mut tx, &mut sent.as_slice(), offset, size, |_| {})
                .await
                .unwrap();
        });
        let got = read_header(&mut rx).await.unwrap();
        assert_eq!((got.index, got.offset), (2, offset));
        // A std cursor stands in for the part file (tokio reads, writes and seeks it).
        let mut part = std::io::Cursor::new(data[..offset as usize].to_vec());
        part.set_position(offset);
        let mut last = 0;
        let result = receive_file(&mut rx, &mut part, offset, size, |n| last = n).await;
        sender.await.unwrap();
        if result.is_ok() {
            assert_eq!(last, size.max(offset));
        }
        (result, part.into_inner())
    }

    #[tokio::test]
    async fn files_go_over_bulk_streams_and_resume() {
        let data: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
        let (result, got) = round_trip(&data, 0).await;
        result.unwrap();
        assert_eq!(got, data);
        let (result, got) = round_trip(&data, 600_001).await;
        result.unwrap();
        assert_eq!(got, data, "resumed");
        let (result, got) = round_trip(b"", 0).await;
        result.unwrap();
        assert!(got.is_empty());
    }

    #[tokio::test]
    async fn damage_is_caught() {
        let data = vec![5u8; 10_000];
        // The receiver's kept part differs from the sender's file.
        let (mut tx, mut rx) = tokio::io::duplex(64 * 1024);
        let sent = data.clone();
        tokio::spawn(async move {
            send_file(&mut tx, &mut sent.as_slice(), 100, 10_000, |_| {})
                .await
                .unwrap();
        });
        let mut part = std::io::Cursor::new(vec![9u8; 100]);
        part.set_position(100);
        let result = receive_file(&mut rx, &mut part, 100, 10_000, |_| {}).await;
        assert!(matches!(result, Err(BulkError::Hash)), "{result:?}");

        // The file is shorter than offered.
        let (mut tx, _rx) = tokio::io::duplex(64 * 1024);
        let result = send_file(&mut tx, &mut [1u8; 10].as_slice(), 0, 20, |_| {}).await;
        assert!(matches!(result, Err(BulkError::Short)));

        // The stream ends early.
        let (mut tx, mut rx) = tokio::io::duplex(64 * 1024);
        tx.write_all(&[1u8; 10]).await.unwrap();
        drop(tx);
        let mut part = std::io::Cursor::new(Vec::new());
        let result = receive_file(&mut rx, &mut part, 0, 20, |_| {}).await;
        assert!(matches!(result, Err(BulkError::Short)));
    }
}
