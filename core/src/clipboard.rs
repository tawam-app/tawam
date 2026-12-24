//! Clipboard sync rules shared by phone and desktop (docs/protocol.md,
//! "Delivery"): what to send, what to drop as an echo, and the copy to send
//! on reconnect. Reading and writing the actual clipboard is platform code.
//!
//! Text goes as a `ClipboardSet` message; an image on a bulk stream of its own
//! ([`send_image`], [`read_bulk`]), as it can be bigger than a control frame.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quinn::{RecvStream, SendStream};

use crate::files::{self, BulkError};
use crate::protocol::{Body, v1};
use crate::settings::Settings;
use crate::transfer::HEADER_TIMEOUT;

/// Longer texts aren't synced.
pub const MAX_TEXT: usize = 256 * 1024;

/// Bigger images aren't synced.
pub const MAX_IMAGE: usize = 32 * 1024 * 1024;

/// Image types synced, most preferred first.
pub const IMAGE_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/// A copy made while disconnected is sent on reconnect only if it's this fresh.
pub const RESEND_WITHIN: Duration = Duration::from_secs(5 * 60);

/// What's on a clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clip {
    Text(String),
    Image(Image),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// One of [`IMAGE_MIMES`].
    pub mime: String,
    pub bytes: Arc<[u8]>,
}

impl Clip {
    /// Something this side may send or take: not empty, not too big, an
    /// image type we know.
    pub fn is_valid(&self) -> bool {
        match self {
            Clip::Text(text) => !text.is_empty() && text.len() <= MAX_TEXT,
            Clip::Image(image) => {
                IMAGE_MIMES.contains(&image.mime.as_str())
                    && !image.bytes.is_empty()
                    && image.bytes.len() <= MAX_IMAGE
            }
        }
    }

    /// Size in bytes, for logs.
    pub fn len(&self) -> usize {
        match self {
            Clip::Text(text) => text.len(),
            Clip::Image(image) => image.bytes.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// "text" or "image", for logs.
    pub fn kind(&self) -> &'static str {
        match self {
            Clip::Text(_) => "text",
            Clip::Image(_) => "image",
        }
    }

    fn hash(&self) -> u64 {
        let mut h = DefaultHasher::new();
        match self {
            Clip::Text(text) => text.hash(&mut h),
            Clip::Image(image) => image.bytes.hash(&mut h),
        }
        h.finish()
    }
}

/// One device's side of clipboard sync.
#[derive(Default)]
pub struct ClipboardSync {
    /// Hash of the last clip copied here or received, to drop repeats and echoes.
    last: Option<u64>,
    /// A copy that couldn't be sent yet, when it was made, and whether the
    /// user sent it on purpose.
    unsent: Option<(Clip, Instant, bool)>,
}

impl ClipboardSync {
    /// Something was copied on this device. Returns what to send now if
    /// `connected`; otherwise it's kept for [`Self::on_connect`]. Empty,
    /// oversized and repeated clips give `None`, unless `explicit` (the user
    /// asked to send it), which skips the repeat check.
    pub fn copied(&mut self, clip: Clip, connected: bool, explicit: bool) -> Option<Clip> {
        if !clip.is_valid() {
            return None;
        }
        let new = self.note(&clip);
        if !new && !explicit {
            return None;
        }
        if connected {
            self.unsent = None;
            Some(clip)
        } else {
            self.unsent = Some((clip, Instant::now(), explicit));
            None
        }
    }

    /// The other device sent its clipboard. Returns what to put on this
    /// device's clipboard: `None` if malformed or the same as the last one,
    /// unless `manual` (its user sent it on purpose).
    pub fn received(&mut self, clip: Clip, manual: bool) -> Option<Clip> {
        if !clip.is_valid() {
            return None;
        }
        // Newer than anything we were holding back.
        self.unsent = None;
        (self.note(&clip) || manual).then_some(clip)
    }

    /// This device's clipboard now holds `clip` without its user copying it
    /// here (another device sent it): it isn't sent from here as a copy, and
    /// what was waiting is older than it.
    pub fn noted(&mut self, clip: &Clip) {
        self.note(clip);
        self.unsent = None;
    }

    /// Whether a copy is waiting for [`Self::on_connect`].
    pub fn has_unsent(&self) -> bool {
        self.unsent.is_some()
    }

    /// Just connected: the copy made while away, if still fresh, and whether
    /// the user sent it on purpose.
    pub fn on_connect(&mut self) -> Option<(Clip, bool)> {
        let (clip, at, explicit) = self.unsent.take()?;
        (at.elapsed() < RESEND_WITHIN).then_some((clip, explicit))
    }

