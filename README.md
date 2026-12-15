# Tawam

*Your phone and desktop, twinned.*

Tawam (توأم, "twin") connects an **Android** phone with a **Linux** desktop (GNOME and KDE
Plasma) or **Windows** (a preview). It works on your own network, end to end encrypted, with no
account and no cloud. It's free and open source.

## What it does

- **Notifications** from the phone on the desktop: read, reply, act on them, dismiss them.
  One-time codes can stay hidden, and banking apps and password managers stay off the desktop.
- **Clipboard** both ways, text and images.
- **Files** both ways: drop them on the window, share them from the phone, or use the desktop's
  "Send to" menu.
- **Links and places** open on the other side, and a video carries on where it was.
- **Calls:** click a phone number on the desktop and the phone dials it; the desktop's music
  pauses or turns down while you're on a call.
- **Screen mirroring** in a window, at up to 120 fps, with control, the phone's sound,
  screenshots and recording.
- **The phone as a webcam** for video calls on the desktop.
- **Media control** both ways: the phone's players in the desktop's media controls, and the
  desktop's players on the phone.
- **Battery** levels and alerts, **Find my phone**, and the phone's ringer, volume, flashlight
  and brightness from the desktop.
- **Desktop power** from the phone: lock, sleep and wake.

Tawam stays on these platforms: Android, Linux and Windows.

## Installing

Get the latest version from [GitHub Releases](https://github.com/tawam-app/tawam/releases):

- **Android:** `tawam-VERSION.apk`. Android 8 or newer.
- **Linux:** `tawam-VERSION-linux-x86_64.tar.gz`. Unpack it and run `./install.sh`. It needs no
  root and installs to `~/.local`; `./install.sh --uninstall` removes it again. Screen mirroring
  needs GStreamer's plugins (`gstreamer1.0-plugins-bad`, `gstreamer1.0-libav` and
  `gstreamer1.0-plugins-good` on Debian and Ubuntu).
- **Windows (preview):** `tawam-VERSION-windows-x64-setup.exe`, for Windows 10 or 11. Installing
  for just you needs no administrator; the webcam needs an install for all users. The installer
  isn't code-signed yet, so SmartScreen asks first ("More info" → "Run anyway"). Signing is
  being applied for: see the [code signing policy](docs/code-signing.md).

`SHA256SUMS` beside them lists each file's checksum. Google Play, F-Droid and Flathub come
later.

Open Tawam on the desktop, then on the phone, and pair them with the QR code or the 6-digit
code the desktop shows.

## Privacy and security

Phone and desktop talk directly over QUIC with TLS 1.3 and pinned keys; nothing goes through a
server. Pairing needs the QR code or code from the desktop's screen and a confirmation on the
desktop. Each feature can be turned off per device. Tawam never logs what your messages or
clipboard say. See [docs/security.md](docs/security.md) for the design and its known limits,
and [SECURITY.md](SECURITY.md) to report a problem.

## Building

You need Flutter (stable), Rust (see `rust-toolchain.toml`), the Android SDK and NDK for
Android builds, and the usual Flutter Linux desktop dependencies (clang, cmake, ninja, GTK 3
headers). Screen mirroring also needs GStreamer: `libgstreamer1.0-dev` and
`libgstreamer-plugins-base1.0-dev` to build, and the plugins above to run (see
[desktop/README.md](desktop/README.md#screen-mirroring)).

Bootstrap the project-local tools (`flutter_rust_bridge_codegen`, `just` and `cargo-about`)
into `.tools/`:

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

After changing the Rust API in `app/rust/src/api/`, regenerate the Dart bindings with
`just gen`.

### Windows

On Windows 10 or 11 you need Flutter (stable), Rust (MSVC toolchain) and Visual Studio 2022
(or its Build Tools) with the "Desktop development with C++" workload. Then, from `app/`:

```bash
flutter build windows --debug
```

The build puts `tawamd.exe` and `tawam_camera.dll` (the webcam's virtual camera) beside
`tawam.exe` in `app/build/windows/x64/runner/Debug`. On a development build, register the
camera once with `regsvr32`, as an administrator. The installer is built from
`packaging/windows/tawam.iss` with Inno Setup; the release workflow does this. See the Windows
section of [docs/architecture.md](docs/architecture.md).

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
| `packaging/` | Linux and Windows installers, F-Droid metadata, icons; [store texts](fastlane/metadata/android/) in `fastlane/` |
| `docs/` | Architecture, protocol, security, feature designs and [releasing](docs/releasing.md) |
| `fuzz/` | Fuzz targets for the parsers |
| `site/` | The tawam.app website |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Security issues: see [SECURITY.md](SECURITY.md).

## License

[GNU General Public License v3.0 or later](LICENSE) (`GPL-3.0-or-later`). You can use, study,
change and share Tawam. If you distribute a modified version, you must publish its source under
the same license. Third-party notices ship with every release and are in the app's About page.
