#!/usr/bin/env bash
# Builds the macOS release: dist/tawam-VERSION-macos-universal.zip with Tawam.app for
# Apple silicon and Intel (arm64 and x86_64), tawamd inside it as
# Contents/Helpers/TawamDaemon.app, and a .sha256 beside it. VERSION defaults to the one
# in app/pubspec.yaml.
#
#   scripts/package-macos.sh [VERSION]
#
# Signing and notarisation run only when the environment names them; the script never
# reads or prints a secret itself:
#
#   TAWAM_MACOS_SIGN_IDENTITY  a "Developer ID Application: NAME (TEAMID)" identity in a
#                              keychain on this Mac (`security find-identity -v -p codesigning`)
#   TAWAM_NOTARY_PROFILE       a notarytool profile in the keychain, made once with
#                              `xcrun notarytool store-credentials` (docs/releasing.md)
#   TAWAM_NOTARY_KEYCHAIN      optional: the keychain file that profile is in, if it isn't
#                              the default one (the release workflow uses a temporary one)
#
# Without the identity the zip is ad-hoc signed only and named ...-unsigned.zip: macOS
# won't open it until the user allows it in System Settings. With the identity but no
# profile it's named ...-not-notarized.zip, which macOS also blocks when downloaded.
set -euo pipefail
cd "$(dirname "$0")/.."

version="${1:-$(sed -n 's/^version: *\([^+]*\).*/\1/p' app/pubspec.yaml)}"
identity="${TAWAM_MACOS_SIGN_IDENTITY:-}"
profile="${TAWAM_NOTARY_PROFILE:-}"
if [ -n "$profile" ] && [ -z "$identity" ]; then
    echo "TAWAM_NOTARY_PROFILE needs TAWAM_MACOS_SIGN_IDENTITY: Apple notarises only signed apps" >&2
    exit 1
fi

name="tawam-$version-macos-universal"
if [ -z "$identity" ]; then
    name="$name-unsigned"
elif [ -z "$profile" ]; then
    name="$name-not-notarized"
fi

(cd app && flutter build macos --release)

app="app/build/macos/Build/Products/Release/Tawam.app"
helper="$app/Contents/Helpers/TawamDaemon.app"
daemon="$helper/Contents/MacOS/tawamd"
fail() {
    echo "error: $*" >&2
    exit 1
}

# Every Mach-O file in the app has both slices, and links nothing outside the app and
# the system (a Homebrew library would be missing on the user's Mac).
machos=0
while IFS= read -r -d '' f; do
    file -b "$f" | grep -q 'Mach-O' || continue
    machos=$((machos + 1))
    archs="$(lipo -archs "$f")"
    for arch in arm64 x86_64; do
        case " $archs " in
            *" $arch "*) ;;
            *) fail "${f#"$app"/} has no $arch slice (it has: $archs)" ;;
        esac
    done
    if otool -L "$f" | grep -E '^[[:space:]]' |
        grep -Ev '^[[:space:]]+(/usr/lib/|/System/Library/|@rpath/|@executable_path/|@loader_path/)'; then
        fail "${f#"$app"/} links a library from outside the app and macOS (above)"
    fi
done < <(find "$app" -type f -print0)
[ "$machos" -gt 0 ] || fail "no executables found in $app"
echo "$machos executables, each arm64 and x86_64:"
lipo -info "$app/Contents/MacOS/Tawam" "$daemon"

# Dart looks the Rust functions up by name at runtime. If the linker dropped or hid
# them, the app still builds and signs, and opens a black window.
for symbol in frb_get_rust_content_hash frb_init_frb_dart_api_dl frb_pde_ffi_dispatcher_primary \
    frb_pde_ffi_dispatcher_sync frb_dart_fn_deliver_output store_dart_post_cobject; do
    for arch in arm64 x86_64; do
        exports="$(nm -gU -arch "$arch" "$app/Contents/MacOS/Tawam")"
        grep -q " _$symbol\$" <<<"$exports" || fail "Tawam ($arch) doesn't export $symbol"
    done
