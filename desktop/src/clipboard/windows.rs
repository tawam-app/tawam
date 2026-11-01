//! The Windows clipboard, watched with `AddClipboardFormatListener` from a
//! hidden message-only window on a thread of its own.
//!
//! Text is `CF_UNICODETEXT`. Images go out as PNG: the registered "PNG"
//! format when the copying app offers it (browsers, Office, Snipping Tool),
//! else the `CF_DIB` bitmap every app offers, converted. Images we set offer
//! both, so apps that only paste bitmaps take them too.
//!
//! Echo prevention as on Linux: what we set carries a private format
//! ([`MARKER_FORMAT`]), and repeats are dropped by hash. Password managers
//! (KeePassXC, 1Password, Bitwarden) mark secrets with
//! `ExcludeClipboardContentFromMonitorProcessing`; those are never read.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use tawam_core::clipboard::{Clip, MAX_IMAGE};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{BI_BITFIELDS, BI_RGB, BITMAPINFOHEADER};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
    PostMessageW, RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLIPBOARDUPDATE,
    WNDCLASSW,
};
use windows::core::{PCWSTR, w};

use super::{MAX_TEXT, OnChange, Recent, deliver};

/// Our own copies carry this (empty) format.
const MARKER_FORMAT: PCWSTR = w!("Tawam.Origin");
/// Set by password managers on secrets.
const SECRET_FORMAT: PCWSTR = w!("ExcludeClipboardContentFromMonitorProcessing");
/// Browsers, Office and the Snipping Tool offer images in this too.
const PNG_FORMAT: PCWSTR = w!("PNG");

/// Posted to the window to put [`Clipboard::pending`] on the clipboard: the
/// clipboard belongs to a window, and ours lives on its own thread.
const WM_SET: u32 = WM_APP + 1;

/// Other apps hold the clipboard briefly while they write it; try this often.
const OPEN_TRIES: u32 = 10;

/// Larger images from a phone aren't offered as a bitmap ([`png_to_dib`]):
/// a PNG's size is whatever its header says, and a few bytes can claim any.
/// 64 megapixels, twice an 8K screenshot.
const MAX_PIXELS: u64 = 64 << 20;
/// Nor ones taking more than this to decode; the decoder's own buffers are
/// held to it too.
const MAX_DECODED: usize = 256 << 20;

pub struct Clipboard {
    /// The message-only window, as an integer (`HWND` isn't `Send`).
    window: isize,
    recent: Arc<Recent>,
    pending: Arc<Mutex<Option<Clip>>>,
}

/// The formats, registered by name once.
#[derive(Clone, Copy)]
struct Formats {
    marker: u32,
    secret: u32,
    png: u32,
}

struct Watcher {
    window: HWND,
    formats: Formats,
    on_change: OnChange,
    recent: Arc<Recent>,
    pending: Arc<Mutex<Option<Clip>>>,
}

thread_local! {
    /// The clipboard thread's watcher, for the window procedure.
    static WATCHER: RefCell<Option<Watcher>> = const { RefCell::new(None) };
}

