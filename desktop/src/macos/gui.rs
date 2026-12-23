//! AppKit on `tawamd`'s main thread: the run loop notifications, the menu
//! bar and the file chooser need. A plain `cargo run` of `tawamd` has no
//! bundle identifier, so this stays off and those features fail honestly.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::NSBundle;

/// Whether this process has a bundle identifier (the embedded agent).
pub fn has_bundle() -> bool {
    NSBundle::mainBundle().bundleIdentifier().is_some()
}

static STARTED: AtomicBool = AtomicBool::new(false);
/// Where [`off_main`] runs things.
static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();

/// Marks that the AppKit run loop is about to run on this thread.
pub fn mark_running() {
    STARTED.store(true, Ordering::SeqCst);
}

/// Whether [`run`] is on the main thread.
pub fn running() -> bool {
    STARTED.load(Ordering::SeqCst)
}

/// Runs AppKit until [`stop`]. Must be the process's main thread.
pub fn run() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    mark_running();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    app.run();
}

/// Ends [`run`]. Safe from any thread.
pub fn stop() {
    dispatch2::DispatchQueue::main().exec_async(|| {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        app.stop(None);
        // `stop` takes effect after the next event.
        let event = objc2_app_kit::NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            objc2_app_kit::NSEventType::ApplicationDefined,
            objc2_foundation::NSPoint::ZERO,
            objc2_app_kit::NSEventModifierFlags::empty(),
            0.0,
            0,
            None,
            0,
            0,
            0,
        );
        if let Some(event) = event {
            app.postEvent_atStart(&event, true);
        }
    });
}

/// Remembers the daemon's runtime. Call from inside it, before anything the
/// user can click exists.
pub fn use_runtime() {
    let _ = RUNTIME.set(tokio::runtime::Handle::current());
}

/// Runs `f`, what a click asked for, on the daemon's runtime. AppKit calls us
/// on the main thread, which is outside it: a `tokio::spawn` there panics,
/// and anything slow would hold up the menu bar.
pub fn off_main(f: impl FnOnce() + Send + 'static) {
    if let Some(runtime) = RUNTIME.get() {
        runtime.spawn_blocking(f);
    }
}

/// Runs `f` on the main thread, later. Nothing happens without a run loop.
pub fn later(f: impl FnOnce(MainThreadMarker) + Send + 'static) {
    if running() {
        dispatch2::DispatchQueue::main().exec_async(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                f(mtm);
            }
        });
    }
}

/// Runs `f` on the main thread and waits, so never call it with a lock held
/// that the main thread takes too. Fails if the run loop isn't up.
pub fn on_main<T: Send + 'static>(
    f: impl FnOnce(MainThreadMarker) -> T + Send + 'static,
) -> Option<T> {
    if !running() {
        return None;
    }
    if let Some(mtm) = MainThreadMarker::new() {
        return Some(f(mtm));
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    dispatch2::DispatchQueue::main().exec_async(move || {
        let result = MainThreadMarker::new().map(f);
        let _ = tx.send(result);
    });
    rx.recv().ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A click arrives on a thread outside the runtime, and what it starts
    /// spawns tasks.
    #[test]
    fn clicks_can_spawn_tasks() {
        let runtime = tokio::runtime::Builder::new_multi_thread().build().unwrap();
        runtime.block_on(async { use_runtime() });
        let (tx, rx) = std::sync::mpsc::channel();
        off_main(move || {
            tokio::spawn(async move { tx.send(()).unwrap() });
        });
        rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    }
}