done
echo "Tawam exports the Rust functions Dart needs"

# The embedded daemon: its bundle, the login agent that starts it, the same version as
# the app, and the app's oldest macOS (13, for SMAppService).
plist() { /usr/libexec/PlistBuddy -c "Print :$2" "$1"; }
[ -x "$daemon" ] || fail "no tawamd in $helper"
[ "$(plist "$helper/Contents/Info.plist" CFBundleIdentifier)" = app.tawam.Desktop.Daemon ] ||
    fail "TawamDaemon.app's bundle ID isn't app.tawam.Desktop.Daemon"
app_version="$(plist "$app/Contents/Info.plist" CFBundleShortVersionString)"
[ "$(plist "$helper/Contents/Info.plist" CFBundleShortVersionString)" = "$app_version" ] ||
    fail "TawamDaemon.app's version isn't the app's ($app_version)"
agent="$app/Contents/Library/LaunchAgents/app.tawam.Desktop.Daemon.plist"
[ -f "$app/$(plist "$agent" BundleProgram)" ] || fail "$agent doesn't point at tawamd"
for arch in arm64 x86_64; do
    minos="$(otool -arch "$arch" -l "$daemon" | awk '/minos/ { print $2; exit }')"
    [ "$minos" = 13.0 ] || fail "tawamd ($arch) needs macOS $minos, not 13.0"
done
echo "TawamDaemon.app: app.tawam.Desktop.Daemon $app_version, macOS 13.0 and later"

if [ -n "$identity" ]; then
    # Inside out: what's nested first, the app last. The hardened runtime and a secure
    # timestamp are what notarisation asks for. tawamd needs no entitlements; the app
    # only its Release.entitlements (docs/releasing.md says why each is there).
    sign() { codesign --force --timestamp --options runtime --sign "$identity" "$@"; }
    while IFS= read -r -d '' f; do
        sign "$f"
    done < <(find "$app/Contents/Frameworks" -depth \( -name '*.framework' -o -name '*.dylib' \) -print0)
    sign "$helper"
    sign --entitlements app/macos/Runner/Release.entitlements "$app"
fi
codesign --verify --deep --strict --verbose=2 "$app"
codesign --display --verbose=2 "$app" 2>&1 | grep -E '^(Identifier|Authority|Signature|TeamIdentifier|Runtime)' || true

mkdir -p dist
zip="dist/$name.zip"
rm -f "$zip" "$zip.sha256"
ditto -c -k --sequesterRsrc --keepParent "$app" "$zip"

if [ -n "$profile" ]; then
    notary=(--keychain-profile "$profile")
    [ -n "${TAWAM_NOTARY_KEYCHAIN:-}" ] && notary+=(--keychain "$TAWAM_NOTARY_KEYCHAIN")
    result="$(xcrun notarytool submit "$zip" "${notary[@]}" --wait --output-format json)"
    status="$(plutil -extract status raw - <<<"$result")"
    if [ "$status" != Accepted ]; then
        id="$(plutil -extract id raw - <<<"$result" || true)"
        [ -n "$id" ] && xcrun notarytool log "$id" "${notary[@]}" >&2
        fail "notarisation: $status"
    fi
    # The ticket goes in the app, so it opens offline too; then zip it again.
    xcrun stapler staple "$app"
    spctl --assess --type execute --verbose=2 "$app"
    rm -f "$zip"
    ditto -c -k --sequesterRsrc --keepParent "$app" "$zip"
fi

(cd dist && shasum -a 256 "$name.zip" > "$name.zip.sha256")
if [ -z "$identity" ]; then
    echo "Not signed (TAWAM_MACOS_SIGN_IDENTITY unset): $zip is for testing, not for users."
elif [ -z "$profile" ]; then
    echo "Signed, not notarised (TAWAM_NOTARY_PROFILE unset): macOS blocks $zip when downloaded."
fi
echo "$zip"
