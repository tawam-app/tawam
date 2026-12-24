//! C ABI for files, links, clipboard and socket rebind (`tawam_ios.h`).
//! Calls never block. No panic crosses this boundary.

use std::ffi::c_char;
use std::os::raw::c_int;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use tawam_core::clipboard::{Clip, Image};
use tawam_core::files::{self, clean_path, unique_path};
use tawam_core::transfer::LocalFile;

use crate::phone_core::{
    self, ClipboardSend, DesktopRef, FileEvent, IncomingLink, LinkSend, TransferUpdate,
};

use super::{c_string, catch, utf8};

/// Transfer progress: see `tawam_ios.h`.
pub type TransferFn = unsafe extern "C" fn(
    ctx: *mut std::ffi::c_void,
    id: *const c_char,
    incoming: bool,
    state: *const c_char,
    name: *const c_char,
    files: u32,
    done: u64,
    total: u64,
    detail: *const c_char,
    desktop_id: *const c_char,
    desktop_name: *const c_char,
);

/// A received file is ready to move: see `tawam_ios.h`.
pub type SavedFn = unsafe extern "C" fn(
    ctx: *mut std::ffi::c_void,
    id: *const c_char,
    path: *const c_char,
    name: *const c_char,
    desktop_id: *const c_char,
    desktop_name: *const c_char,
);

/// Clipboard text from the desktop.
pub type ClipTextFn = unsafe extern "C" fn(ctx: *mut std::ffi::c_void, text: *const c_char);

/// Clipboard image from the desktop. Bytes are borrowed for the call.
pub type ClipImageFn = unsafe extern "C" fn(
    ctx: *mut std::ffi::c_void,
    mime: *const c_char,
    bytes: *const u8,
    len: usize,
);

/// A link from a desktop, already checked.
pub type LinkFn = unsafe extern "C" fn(
    ctx: *mut std::ffi::c_void,
    url: *const c_char,
    desktop_id: *const c_char,
    desktop_name: *const c_char,
);

/// Callbacks Swift sets together; null function pointers are skipped.
#[derive(Clone, Copy)]
struct Callbacks {
    ctx: usize,
    transfer: Option<TransferFn>,
    saved: Option<SavedFn>,
    clip_text: Option<ClipTextFn>,
    clip_image: Option<ClipImageFn>,
    link: Option<LinkFn>,
}

/// iOS closed the UDP socket while suspended: bind a fresh one. Call on
/// foreground before [`super::tawam_ios_nudge`].
#[no_mangle]
pub extern "C" fn tawam_ios_rebind() {
    catch((), || {
        if let Ok(core) = phone_core::get() {
            if let Err(e) = core.rebind_endpoint() {
                core.log(format!("rebind failed: {e:#}"));
            }
        }
    });
}

/// How often the desktop has answered: see [`phone_core::heard`].
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_heard(desktop_id: *const c_char) -> u64 {
    catch(0, || {
        utf8(desktop_id).map_or(0, |id| phone_core::heard(&id))
    })
}

