#!/usr/bin/env bash
# Checks an unsigned iPhone release build (`flutter build ios --release --no-codesign`,
# in app/): both extensions are in Runner.app, the entitlements each target would be
# signed with keep the screen's key apart, and the debug-only screen sender isn't in the
# app. CI runs it after the build.
#
#   scripts/check-ios-build.sh [path/to/Runner.app]
#
# An unsigned build carries no entitlements (they're part of the signature), so they're
# read from where signing would take them: each target's CODE_SIGN_ENTITLEMENTS build
# setting, in every configuration, and the file it names.
set -euo pipefail
cd "$(dirname "$0")/.."

app="${1:-app/build/ios/iphoneos/Runner.app}"
fail() {
    echo "error: $*" >&2
    exit 1
}
[ -d "$app" ] || fail "no $app: build it with \`flutter build ios --release --no-codesign\` in app/"

# 1. Both extensions, of the right kind, under the app's bundle ID.
plist() { /usr/libexec/PlistBuddy -c "Print :$2" "$1"; }
app_id="$(plist "$app/Info.plist" CFBundleIdentifier)"
check_extension() { # NAME POINT
    local appex="$app/PlugIns/$1.appex"
    [ -x "$appex/$1" ] || fail "$1.appex isn't in $app/PlugIns"
    local point id
    point="$(plist "$appex/Info.plist" NSExtension:NSExtensionPointIdentifier)"
    id="$(plist "$appex/Info.plist" CFBundleIdentifier)"
    [ "$point" = "$2" ] || fail "$1 is a $point extension, not $2"
    case "$id" in "$app_id".*) ;; *) fail "$1's bundle ID $id isn't under $app_id" ;; esac
    echo "$1.appex: $id ($point)"
}
check_extension BroadcastExtension com.apple.broadcast-services-upload
check_extension ShareExtension com.apple.share-services

# 2. Entitlements. The broadcast extension gets the screen's Keychain group only: no App
# Group (the share extension reads that) and not the device key's group.
settings="$(mktemp)"
trap 'rm -f "$settings"' EXIT
entitlements() { # TARGET CONFIGURATION: the file signing would use
    xcodebuild -project app/ios/Runner.xcodeproj -target "$1" -configuration "$2" \
        -showBuildSettings 2>/dev/null >"$settings"
    local file
    file="$(sed -n 's/^ *CODE_SIGN_ENTITLEMENTS = //p' "$settings")"
    [ -n "$file" ] || fail "$1 ($2) has no CODE_SIGN_ENTITLEMENTS"
    echo "app/ios/$file"
}
groups() { # FILE KEY: one value per line, nothing if the key is absent
    { plist "$1" "$2" 2>/dev/null || true; } | sed -e 's/^ *//' -e '/^Array {$/d' -e '/^}$/d'
}
screen='$(AppIdentifierPrefix)app.tawam.mobile.screen'
device='$(AppIdentifierPrefix)app.tawam.mobile'
app_group=group.app.tawam.mobile
for config in Debug Release Profile; do
    file="$(entitlements BroadcastExtension "$config")"
    [ -z "$(groups "$file" com.apple.security.application-groups)" ] ||
        fail "BroadcastExtension ($config, $file) has an App Group"
    [ "$(groups "$file" keychain-access-groups)" = "$screen" ] ||
        fail "BroadcastExtension ($config, $file): Keychain groups aren't just $screen"

    file="$(entitlements ShareExtension "$config")"
    [ "$(groups "$file" com.apple.security.application-groups)" = "$app_group" ] ||
        fail "ShareExtension ($config, $file): App Group isn't $app_group"
    [ -z "$(groups "$file" keychain-access-groups)" ] ||
        fail "ShareExtension ($config, $file) has a Keychain group"

    file="$(entitlements Runner "$config")"
    # The device key's group first: it's the default, where existing installs keep it.
    [ "$(groups "$file" keychain-access-groups | head -1)" = "$device" ] ||
        fail "Runner ($config, $file): the first Keychain group isn't $device"
done
echo "Entitlements: BroadcastExtension has only $screen; ShareExtension only $app_group"

# 3. The debug sender (tawam_bc_*) is only in the broadcast extension. tawam_ios_* must
# show, so a stripped binary can't pass by hiding both.
symbols() { nm -a "$1" 2>/dev/null | grep -c "$2" || true; }
runner="$app/Runner"
# A debug build's code is in Runner.debug.dylib.
[ -f "$app/Runner.debug.dylib" ] && runner="$app/Runner.debug.dylib"
[ "$(symbols "$runner" tawam_ios_)" -gt 0 ] || fail "${runner#"$app"/} has no tawam_ios_ symbols: can't check it"
while IFS= read -r -d '' f; do
    file -b "$f" | grep -q 'Mach-O' || continue
    [ "$(symbols "$f" tawam_bc_)" -eq 0 ] || fail "${f#"$app"/} has the debug screen sender (tawam_bc_)"
done < <(find "$app" -path "$app/PlugIns/BroadcastExtension.appex" -prune -o -type f -print0)
[ "$(symbols "$app/PlugIns/BroadcastExtension.appex/BroadcastExtension" tawam_bc_)" -gt 0 ] ||
    fail "BroadcastExtension has no tawam_bc_ symbols: can't check it"
echo "No debug screen sender outside BroadcastExtension"

# 4. Dart looks the Rust functions up by name at runtime. If the linker dropped or hid
# them, the app still builds and signs, and opens a black window.
for symbol in frb_get_rust_content_hash frb_init_frb_dart_api_dl frb_pde_ffi_dispatcher_primary \
    frb_pde_ffi_dispatcher_sync frb_dart_fn_deliver_output store_dart_post_cobject; do
    exports="$(nm -gU "$runner")"
    grep -q " _$symbol\$" <<<"$exports" || fail "${runner#"$app"/} doesn't export $symbol"
done
echo "Runner exports the Rust functions Dart needs"
