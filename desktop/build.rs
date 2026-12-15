// tawamd.exe's version resource (packaging/windows/winres): Windows only.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    tawam_winres::embed(
        "tawamd.exe",
        "Tawam daemon",
        tawam_winres::Kind::Exe("tawamd"),
    );
}
