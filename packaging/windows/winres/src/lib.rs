//! Gives Tawam's own Windows binaries a version resource: product "Tawam" and the
//! version in `app/pubspec.yaml`, the same as `tawam.exe` and the installer.
//! Code signing checks them (docs/code-signing.md). Call it from a build script;
//! it does nothing when the target isn't Windows.

use std::path::{Path, PathBuf};
use std::{env, fs};

/// What the binary is: the resource's file type, and which artifact it links into.
pub enum Kind {
    /// A `[[bin]]` of the package, by its name without `.exe`.
    Exe(&'static str),
    /// The package's cdylib.
    Dll,
}

/// Embeds the version resource into `file_name` (as it ships, e.g. `tawamd.exe`).
pub fn embed(file_name: &str, description: &str, kind: Kind) {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let pubspec = root().join("app").join("pubspec.yaml");
    println!("cargo:rerun-if-changed={}", pubspec.display());
    let pubspec = fs::read_to_string(&pubspec).expect("read app/pubspec.yaml");
    let version = version(&pubspec).expect("app/pubspec.yaml has no valid version");

    let (file_type, internal_name) = match kind {
        Kind::Exe(bin) => ("0x1L", bin),
        Kind::Dll => ("0x2L", file_name.trim_end_matches(".dll")),
    };
    let rc = render(
        include_str!("../version.rc.in"),
        &[
            ("TAWAM_VERSION", version.text),
            ("TAWAM_VERSION_NUMBERS", &version.numbers),
            ("TAWAM_FILE_TYPE", file_type),
            ("TAWAM_FILE_DESCRIPTION", description),
            ("TAWAM_INTERNAL_NAME", internal_name),
            ("TAWAM_FILE_NAME", file_name),
        ],
    );
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("version.rc");
    fs::write(&out, rc).expect("write version.rc");

    let result = match kind {
        Kind::Exe(bin) => embed_resource::compile_for(&out, [bin], embed_resource::NONE),
        Kind::Dll => embed_resource::compile_for_cdylib(&out, embed_resource::NONE),
    };
    result
        .manifest_required()
        .expect("compile the version resource");
}

/// The repository's root, from this crate's place in it.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

struct Version<'a> {
    /// `1.2.0` or `1.2.0-rc1`: the `+build` part dropped, as the release tag has it.
    text: &'a str,
    /// `1,2,0,0`: Windows' numeric version.
    numbers: String,
}

fn version(pubspec: &str) -> Option<Version<'_>> {
    let line = pubspec.lines().find_map(|l| l.strip_prefix("version:"))?;
    let text = line.trim().split('+').next()?;
    let release = text.split('-').next()?;
    let parts: Vec<u16> = release
        .split('.')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [major, minor, patch] = parts[..] else {
        return None;
    };
    Some(Version {
        text,
        numbers: format!("{major},{minor},{patch},0"),
    })
}

fn render(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = template.to_owned();
    for (name, value) in values {
        out = out.replace(&format!("@{name}@"), value);
    }
    assert!(
        !out.contains("@TAWAM_"),
        "version.rc.in has an unfilled value"
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_version() {
        let v = version("name: tawam\nversion: 1.2.0+7\n").unwrap();
        assert_eq!((v.text, v.numbers.as_str()), ("1.2.0", "1,2,0,0"));
        let v = version("version: 1.3.0-rc1+9").unwrap();
        assert_eq!((v.text, v.numbers.as_str()), ("1.3.0-rc1", "1,3,0,0"));
        assert!(version("version: 1.2+7").is_none());
        assert!(version("name: tawam").is_none());
    }

    #[test]
    fn fills_the_template() {
        let rc = render(
            include_str!("../version.rc.in"),
            &[
                ("TAWAM_VERSION", "1.2.0"),
                ("TAWAM_VERSION_NUMBERS", "1,2,0,0"),
                ("TAWAM_FILE_TYPE", "0x1L"),
                ("TAWAM_FILE_DESCRIPTION", "Tawam daemon"),
                ("TAWAM_INTERNAL_NAME", "tawamd"),
                ("TAWAM_FILE_NAME", "tawamd.exe"),
            ],
        );
        assert!(rc.contains("FILEVERSION 1,2,0,0"));
        assert!(rc.contains(r#""ProductVersion", "1.2.0\0""#));
    }

    #[test]
    fn the_repository_has_a_version() {
        let pubspec = fs::read_to_string(root().join("app/pubspec.yaml")).unwrap();
        assert!(version(&pubspec).is_some());
    }
}
