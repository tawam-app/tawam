//! The macOS pasteboard, watched by polling `changeCount` (macOS has no
//! change event a background daemon can use).
//!
//! Text is `public.utf8-plain-text`. Images go out as PNG; a TIFF-only copy
//! is converted. Password managers mark secrets with
//! `org.nspasteboard.ConcealedType`; transient copies with
//! `org.nspasteboard.TransientType`. Those are never read.
//!
//! Echo prevention as on the other platforms: what we set carries a private
//! type ([`MARKER`]), and repeats are dropped by hash.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use objc2::AnyThread;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSPasteboard, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};
use tawam_core::clipboard::{Clip, IMAGE_MIMES, MAX_IMAGE};

use super::{MAX_TEXT, OnChange, Recent, deliver};

/// Offered alongside our own copies so we can tell them apart.
const MARKER: &str = "application/x-tawam-origin";
/// Password managers (1Password and others) put this on secrets.
const CONCEALED: &str = "org.nspasteboard.ConcealedType";
/// Transient copies (clipboard managers, password fillers).
const TRANSIENT: &str = "org.nspasteboard.TransientType";
/// How often `changeCount` is read.
const POLL: Duration = Duration::from_millis(250);

pub struct Clipboard {
    recent: Arc<Recent>,
    pending: Arc<Mutex<Option<Clip>>>,
}

impl Clipboard {
    pub(super) fn watch(on_change: OnChange) -> Result<Self, String> {
        let recent = Arc::new(Recent::default());
        let pending = Arc::new(Mutex::new(None));
        // What's there at startup is remembered, not reported.
        read_now(&recent, &on_change, true);
        {
            let recent = recent.clone();
            let pending = pending.clone();
            std::thread::Builder::new()
                .name("clipboard".into())
                .spawn(move || watch_loop(recent, pending, on_change))
                .map_err(|e| e.to_string())?;
        }
        Ok(Self { recent, pending })
    }

    pub(super) fn current(&self) -> Option<Clip> {
        self.recent.current()
    }

    pub(super) fn set(&self, clip: Clip) {
        *self.pending.lock().unwrap() = Some(clip);
    }
}

fn watch_loop(recent: Arc<Recent>, pending: Arc<Mutex<Option<Clip>>>, on_change: OnChange) {
    let mut last = change_count();
    loop {
        std::thread::sleep(POLL);
        if let Some(clip) = pending.lock().unwrap().take() {
            write_clip(&clip);
            last = change_count();
            note_own(&recent, &clip);
            continue;
        }
        let now = change_count();
        if now != last {
            last = now;
            read_now(&recent, &on_change, false);
        }
    }
}

fn change_count() -> isize {
    autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount())
}

fn read_now(recent: &Recent, on_change: &OnChange, initial: bool) {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        let types = type_names(&pasteboard);
        match verdict(&types) {
            Verdict::Ours => {}
            Verdict::Secret | Verdict::Neither => recent.keep(None),
            Verdict::Text => {
                if let Some(text) = string_for(&pasteboard, "public.utf8-plain-text")
                    .or_else(|| string_for_ns(&pasteboard))
                {
                    if text.len() <= MAX_TEXT {
                        deliver(
                            on_change,
                            recent,
                            "text/plain".into(),
                            false,
                            text.into_bytes(),
                            initial,
                        );
                    } else {
                        recent.keep(None);
                    }
                } else {
                    recent.keep(None);
                }
            }
            Verdict::Image(mime) => {
                if let Some(bytes) = image_bytes(&pasteboard, &mime)
                    && bytes.len() <= MAX_IMAGE
                {
                    deliver(on_change, recent, mime, true, bytes, initial);
                } else {
                    recent.keep(None);
                }
            }
        }
    });
}

fn note_own(recent: &Recent, clip: &Clip) {
    let bytes = match clip {
        Clip::Text(t) => t.as_bytes(),
        Clip::Image(i) => &i.bytes,
    };
    recent.note(bytes);
    recent.keep(Some(clip.clone()));
}

fn write_clip(clip: &Clip) {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        let marker = NSString::from_str(MARKER);
        match clip {
            Clip::Text(text) => {
                // SAFETY: AppKit constants, valid for the process; declareTypes
                // takes ownership of the listed types until the next clear.
                unsafe {
                    let types = NSArray::from_slice(&[NSPasteboardTypeString, &*marker]);
                    pasteboard.clearContents();
                    let _ = pasteboard.declareTypes_owner(&types, None);
                    let _ = pasteboard
                        .setString_forType(&NSString::from_str(text), NSPasteboardTypeString);
                    let _ = pasteboard.setData_forType(Some(&NSData::new()), &marker);
                }
            }
            Clip::Image(image) => {
                // PNG is what every Mac app pastes; a phone may send others.
                let data = NSData::with_bytes(&image.bytes);
                let data = if image.mime == "image/png" {
                    data
                } else {
                    let Some(png) = tiff_or_image_to_png(&data) else {
                        return;
                    };
                    NSData::with_bytes(&png)
                };
                // SAFETY: as for text.
                unsafe {
                    let types = NSArray::from_slice(&[NSPasteboardTypePNG, &*marker]);
                    pasteboard.clearContents();
                    let _ = pasteboard.declareTypes_owner(&types, None);
                    let _ = pasteboard.setData_forType(Some(&data), NSPasteboardTypePNG);
                    let _ = pasteboard.setData_forType(Some(&NSData::new()), &marker);
                }
            }
        }
    });
}

