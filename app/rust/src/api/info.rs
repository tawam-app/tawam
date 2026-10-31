//! Basic information about the Rust core, exposed to Dart.

/// Version of `tawam-core` linked into this build.
#[flutter_rust_bridge::frb(sync)]
pub fn core_version() -> String {
    tawam_core::core_version().to_string()
}

/// Wire protocol version spoken by this build.
#[flutter_rust_bridge::frb(sync)]
pub fn protocol_version() -> u32 {
    tawam_core::PROTOCOL_VERSION
}

#[flutter_rust_bridge::frb(init)]
pub fn init_app() {
    flutter_rust_bridge::setup_default_user_utils();
}