    /// Remembers `clip`; true if it differs from the last one.
    fn note(&mut self, clip: &Clip) -> bool {
        let hash = clip.hash();
        self.last.replace(hash) != Some(hash)
    }
}

/// The message that carries a text clip; `manual` if the user sent it on
/// purpose.
pub fn text_body(text: String, manual: bool) -> Body {
    Body::ClipboardSet(v1::ClipboardSet { text, manual })
}

/// What a received `ClipboardSet` holds, and whether its user sent it on
/// purpose.
pub fn from_set(set: v1::ClipboardSet) -> (Clip, bool) {
    (Clip::Text(set.text), set.manual)
}

/// The message that tells the other device this one's clipboard switches.
pub fn settings_body(settings: &Settings) -> Body {
    Body::ClipboardSettings(v1::ClipboardSettings {
        send: settings.clipboard_send,
        receive: settings.clipboard_receive,
        changed_at_ms: settings.clipboard_changed_ms,
    })
}

/// The other device's clipboard switches came: takes them, mirrored (what it
/// sends, this one receives), if they changed after this device's own.
/// Returns whether anything changed.
pub fn apply_settings(settings: &mut Settings, theirs: &v1::ClipboardSettings) -> bool {
    if theirs.changed_at_ms <= settings.clipboard_changed_ms {
        return false;
    }
    settings.clipboard_send = theirs.receive;
    settings.clipboard_receive = theirs.send;
    settings.clipboard_changed_ms = theirs.changed_at_ms;
    true
}

/// Sends `image` on a bulk stream just opened to the peer, and finishes it;
/// `manual` if the user sent it on purpose.
pub async fn send_image(
    mut stream: SendStream,
    image: &Image,
    manual: bool,
) -> Result<(), BulkError> {
    let size = image.bytes.len() as u64;
    let header = v1::BulkHeader {
        clipboard_image: Some(v1::ClipboardImage {
            mime: image.mime.clone(),
            size,
            manual,
        }),
        ..Default::default()
    };
    files::write_header(&mut stream, &header).await?;
    files::send_file(&mut stream, &mut &image.bytes[..], 0, size, |_| {}).await?;
    stream.finish().map_err(|e| BulkError::Io(e.into()))?;
    Ok(())
}

/// What came on a bulk stream from the peer.
pub enum Bulk {
    /// A file's stream, for the transfer engine
    /// ([`Transfers::header`](crate::transfer::Transfers::header)).
    File(v1::BulkHeader, RecvStream),
    /// A copied image, all in and checked, and whether its user sent it on
    /// purpose.
    Image(Image, bool),
    /// A media stream (screen mirroring), its packets still to read
    /// ([`media::receive`](crate::media::receive)).
    Media(v1::MediaHeader, RecvStream),
}

/// Reads what a bulk stream from the peer is: a file's header, or a whole
/// clipboard image. `None` if it's neither, damaged or too slow; the stream
/// is turned down then.
pub async fn read_bulk(mut stream: RecvStream) -> Option<Bulk> {
    let header = match tokio::time::timeout(HEADER_TIMEOUT, files::read_header(&mut stream)).await {
        Ok(Ok(header)) => header,
        _ => return refuse(stream),
    };
    if let Some(media) = header.media {
        return Some(Bulk::Media(media, stream));
    }
    let Some(info) = header.clipboard_image.clone() else {
        return Some(Bulk::File(header, stream));
    };
    if !IMAGE_MIMES.contains(&info.mime.as_str()) || info.size == 0 || info.size > MAX_IMAGE as u64
    {
        return refuse(stream);
    }
    let mut bytes = Cursor::new(Vec::with_capacity(info.size as usize));
    match files::receive_file(&mut stream, &mut bytes, 0, info.size, |_| {}).await {
        Ok(()) => Some(Bulk::Image(
            Image {
                mime: info.mime,
                bytes: bytes.into_inner().into(),
            },
            info.manual,
        )),
        Err(_) => refuse(stream),
    }
}

fn refuse(mut stream: RecvStream) -> Option<Bulk> {
    let _ = stream.stop(quinn::VarInt::from_u32(v1::ErrorCode::Rejected as u32));
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(clip: Option<Clip>) -> Option<String> {
        match clip {
            Some(Clip::Text(text)) => Some(text),
            _ => None,
        }
    }

    fn t(text: &str) -> Clip {
        Clip::Text(text.into())
    }

    fn image(mime: &str, bytes: &[u8]) -> Clip {
        Clip::Image(Image {
            mime: mime.into(),
            bytes: bytes.into(),
        })
    }

    #[test]
    fn a_noted_clip_is_not_sent_as_a_copy() {
        let mut sync = ClipboardSync::default();
        let waiting = Clip::Text("waiting".into());
        let elsewhere = Clip::Text("from another device".into());
        assert_eq!(sync.copied(waiting, false, false), None);
        sync.noted(&elsewhere);
        // What was waiting is older than what's on the clipboard now.
        assert_eq!(sync.on_connect(), None);
        assert_eq!(sync.copied(elsewhere.clone(), true, false), None);
        // Sending it on purpose still works.
        assert_eq!(sync.copied(elsewhere.clone(), true, true), Some(elsewhere));
    }

    #[test]
    fn sends_new_copies_once() {
        let mut sync = ClipboardSync::default();
        assert_eq!(text(sync.copied(t("a"), true, false)), Some("a".into()));
        assert_eq!(sync.copied(t("a"), true, false), None);
        assert_eq!(
            text(sync.copied(t("a"), true, true)),
            Some("a".into()),
            "explicit"
        );
        assert_eq!(sync.copied(t(""), true, true), None);
        assert_eq!(sync.copied(t(&"x".repeat(MAX_TEXT + 1)), true, true), None);
    }

    #[test]
    fn images_follow_the_same_rules() {
        let mut sync = ClipboardSync::default();
        let png = image("image/png", b"PNG...");
        assert_eq!(sync.copied(png.clone(), true, false), Some(png.clone()));
        assert_eq!(sync.copied(png.clone(), true, false), None, "repeat");
        assert_eq!(sync.received(png.clone(), false), None, "echo");
        assert_eq!(sync.copied(image("image/png", b""), true, true), None);
        assert_eq!(sync.copied(image("image/tiff", b"II*"), true, true), None);
        let huge = image("image/png", &vec![0; MAX_IMAGE + 1]);
        assert_eq!(sync.copied(huge, true, true), None);
        // Text after an image is new, even if its bytes match.
        assert!(sync.copied(t("PNG..."), true, false).is_some());
    }

    #[test]
    fn received_text_is_not_sent_back() {
        let mut sync = ClipboardSync::default();
        assert_eq!(
            text(sync.received(t("from phone"), false)),
            Some("from phone".into())
        );
        assert_eq!(sync.received(t("from phone"), false), None);
        // Sent again on purpose: it goes on the clipboard again.
        assert_eq!(
            text(sync.received(t("from phone"), true)),
            Some("from phone".into())
        );
        // Our clipboard watcher then sees the text we just set.
        assert_eq!(sync.copied(t("from phone"), true, false), None);
    }

    #[test]
    fn copy_made_while_away_goes_on_reconnect() {
        let mut sync = ClipboardSync::default();
        assert_eq!(sync.copied(t("one"), false, false), None);
        assert_eq!(sync.copied(t("two"), false, false), None);
        assert_eq!(
            sync.on_connect(),
            Some((t("two"), false)),
            "only the latest"
        );
        assert_eq!(sync.on_connect(), None);

        sync.copied(t("sent on purpose"), false, true);
        assert_eq!(sync.on_connect(), Some((t("sent on purpose"), true)));

        sync.copied(t("three"), false, false);
        sync.received(t("newer from the other side"), false);
        assert_eq!(sync.on_connect(), None, "superseded");
    }

    #[test]
    fn stale_copies_are_not_resent() {
        let mut sync = ClipboardSync::default();
        sync.copied(t("old"), false, false);
        let (_, at, _) = sync.unsent.as_mut().unwrap();
        *at = Instant::now().checked_sub(RESEND_WITHIN).unwrap();
        assert_eq!(sync.on_connect(), None);
    }

    #[test]
    fn settings_follow_the_later_change_mirrored() {
        let mut phone = Settings::default();
        let mut desktop = Settings {
            clipboard_send: false,
            clipboard_receive: true,
            clipboard_changed_ms: 2_000,
            ..Settings::default()
        };
        let Body::ClipboardSettings(from_desktop) = settings_body(&desktop) else {
            unreachable!()
        };
        assert!(apply_settings(&mut phone, &from_desktop));
        assert!(phone.clipboard_send, "the desktop receives");
        assert!(!phone.clipboard_receive, "the desktop doesn't send");
        assert_eq!(phone.clipboard_changed_ms, 2_000);
        // The same again, or an older change, changes nothing.
        assert!(!apply_settings(&mut phone, &from_desktop));
        let Body::ClipboardSettings(mut older) = settings_body(&phone) else {
            unreachable!()
        };
        older.changed_at_ms = 1_000;
        assert!(!apply_settings(&mut desktop, &older));
        // Never changed anywhere: nothing to take.
        let mut fresh = Settings::default();
        let never = v1::ClipboardSettings::default();
        assert!(!apply_settings(&mut fresh, &never));
        assert_eq!(fresh, Settings::default());
    }
}
