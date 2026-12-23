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
static MAIN: OnceLock<()> = OnceLock::new();

/// Marks that the AppKit run loop is about to run on this thread.
pub fn mark_running() {
    STARTED.store(true, Ordering::SeqCst);
    let _ = MAIN.set(());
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

/// Runs `f` on the main thread and waits. Fails if the run loop isn't up.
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
