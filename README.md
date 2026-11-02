# Tawam

> **Status: pre-alpha.** Nothing is released yet; build from source to try it.

Tawam (توأم, "twin") connects your phone and your desktop the way Apple's Continuity
connects an iPhone and a Mac, but across platforms and open source.

*Your phone and desktop, twinned.*

For **Android** phones with **Linux** desktops (GNOME and KDE Plasma) or **Windows** (a
preview), on your local network, end-to-end encrypted, no account. Tawam stays on
these platforms: no macOS or iPhone. Notifications with reply, clipboard sync, file drop, links
and places from the phone, videos that carry on where they were, screen mirroring with control and
the phone's sound, screenshots and recording, the phone as a webcam, media control and calling from the desktop,
battery alerts, Find my phone, the phone's ringer, volume, flashlight and brightness, and locking,
sleeping and waking the desktop from the phone.

## Installing

Releases are on [GitHub Releases](https://github.com/tawam-app/tawam/releases):

- **Android:** the APK.
- **Linux:** an archive with an installer. Unpack it and run `./install.sh` (no root; it installs
  to `~/.local`, and `./install.sh --uninstall` removes it).
- **Windows (preview):** `tawam-…-windows-x64-setup.exe`, no administrator needed. It isn't
  code-signed yet, so SmartScreen asks first ("More info" → "Run anyway").

Google Play, F-Droid and Flathub come later.

## Repository layout

| Path | What lives there |
| --- | --- |
| `core/` | `tawam-core`: Rust protocol, crypto, transport and discovery. Pure Rust, no Flutter |
| `app/` | Flutter app for Android, Linux and Windows |
| `app/rust/` | `tawam_bridge`: thin Rust API exposed to Dart via flutter_rust_bridge |
| `app/rust_builder/` | Cargokit glue that builds the Rust crate inside the Flutter build |
| `app/android/` | Kotlin platform code (screen capture, notifications, camera, services) |
| `desktop/` | `tawamd`, the desktop daemon (crate `tawam-desktop`): Linux integrations (portals, D-Bus, GStreamer) and, in `desktop/src/windows/`, Windows ones |
| `proto/` | Wire-protocol message definitions |
| `packaging/` | Linux installer, F-Droid metadata, icons; [store texts](fastlane/metadata/android/) in `fastlane/` |
| `docs/` | Architecture, protocol, security, feature designs and [releasing](docs/releasing.md) |
| `site/` | Landing page for tawam.app |

## Building

You need Flutter (stable), Rust (see `rust-toolchain.toml`), the Android SDK + NDK for
Android builds, and the usual Flutter Linux desktop dependencies (clang, cmake, ninja,
GTK 3 headers). Screen mirroring also needs GStreamer: `libgstreamer1.0-dev` and
`libgstreamer-plugins-base1.0-dev` to build, `gstreamer1.0-plugins-bad`, `gstreamer1.0-libav` and `gstreamer1.0-plugins-good` (for the phone's sound) to
run (see [desktop/README.md](desktop/README.md#screen-mirroring)).

Bootstrap the project-local tools (`flutter_rust_bridge_codegen`, `just` and `cargo-about`) into `.tools/`:

```bash
./scripts/bootstrap.sh
```

Then:

```bash
.tools/bin/just            # list all tasks
.tools/bin/just run-linux  # run the desktop app
.tools/bin/just run-android
.tools/bin/just test
```

### Windows (preview)

On Windows 10 or 11 you need Flutter (stable), Rust (MSVC toolchain) and Visual Studio 2022
(or its Build Tools) with the "Desktop development with C++" workload. Then, from `app/`:

```bash
flutter build windows --debug
```

The build compiles `tawamd.exe` and puts it beside `tawam.exe` in
`app/build/windows/x64/runner/Debug`, with `tawam_camera.dll` (the webcam's virtual camera;
on a development build, register it once with `regsvr32`, as an administrator). Screen
mirroring and the webcam work. The installer is built from `packaging/windows/tawam.iss` with
Inno Setup (the release workflow does this). See the Windows section of
[docs/architecture.md](docs/architecture.md).

After changing the Rust API in `app/rust/src/api/`, regenerate the Dart bindings with
`just gen`.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Security issues: see [SECURITY.md](SECURITY.md).

## License

[GNU General Public License v3.0 or later](LICENSE) (`GPL-3.0-or-later`). You can use, study,
change and share Tawam. If you distribute a modified version, you must publish its source under
the same license.

"Tawam" and the Tawam logo are trademarks of Kimagy. The license covers the code, not the name:
forks must use a different name and logo. See [docs/brand.md](docs/brand.md).
