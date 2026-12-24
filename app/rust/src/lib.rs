#[cfg(target_os = "android")]
mod android;
pub mod api;
mod frb_generated;
#[cfg(any(target_os = "ios", test))]
mod ios;
// The broadcast extension's sender, for the debug-only end-to-end test.
#[cfg(all(target_os = "ios", debug_assertions))]
extern crate tawam_broadcast;
mod phone_core;