/// Sends files at `paths` to the desktop `desktop_id`, offered as `names`. Returns how many transfers
/// that made, or -1. The core opens the files again on resume, so they must
/// stay until the transfer ends.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_send_files(
    desktop_id: *const c_char,
    paths: *const *const c_char,
    names: *const *const c_char,
    n: usize,
) -> c_int {
    catch(-1, || {
        if paths.is_null() || names.is_null() || n == 0 {
            return -1;
        }
        let Some(desktop_id) = utf8(desktop_id) else {
            return -1;
        };
        let mut files = Vec::with_capacity(n);
        for i in 0..n {
            let Some(path) = utf8(*paths.add(i)) else {
                return -1;
            };
            let Some(name) = utf8(*names.add(i)) else {
                return -1;
            };
            match LocalFile::from_path(&path, name) {
                Ok(file) => files.push(file),
                Err(_) => return -1,
            }
        }
        match phone_core::get().and_then(|core| core.send_files(&desktop_id, files)) {
            Ok(count) => count as c_int,
            Err(_) => -1,
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn tawam_ios_cancel_transfer(id: *const c_char) {
    catch((), || {
        if let (Ok(core), Some(id)) = (phone_core::get(), utf8(id)) {
            core.cancel_transfer(&id);
        }
    });
}

/// The user asked to send this text. Returns a [`ClipboardSend`] as an int.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_send_clipboard_text(text: *const c_char) -> c_int {
    catch(ClipboardSend::Skipped as c_int, || {
        let Some(text) = utf8(text).filter(|s| !s.is_empty()) else {
            return ClipboardSend::Skipped as c_int;
        };
        match phone_core::get() {
            Ok(core) => core.send_clipboard(Clip::Text(text), true) as c_int,
            Err(_) => ClipboardSend::NotPaired as c_int,
        }
    })
}

/// The user asked to send this image. Returns a [`ClipboardSend`] as an int.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_send_clipboard_image(
    mime: *const c_char,
    bytes: *const u8,
    len: usize,
) -> c_int {
    catch(ClipboardSend::Skipped as c_int, || {
        let Some(mime) = utf8(mime) else {
            return ClipboardSend::Skipped as c_int;
        };
        if bytes.is_null() || len == 0 {
            return ClipboardSend::Skipped as c_int;
        }
        let slice = std::slice::from_raw_parts(bytes, len);
        let clip = Clip::Image(Image {
            mime,
            bytes: slice.to_vec().into(),
        });
        match phone_core::get() {
            Ok(core) => core.send_clipboard(clip, true) as c_int,
            Err(_) => ClipboardSend::NotPaired as c_int,
        }
    })
}

/// Shared or typed text: a web link opens on the desktop `desktop_id`. Returns a
/// [`LinkSend`] as an int; `NotALink` means send it as clipboard text.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_send_link(
    desktop_id: *const c_char,
    text: *const c_char,
) -> c_int {
    catch(LinkSend::NotALink as c_int, || {
        let Some(text) = utf8(text) else {
            return LinkSend::NotALink as c_int;
        };
        let Some(desktop_id) = utf8(desktop_id) else {
            return LinkSend::NotPaired as c_int;
        };
        match phone_core::get() {
            Ok(core) => core.send_link(&desktop_id, &text) as c_int,
            Err(_) => LinkSend::NotPaired as c_int,
        }
    })
}

/// Cleans `name` the way received files are named. Caller frees with
/// [`super::tawam_ios_free_string`].
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_clean_name(name: *const c_char) -> *mut c_char {
    catch(ptr::null_mut(), || {
        let Some(name) = utf8(name) else {
            return ptr::null_mut();
        };
        super::error_string(&clean_path(&name).to_string_lossy())
    })
}

/// Moves a finished received file from `src` into `dest_dir` under a cleaned
/// unique name (never overwriting). Returns the path written; caller frees.
/// Null if it couldn't.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_place_received(
    src: *const c_char,
    name: *const c_char,
    dest_dir: *const c_char,
) -> *mut c_char {
    catch(ptr::null_mut(), || {
        let (Some(src), Some(name), Some(dest_dir)) = (utf8(src), utf8(name), utf8(dest_dir))
        else {
            return ptr::null_mut();
        };
        match place_received(Path::new(&src), &name, Path::new(&dest_dir)) {
            Ok(path) => super::error_string(&path.to_string_lossy()),
            Err(_) => ptr::null_mut(),
        }
    })
}

/// Moves `src` to `dest_dir`/`clean(name)`, or `name (1)` if that exists.
fn place_received(src: &Path, name: &str, dest_dir: &Path) -> std::io::Result<PathBuf> {
    let rel = clean_path(name);
    if let Some(parent) = rel.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(dest_dir.join(parent))?;
        }
    }
    std::fs::create_dir_all(dest_dir)?;
    let target = unique_path(dest_dir, &rel);
    if let Some(folder) = target.parent() {
        std::fs::create_dir_all(folder)?;
    }
    match std::fs::rename(src, &target) {
        Ok(()) => Ok(target),
        Err(_) => {
            std::fs::copy(src, &target)?;
            std::fs::remove_file(src)?;
            Ok(target)
        }
    }
}