impl Clipboard {
    pub(super) fn watch(on_change: OnChange) -> Result<Self, String> {
        let recent = Arc::new(Recent::default());
        let pending = Arc::new(Mutex::new(None));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        {
            let recent = recent.clone();
            let pending = pending.clone();
            std::thread::Builder::new()
                .name("clipboard".into())
                .spawn(move || {
                    let window = match create_window() {
                        Ok(window) => window,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    let formats = unsafe {
                        Formats {
                            marker: RegisterClipboardFormatW(MARKER_FORMAT),
                            secret: RegisterClipboardFormatW(SECRET_FORMAT),
                            png: RegisterClipboardFormatW(PNG_FORMAT),
                        }
                    };
                    let watcher = Watcher {
                        window,
                        formats,
                        on_change,
                        recent,
                        pending,
                    };
                    // What's there at startup is remembered, not reported.
                    watcher.read(true);
                    WATCHER.with(|w| *w.borrow_mut() = Some(watcher));
                    let _ = ready_tx.send(Ok(window.0 as isize));
                    let mut msg = MSG::default();
                    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                        unsafe { DispatchMessageW(&msg) };
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        let window = ready_rx
            .recv()
            .map_err(|_| "clipboard thread ended".to_string())??;
        Ok(Self {
            window,
            recent,
            pending,
        })
    }

    pub(super) fn current(&self) -> Option<Clip> {
        self.recent.current()
    }

    pub(super) fn set(&self, clip: Clip) {
        *self.pending.lock().unwrap() = Some(clip);
        let window = HWND(self.window as *mut _);
        let _ = unsafe { PostMessageW(Some(window), WM_SET, WPARAM(0), LPARAM(0)) };
    }
}

fn create_window() -> Result<HWND, String> {
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let class = w!("TawamClipboard");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("Tawam clipboard"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|e| format!("clipboard window: {e}"))?;
        AddClipboardFormatListener(window).map_err(|e| format!("clipboard listener: {e}"))?;
        Ok(window)
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            WATCHER.with(|w| {
                if let Some(watcher) = w.borrow().as_ref() {
                    watcher.read(false);
                }
            });
            LRESULT(0)
        }
        WM_SET => {
            WATCHER.with(|w| {
                if let Some(watcher) = w.borrow().as_ref() {
                    let clip = watcher.pending.lock().unwrap().take();
                    if let Some(clip) = clip {
                        watcher.write(clip);
                    }
                }
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
}

impl Watcher {
    /// The clipboard changed (or it's startup): report what's on it.
    fn read(&self, initial: bool) {
        let available = |format: u32| unsafe { IsClipboardFormatAvailable(format).is_ok() };
        // Ours, just set: already kept. At startup it's from an earlier run,
        // and still what's on the clipboard.
        if available(self.formats.marker) && !initial {
            return;
        }
        if available(self.formats.secret) {
            self.recent.keep(None);
            return;
        }
        let Some(_open) = Opened::new(self.window) else {
            return;
        };
        let found = if available(CF_UNICODETEXT.0 as u32) {
            read_global(CF_UNICODETEXT.0 as u32, MAX_TEXT * 2)
                .and_then(|bytes| utf16_text(&bytes))
                .map(|text| ("text/plain".to_string(), false, text.into_bytes()))
        } else if available(self.formats.png) {
            read_global(self.formats.png, MAX_IMAGE)
                .filter(|b| b.starts_with(b"\x89PNG\r\n\x1a\n"))
                .map(|png| ("image/png".to_string(), true, png))
        } else if available(CF_DIB.0 as u32) {
            read_global(CF_DIB.0 as u32, MAX_IMAGE * 4)
                .and_then(|dib| dib_to_png(&dib))
                .filter(|png| png.len() <= MAX_IMAGE)
                .map(|png| ("image/png".to_string(), true, png))
        } else {
            None
        };
        match found {
            Some((mime, image, bytes)) => {
                deliver(&self.on_change, &self.recent, mime, image, bytes, initial)
            }
            None => self.recent.keep(None),
        }
    }

    /// Puts `clip` on the clipboard, marked as ours.
    fn write(&self, clip: Clip) {
        self.recent.keep(Some(clip.clone()));
        let Some(_open) = Opened::new(self.window) else {
            return;
        };
        if unsafe { EmptyClipboard() }.is_err() {
            return;
        }
        match &clip {
            Clip::Text(text) => {
                self.recent.note(text.as_bytes());
                let mut wide: Vec<u16> = text.encode_utf16().collect();
                wide.push(0);
                let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
                put(CF_UNICODETEXT.0 as u32, &bytes);
            }
            Clip::Image(image) => {
                self.recent.note(&image.bytes);
                if image.mime == "image/png" {
                    put(self.formats.png, &image.bytes);
                    if let Some(dib) = png_to_dib(&image.bytes) {
                        put(CF_DIB.0 as u32, &dib);
                    }
                }
            }
        }
        put(self.formats.marker, &[0]);
    }
}

/// The clipboard, open for this window until dropped.
struct Opened;

impl Opened {
    fn new(window: HWND) -> Option<Self> {
        for _ in 0..OPEN_TRIES {
            if unsafe { OpenClipboard(Some(window)) }.is_ok() {
                return Some(Self);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        None
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

/// The bytes of clipboard format `format`, if there and at most `max` long.
fn read_global(format: u32, max: usize) -> Option<Vec<u8>> {
    unsafe {
        let handle = GetClipboardData(format).ok()?;
        let global = HGLOBAL(handle.0);
        let size = GlobalSize(global);
        if size == 0 || size > max {
            return None;
        }
        let ptr = GlobalLock(global) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
        let _ = GlobalUnlock(global);
        Some(bytes)
    }
}

/// Hands `bytes` to the clipboard as `format`.
fn put(format: u32, bytes: &[u8]) {
    unsafe {
        let Ok(global) = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) else {
            return;
        };
        let ptr = GlobalLock(global) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(global));
            return;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(global);
        // On success the clipboard owns it; otherwise it's ours to free.
        if SetClipboardData(format, Some(HANDLE(global.0))).is_err() {
            let _ = GlobalFree(Some(global));
        }
    }
}

/// `CF_UNICODETEXT` bytes (UTF-16LE, NUL-terminated) as a string; `None` if
/// empty or too long.
fn utf16_text(bytes: &[u8]) -> Option<String> {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&u| u != 0)
        .collect();
    let text = String::from_utf16_lossy(&units);
    (!text.is_empty() && text.len() <= MAX_TEXT).then_some(text)
}

/// A `CF_DIB` (a `BITMAPINFOHEADER` and its pixels) as a PNG. 24- and 32-bit
/// only, which is what screenshots and apps copy.
fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
    if dib.len() < header_size {
        return None;
    }
    let header: BITMAPINFOHEADER =
        unsafe { std::ptr::read_unaligned(dib.as_ptr() as *const BITMAPINFOHEADER) };
    let width = usize::try_from(header.biWidth).ok().filter(|&w| w > 0)?;
    let top_down = header.biHeight < 0;
    let height = header.biHeight.unsigned_abs() as usize;
    let bits = header.biBitCount as usize;
    let compression = header.biCompression;
    if height == 0 || !(bits == 24 || bits == 32) {
        return None;
    }
    if compression != BI_RGB.0 && !(compression == BI_BITFIELDS.0 && bits == 32) {
        return None;
    }
    // Three DWORD masks follow a plain BITMAPINFOHEADER with BI_BITFIELDS.
    let mut offset = header.biSize as usize;
    if compression == BI_BITFIELDS.0 && header.biSize as usize == header_size {
        offset += 12;
    }
    let stride = (width * bits).div_ceil(32) * 4;
    let pixels = dib.get(offset..offset.checked_add(stride.checked_mul(height)?)?)?;
    let mut rgba = Vec::with_capacity(width * height * 4);
    let mut any_alpha = false;
    for y in 0..height {
        let row = if top_down { y } else { height - 1 - y };
        let line = &pixels[row * stride..row * stride + width * bits / 8];
        for px in line.chunks_exact(bits / 8) {
            let alpha = if bits == 32 { px[3] } else { 255 };
            any_alpha |= alpha != 0;
            rgba.extend_from_slice(&[px[2], px[1], px[0], alpha]);
        }
    }
    // Most 32-bit bitmaps leave alpha at 0, meaning opaque.
    if bits == 32 && !any_alpha {
        rgba.as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p[3] = 255);
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
    }
    Some(out)
}

/// A PNG as a 32-bit bottom-up `CF_DIB`, for apps that only paste bitmaps.
/// `None`, logged, for one over [`MAX_PIXELS`] or [`MAX_DECODED`].
fn png_to_dib(png_bytes: &[u8]) -> Option<Vec<u8>> {
    let limits = png::Limits { bytes: MAX_DECODED };
    let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(png_bytes), limits);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = match decoder.read_info() {
        Ok(reader) => reader,
        Err(png::DecodingError::LimitsExceeded) => return too_large(),
        Err(_) => return None,
    };
    // The size is the header's say-so: checked before anything's allocated.
    let pixels = u64::from(reader.info().width) * u64::from(reader.info().height);
    let Some(size) = reader
        .output_buffer_size()
        .filter(|&size| pixels <= MAX_PIXELS && size <= MAX_DECODED)
    else {
        return too_large();
    };
    let mut buf = Vec::new();
    buf.try_reserve_exact(size).ok()?;
    buf.resize(size, 0);
    let info = reader.next_frame(&mut buf).ok()?;
    let (width, height) = (info.width as usize, info.height as usize);
    let channels = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::Rgb => 3,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Grayscale => 1,
        png::ColorType::Indexed => return None,
    };
    let header = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width as i32,
        biHeight: height as i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: (width * height * 4) as u32,
        ..Default::default()
    };
    let mut dib = Vec::new();
    dib.try_reserve_exact(header.biSize as usize + width * height * 4)
        .ok()?;
    dib.extend_from_slice(unsafe {
        std::slice::from_raw_parts(
            &header as *const BITMAPINFOHEADER as *const u8,
            header.biSize as usize,
        )
    });
    for y in (0..height).rev() {
        let line = &buf[y * info.line_size..y * info.line_size + width * channels];
        for px in line.chunks_exact(channels) {
            let (r, g, b, a) = match channels {
                4 => (px[0], px[1], px[2], px[3]),
                3 => (px[0], px[1], px[2], 255),
                2 => (px[0], px[0], px[0], px[1]),
                _ => (px[0], px[0], px[0], 255),
            };
            dib.extend_from_slice(&[b, g, r, a]);
        }
    }
    Some(dib)
}

/// [`png_to_dib`] refusing an image for its size.
fn too_large<T>() -> Option<T> {
    eprintln!("clipboard: image not offered as a bitmap: over 64 megapixels or 256 MB decoded");
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_survives_a_trip_through_a_bitmap() {
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 2, 2);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&[
                    255, 0, 0, 255, 0, 255, 0, 255, //
                    0, 0, 255, 255, 255, 255, 255, 128,
                ])
                .unwrap();
        }
        let dib = png_to_dib(&png_bytes).unwrap();
        let again = dib_to_png(&dib).unwrap();
        let dib_again = png_to_dib(&again).unwrap();
        assert_eq!(dib, dib_again);
    }

    #[test]
    fn png_claiming_terabytes_is_refused() {
        // A header saying 10000 × 2000000000 RGBA (80 TB), and an empty
        // zlib stream: 68 bytes.
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 10_000, 2_000_000_000);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_chunk(
                    png::chunk::IDAT,
                    &[
                        0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01,
                    ],
                )
                .unwrap();
        }
        assert!(png_to_dib(&png_bytes).is_none());
    }

    #[test]
    fn png_over_64_megapixels_is_refused() {
        // One bit a pixel: 64 MB decoded, but its bitmap would take 256.
        let (width, height) = (8193, 8193);
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, width, height);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::One);
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&vec![0; (width as usize).div_ceil(8) * height as usize])
                .unwrap();
        }
        assert!(png_to_dib(&png_bytes).is_none());
    }

    #[test]
    fn text_stops_at_nul() {
        let bytes: Vec<u8> = "hi\0junk"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert_eq!(utf16_text(&bytes).as_deref(), Some("hi"));
        assert_eq!(utf16_text(&[0, 0]), None);
    }
}
