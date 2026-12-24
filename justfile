# Tawam task runner. Run `just` to list tasks.

export PATH := justfile_directory() / ".tools/bin" + ":" + env("PATH")

app := "app"

default:
    @just --list

# Install project-local tools into .tools/ and enable git hooks
bootstrap:
    ./scripts/bootstrap.sh
    git config core.hooksPath .githooks

# Regenerate Dart <-> Rust bindings after changing app/rust/src/api/
gen:
    cd {{app}} && flutter_rust_bridge_codegen generate

# Regenerate brand assets (logo, icons) from scripts/brand.py
brand:
    python3 scripts/brand.py

# Copy the apps' font, icons and screenshots into site/ (after `just screens` and a release build)
site-assets:
    python3 scripts/site_assets.py

# Serve the website from site/ at http://localhost:8800
site:
    python3 -m http.server --directory site 8800

# Format Rust and Dart code
fmt:
    cargo fmt --all
    cd {{app}} && dart format lib test integration_test

# Check formatting without changing files
fmt-check:
    cargo fmt --all -- --check
    cd {{app}} && dart format --output=none --set-exit-if-changed lib test integration_test

# Static analysis (clippy + flutter analyze)
lint:
    cargo clippy --workspace --all-targets -- -D warnings
    cd {{app}} && flutter analyze

# Android lint (the Android CI job runs it): fails on errors such as calling an API newer than
# minSdk. Needs the Android toolchain and a `flutter build apk` first, which creates gradlew
lint-android:
    cd {{app}}/android && ./gradlew -q :app:lintDebug

# Unit tests (Rust + Flutter widget tests)
test:
    cargo test --workspace
    cd {{app}} && flutter test

# Integration test against the real Rust library on Linux desktop
test-integration:
    cd {{app}} && flutter test integration_test/app_test.dart -d linux

# Render every main screen, light and dark, to app/build/screens/ (made-up data, real fonts)
screens:
    cd {{app}} && flutter test integration_test/screens_test.dart -d linux

# Android emulator to use; override with TAWAM_AVD=<name> (list them: emulator -list-avds)
avd := env("TAWAM_AVD", "pixel_api36")

# Boot the Android emulator in the background and wait until it's ready
emulator:
    emulator -avd {{avd}} -no-snapshot-save -no-boot-anim > /dev/null 2>&1 &
    adb wait-for-device
    until [ "$(adb shell getprop sys.boot_completed | tr -d '\r')" = "1" ]; do sleep 2; done
    @echo "Emulator ready. If it shows a lock screen, unlock it before running tests."

# Integration test against the real Rust library on an Android emulator or phone
test-android:
    cd {{app}} && flutter test integration_test -d emulator

# Android SDK and the NDK pinned in app/android/app/build.gradle.kts
android_sdk := env("ANDROID_HOME", env("HOME") / "Android/Sdk")
ndk_version := "28.2.13676358"

# The desktop daemon on your session bus, state in target/dev-daemon (e.g. `just dev-daemon --port 47121`)
dev-daemon *ARGS:
    cargo run -p tawam-desktop --bin tawamd -- --state target/dev-daemon {{ARGS}}

# Install the launcher and icons in ~/.local/share, run from this checkout (Plasma's history needs it)
dev-install-launcher:
    #!/usr/bin/env bash
    set -euo pipefail
    data="${XDG_DATA_HOME:-$HOME/.local/share}"
    mkdir -p "$data/applications"
    sed "s|^Exec=tawam |Exec=$PWD/{{app}}/build/linux/x64/release/bundle/tawam |" \
        desktop/data/app.tawam.Desktop.desktop > "$data/applications/app.tawam.Desktop.desktop"
    for dir in packaging/flatpak/icons/*/; do
        size=$(basename "$dir")
        mkdir -p "$data/icons/hicolor/$size/apps"
        cp "$dir"app.tawam.Desktop* "$data/icons/hicolor/$size/apps/"
    done
    command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
    command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    echo "Installed $data/applications/app.tawam.Desktop.desktop"

# Headless dev desktop: mDNS, pairing, answers pings (e.g. `just dev-desktop --code --auto-confirm`)
dev-desktop *ARGS:
    cargo run -p tawam-core --example desktop -- --state target/dev-desktop {{ARGS}}

# Headless dev phone on this machine (e.g. `just dev-phone browse`)
dev-phone *ARGS:
    cargo run -p tawam-core --example phone -- --state target/dev-phone {{ARGS}}

# Cross-compile the dev phone for the x86_64 emulator and push it to /data/local/tmp
dev-phone-android:
    #!/usr/bin/env bash
    set -euo pipefail
    ndk="{{android_sdk}}/ndk/{{ndk_version}}/toolchains/llvm/prebuilt/linux-x86_64/bin"
    export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$ndk/x86_64-linux-android29-clang"
    export CC_x86_64_linux_android="$ndk/x86_64-linux-android29-clang"
    export AR_x86_64_linux_android="$ndk/llvm-ar"
    cargo build -p tawam-core --example phone --release --target x86_64-linux-android
    adb push target/x86_64-linux-android/release/examples/phone /data/local/tmp/tawam-phone
    adb shell chmod 755 /data/local/tmp/tawam-phone
    echo 'The emulator reaches this machine at 10.0.2.2. Try:'
    echo '  adb shell "cd /data/local/tmp && ./tawam-phone --state s pair-code 10.0.2.2 CODE"'

# Run the desktop app
run-linux:
    cd {{app}} && flutter run -d linux

# Run the desktop app on Windows (run this on Windows)
run-windows:
    cd {{app}} && flutter run -d windows

# Debug build for Windows (run this on Windows)
build-windows:
    cd {{app}} && flutter build windows --debug

# Run on a connected Android device or emulator
run-android:
    cd {{app}} && flutter run -d android

# Debug builds for both platforms
build:
    cd {{app}} && flutter build linux --debug
    cd {{app}} && flutter build apk --debug

# Linux release archive in dist/ (the release workflow runs this too)
package-linux VERSION="":
    scripts/package-linux.sh {{VERSION}}

# Universal macOS app zip in dist/, unsigned unless TAWAM_MACOS_SIGN_IDENTITY is set (docs/releasing.md)
package-macos VERSION="":
    scripts/package-macos.sh {{VERSION}}

# Unsigned iPhone release build, checked as CI does: both extensions, entitlements, no debug sender
build-ios:
    cd {{app}} && flutter build ios --release --no-codesign
    scripts/check-ios-build.sh

# Sign a draft release's Android builds with the upload key, on this machine (docs/releasing.md)
sign-release VERSION:
    scripts/sign-release.sh {{VERSION}}

# Write the notices of the Rust crates the app and tawamd ship to app/assets/licenses/rust.txt
licenses:
    cargo about generate --locked scripts/licenses/rust.hbs -o {{app}}/assets/licenses/rust.txt

# Fail if app/assets/licenses/rust.txt doesn't match Cargo.lock (run `just licenses` to fix)
licenses-check:
    #!/usr/bin/env bash
    set -euo pipefail
    fresh="$(mktemp)"
    trap 'rm -f "$fresh"' EXIT
    cargo about generate --locked scripts/licenses/rust.hbs -o "$fresh" 2>/dev/null
    if ! diff -q "$fresh" {{app}}/assets/licenses/rust.txt > /dev/null; then
        echo "app/assets/licenses/rust.txt is out of date with Cargo.lock: run \`just licenses\`" >&2
        exit 1
    fi

# Everything CI checks
ci: fmt-check lint licenses-check test
