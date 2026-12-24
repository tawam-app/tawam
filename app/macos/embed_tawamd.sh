#!/bin/sh
# Builds tawamd and puts it in Tawam.app as an embedded agent bundle, so
# UserNotifications and SMAppService have an identity. Called from Xcode.
set -eu

ROOT="$(cd "$PODS_ROOT/../../.." && pwd)"
# Flutter's macos project is app/macos; the repo is two levels up from app.
if [ ! -f "$ROOT/Cargo.toml" ]; then
  ROOT="$(cd "$SRCROOT/../.." && pwd)"
fi

# Xcode runs scripts without the login shell's PATH.
export PATH="${HOME}/.cargo/bin:${PATH}"

PROFILE=debug
CARGO_FLAGS=""
if [ "${CONFIGURATION:-Debug}" != "Debug" ]; then
  PROFILE=release
  CARGO_FLAGS="--release --locked"
fi

APP="${BUILT_PRODUCTS_DIR}/${PRODUCT_NAME}.app"
HELPER="${APP}/Contents/Helpers/TawamDaemon.app"
MACOS="${HELPER}/Contents/MacOS"
mkdir -p "$MACOS" "${APP}/Contents/Library/LaunchAgents"

# One build per architecture the app is built for (both for a release, which
# is universal), joined with lipo. Xcode's MACOSX_DEPLOYMENT_TARGET reaches
# rustc too, so tawamd runs on the same macOS versions as the app.
cd "$ROOT"
BINS=""
for arch in ${ARCHS:-$(uname -m)}; do
  case "$arch" in
    arm64) TRIPLE=aarch64-apple-darwin ;;
    x86_64) TRIPLE=x86_64-apple-darwin ;;
    *) echo "error: tawamd: no Rust target for $arch" >&2; exit 1 ;;
  esac
  if command -v rustup >/dev/null && ! rustup target list --installed | grep -qx "$TRIPLE"; then
    rustup target add "$TRIPLE"
  fi
  # shellcheck disable=SC2086
  cargo build -p tawam-desktop --bin tawamd --target "$TRIPLE" $CARGO_FLAGS
  BINS="$BINS ${ROOT}/target/${TRIPLE}/${PROFILE}/tawamd"
done

# shellcheck disable=SC2086
set -- $BINS
if [ $# -eq 1 ]; then
  cp "$1" "${MACOS}/tawamd"
else
  lipo -create "$@" -output "${MACOS}/tawamd"
fi
chmod 755 "${MACOS}/tawamd"

cat > "${HELPER}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleExecutable</key>
	<string>tawamd</string>
	<key>CFBundleIdentifier</key>
	<string>app.tawam.Desktop.Daemon</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>Tawam</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>${FLUTTER_BUILD_NAME:-1.0}</string>
	<key>CFBundleVersion</key>
	<string>${FLUTTER_BUILD_NUMBER:-1}</string>
	<key>LSBackgroundOnly</key>
	<false/>
	<key>LSUIElement</key>
	<true/>
	<key>NSLocalNetworkUsageDescription</key>
	<string>Tawam uses the local network to find your phone and keep it connected.</string>
	<key>NSBonjourServices</key>
	<array>
		<string>_tawam._udp</string>
	</array>
</dict>
</plist>
EOF

# SMAppService looks for this plist in Contents/Library/LaunchAgents.
cat > "${APP}/Contents/Library/LaunchAgents/app.tawam.Desktop.Daemon.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>app.tawam.Desktop.Daemon</string>
	<key>BundleProgram</key>
	<string>Contents/Helpers/TawamDaemon.app/Contents/MacOS/tawamd</string>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<false/>
</dict>
</plist>
EOF

# Ad-hoc sign the helper so UserNotifications can see a bundle. A real
# Developer ID comes later (phase 6).
if command -v codesign >/dev/null; then
  codesign --force --sign - --timestamp=none "${HELPER}"
fi
