// tawam_bridge.dll's version resource (packaging/windows/winres): Windows only.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    tawam_winres::embed("tawam_bridge.dll", "Tawam library", tawam_winres::Kind::Dll);
}