fn type_names(pasteboard: &NSPasteboard) -> Vec<String> {
    let Some(types) = pasteboard.types() else {
        return Vec::new();
    };
    types.to_vec().iter().map(|t| t.to_string()).collect()
}

fn string_for(pasteboard: &NSPasteboard, ty: &str) -> Option<String> {
    pasteboard
        .stringForType(&NSString::from_str(ty))
        .map(|s| s.to_string())
}

fn string_for_ns(pasteboard: &NSPasteboard) -> Option<String> {
    pasteboard
        .stringForType(unsafe { NSPasteboardTypeString })
        .map(|s| s.to_string())
}

fn image_bytes(pasteboard: &NSPasteboard, mime: &str) -> Option<Vec<u8>> {
    if mime == "image/png" {
        // SAFETY: AppKit constant.
        return pasteboard
            .dataForType(unsafe { NSPasteboardTypePNG })
            .map(|d| d.to_vec());
    }
    // TIFF (and other image types AppKit can read) become PNG.
    // SAFETY: AppKit constant.
    let data = pasteboard
        .dataForType(unsafe { NSPasteboardTypeTIFF })
        .or_else(|| {
            IMAGE_MIMES.iter().find_map(|m| {
                let uti = mime_to_uti(m)?;
                pasteboard.dataForType(&NSString::from_str(uti))
            })
        })?;
    tiff_or_image_to_png(&data)
}

fn mime_to_uti(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "image/png" => "public.png",
        "image/jpeg" => "public.jpeg",
        "image/gif" => "com.compuserve.gif",
        "image/webp" => "org.webmproject.webp",
        _ => return None,
    })
}

fn tiff_or_image_to_png(data: &NSData) -> Option<Vec<u8>> {
    let image = NSImage::initWithData(NSImage::alloc(), data)?;
    let tiff = image.TIFFRepresentation()?;
    let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
    let empty = NSDictionary::new();
    // SAFETY: empty properties dict is valid for PNG.
    let png =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &empty) }?;
    Some(png.to_vec())
}

/// What a copy's types mean.
#[derive(Debug, PartialEq)]
pub(crate) enum Verdict {
    Text,
    Image(String),
    Ours,
    Secret,
    Neither,
}

/// Whether `types` are ours, a secret, text, an image, or nothing we read.
pub(crate) fn verdict(types: &[String]) -> Verdict {
    if types.iter().any(|t| t == MARKER) {
        return Verdict::Ours;
    }
    if types.iter().any(|t| t == CONCEALED || t == TRANSIENT) {
        return Verdict::Secret;
    }
    if types
        .iter()
        .any(|t| t == "public.utf8-plain-text" || t == "NSStringPboardType" || t == "public.text")
    {
        return Verdict::Text;
    }
    if types.iter().any(|t| t == "public.png") {
        return Verdict::Image("image/png".into());
    }
    if types.iter().any(|t| t == "public.jpeg") {
        return Verdict::Image("image/jpeg".into());
    }
    if types
        .iter()
        .any(|t| t == "public.tiff" || t == "NeXT TIFF v4.0 pasteboard type")
    {
        return Verdict::Image("image/png".into());
    }
    Verdict::Neither
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn text_wins_over_an_image() {
        assert_eq!(
            verdict(&types(&["public.png", "public.utf8-plain-text"])),
            Verdict::Text
        );
    }

    #[test]
    fn skips_our_own_and_secrets() {
        assert_eq!(
            verdict(&types(&["public.utf8-plain-text", MARKER])),
            Verdict::Ours
        );
        assert_eq!(
            verdict(&types(&["public.utf8-plain-text", CONCEALED])),
            Verdict::Secret
        );
        assert_eq!(
            verdict(&types(&["public.utf8-plain-text", TRANSIENT])),
            Verdict::Secret
        );
    }

    #[test]
    fn reads_png_and_tiff() {
        assert_eq!(
            verdict(&types(&["public.png"])),
            Verdict::Image("image/png".into())
        );
        assert_eq!(
            verdict(&types(&["public.tiff"])),
            Verdict::Image("image/png".into())
        );
        assert_eq!(verdict(&types(&["public.html"])), Verdict::Neither);
    }
}