/// Replaces the transfer / clipboard / link callbacks. All-null removes them.
#[no_mangle]
pub unsafe extern "C" fn tawam_ios_set_feature_callbacks(
    ctx: *mut std::ffi::c_void,
    transfer: Option<TransferFn>,
    saved: Option<SavedFn>,
    clip_text: Option<ClipTextFn>,
    clip_image: Option<ClipImageFn>,
    link: Option<LinkFn>,
) {
    catch((), || {
        let generation = FEATURE_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        if transfer.is_none()
            && saved.is_none()
            && clip_text.is_none()
            && clip_image.is_none()
            && link.is_none()
        {
            return;
        }
        let callbacks = Callbacks {
            ctx: ctx as usize,
            transfer,
            saved,
            clip_text,
            clip_image,
            link,
        };
        std::thread::Builder::new()
            .name("tawam-ios-features".into())
            .spawn(move || feature_loop(callbacks, generation))
            .ok();
    });
}

static FEATURE_GENERATION: AtomicU64 = AtomicU64::new(0);
static FEATURE_LOCK: Mutex<()> = Mutex::new(());

fn feature_loop(callbacks: Callbacks, generation: u64) {
    let mut files = phone_core::subscribe_file_events();
    let mut clipboard = phone_core::subscribe_clipboard();
    let mut clipboard_seen = clipboard.borrow_and_update().0;
    let mut links = phone_core::subscribe_links();
    let Ok(waiter) = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    else {
        return;
    };
    loop {
        if FEATURE_GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        let woke = waiter.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                tokio::select! {
                    changed = files.changed() => changed.is_ok(),
                    changed = clipboard.changed() => changed.is_ok(),
                    changed = links.changed() => changed.is_ok(),
                }
            })
            .await
        });
        if woke == Ok(false) {
            return;
        }
        files.borrow_and_update();
        for event in phone_core::take_file_events() {
            match event {
                FileEvent::Transfer(update) => call_transfer(callbacks, &update),
                FileEvent::Saved {
                    id,
                    desktop,
                    path,
                    name,
                } => call_saved(callbacks, &id, &path.to_string_lossy(), &name, &desktop),
            }
        }
        let (n, clip) = clipboard.borrow_and_update().clone();
        if n != clipboard_seen {
            clipboard_seen = n;
            match clip {
                Some(Clip::Text(text)) => call_clip_text(callbacks, &text),
                Some(Clip::Image(image)) => call_clip_image(callbacks, &image),
                None => {}
            }
        }
        links.borrow_and_update();
        for link in phone_core::take_links() {
            call_link(callbacks, &link);
        }
    }
}

fn call_transfer(cb: Callbacks, t: &TransferUpdate) {
    let Some(f) = cb.transfer else {
        return;
    };
    let _guard = FEATURE_LOCK.lock().expect("feature lock");
    let id = std::ffi::CString::new(t.id.as_str()).ok();
    let state = std::ffi::CString::new(t.state).ok();
    let name = std::ffi::CString::new(t.name.as_str()).ok();
    let detail = std::ffi::CString::new(t.detail.as_str()).ok();
    let (Some(id), Some(state), Some(name), Some(detail)) = (id, state, name, detail) else {
        return;
    };
    let (desktop_id, desktop_name) = (c_string(&t.desktop.id), c_string(&t.desktop.name));
    unsafe {
        f(
            cb.ctx as *mut std::ffi::c_void,
            id.as_ptr(),
            t.incoming,
            state.as_ptr(),
            name.as_ptr(),
            t.files,
            t.done,
            t.total,
            detail.as_ptr(),
            desktop_id.as_ptr(),
            desktop_name.as_ptr(),
        )
    };
}

fn call_saved(cb: Callbacks, id: &str, path: &str, name: &str, desktop: &DesktopRef) {
    let Some(f) = cb.saved else {
        return;
    };
    let _guard = FEATURE_LOCK.lock().expect("feature lock");
    let (Ok(id), Ok(path), Ok(name)) = (
        std::ffi::CString::new(id),
        std::ffi::CString::new(path),
        std::ffi::CString::new(name),
    ) else {
        return;
    };
    let (desktop_id, desktop_name) = (c_string(&desktop.id), c_string(&desktop.name));
    unsafe {
        f(
            cb.ctx as *mut std::ffi::c_void,
            id.as_ptr(),
            path.as_ptr(),
            name.as_ptr(),
            desktop_id.as_ptr(),
            desktop_name.as_ptr(),
        )
    };
}

fn call_clip_text(cb: Callbacks, text: &str) {
    let Some(f) = cb.clip_text else {
        return;
    };
    let _guard = FEATURE_LOCK.lock().expect("feature lock");
    let Ok(text) = std::ffi::CString::new(text) else {
        return;
    };
    unsafe { f(cb.ctx as *mut std::ffi::c_void, text.as_ptr()) };
}

fn call_clip_image(cb: Callbacks, image: &Image) {
    let Some(f) = cb.clip_image else {
        return;
    };
    let _guard = FEATURE_LOCK.lock().expect("feature lock");
    let Ok(mime) = std::ffi::CString::new(image.mime.as_str()) else {
        return;
    };
    unsafe {
        f(
            cb.ctx as *mut std::ffi::c_void,
            mime.as_ptr(),
            image.bytes.as_ptr(),
            image.bytes.len(),
        )
    };
}

fn call_link(cb: Callbacks, link: &IncomingLink) {
    let Some(f) = cb.link else {
        return;
    };
    let _guard = FEATURE_LOCK.lock().expect("feature lock");
    let Ok(url) = std::ffi::CString::new(link.url.as_str()) else {
        return;
    };
    let (desktop_id, desktop_name) = (c_string(&link.desktop.id), c_string(&link.desktop.name));
    unsafe {
        f(
            cb.ctx as *mut std::ffi::c_void,
            url.as_ptr(),
            desktop_id.as_ptr(),
            desktop_name.as_ptr(),
        )
    };
}

/// Limits the share extension checks before it copies. Same as the core.
#[no_mangle]
pub extern "C" fn tawam_ios_max_files() -> u32 {
    files::MAX_FILES as u32
}

#[no_mangle]
pub extern "C" fn tawam_ios_max_clipboard_text() -> u32 {
    tawam_core::clipboard::MAX_TEXT as u32
}

#[no_mangle]
pub extern "C" fn tawam_ios_max_clipboard_image() -> u32 {
    tawam_core::clipboard::MAX_IMAGE as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn place_received_never_overwrites_and_cleans_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("part");
        fs::write(&src, b"one").unwrap();
        let dest = dir.path().join("Tawam");
        let first = place_received(&src, "../etc/passwd", &dest).unwrap();
        assert_eq!(first, dest.join("etc").join("passwd"));
        assert_eq!(fs::read(&first).unwrap(), b"one");

        let src2 = dir.path().join("part2");
        fs::write(&src2, b"two").unwrap();
        let second = place_received(&src2, "passwd", &dest).unwrap();
        assert_eq!(second.file_name().unwrap(), "passwd");
        assert_eq!(fs::read(&second).unwrap(), b"two");

        let src3 = dir.path().join("part3");
        fs::write(&src3, b"three").unwrap();
        let third = place_received(&src3, "passwd", &dest).unwrap();
        assert_eq!(third.file_name().unwrap(), "passwd (1)");
        assert_eq!(fs::read(&second).unwrap(), b"two");
        assert_eq!(fs::read(&third).unwrap(), b"three");
    }
}
