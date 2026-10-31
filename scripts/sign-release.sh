#!/usr/bin/env bash
# Signs a release's Android builds on this machine: the upload key never goes
# to GitHub. The release workflow attaches tawam-VERSION-unsigned.apk and .aab
# to the draft release; this downloads them, signs them, puts the signed APK
# and updated SHA256SUMS on the draft in their place, and keeps the signed
# bundle in dist/ for Google Play. See docs/releasing.md.
#
#   scripts/sign-release.sh 1.2.0            sign draft release v1.2.0
#   scripts/sign-release.sh --files DIR      sign the unsigned files in DIR, offline
#
# The key: $TAWAM_KEYSTORE (default ~/tawam-upload.jks), alias $TAWAM_KEY_ALIAS
# (default tawam). Asks for the passwords; they're only passed on to apksigner
# and jarsigner, through the environment.
set -euo pipefail
cd "$(dirname "$0")/.."

keystore="${TAWAM_KEYSTORE:-$HOME/tawam-upload.jks}"
alias="${TAWAM_KEY_ALIAS:-tawam}"
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"

usage() { sed -n '2,13s/^# \{0,1\}//p' "$0"; exit 2; }
[ $# -ge 1 ] || usage

offline=""
case "$1" in
    --files) [ $# -eq 2 ] || usage; offline="$2" ;;
    -h | --help) usage ;;
    *) version="${1#v}" ;;
esac

tools="$(printf '%s\n' "$sdk"/build-tools/*/ | sort -V | tail -1)"
[ -x "${tools}apksigner" ] || { echo "No apksigner in $sdk/build-tools (set ANDROID_HOME)." >&2; exit 1; }
command -v jarsigner >/dev/null || { echo "jarsigner not found: install a JDK (17 or newer)." >&2; exit 1; }
[ -f "$keystore" ] || { echo "No keystore at $keystore (set TAWAM_KEYSTORE)." >&2; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if [ -n "$offline" ]; then
    apks=("$offline"/*.apk)
    aabs=("$offline"/*.aab)
    apk_in="${apks[0]}"
    aab_in="${aabs[0]}"
    version="$(basename "$apk_in" .apk | sed 's/^tawam-//; s/-unsigned$//')"
else
    tag="v$version"
    draft="$(gh release view "$tag" --json isDraft --jq .isDraft 2>/dev/null)" \
        || { echo "No release $tag yet: wait for the release workflow (gh run list --workflow release.yml)." >&2; exit 1; }
    [ "$draft" = true ] || { echo "Release $tag is published: signed releases aren't changed." >&2; exit 1; }
    gh release download "$tag" --dir "$work" \
        --pattern "tawam-$version-unsigned.apk" --pattern "tawam-$version-unsigned.aab" --pattern SHA256SUMS
    apk_in="$work/tawam-$version-unsigned.apk"
    aab_in="$work/tawam-$version-unsigned.aab"
fi

read -rsp "Password for $keystore: " TAWAM_STORE_PASS; echo
read -rsp "Key password (Enter if the same): " TAWAM_KEY_PASS; echo
TAWAM_KEY_PASS="${TAWAM_KEY_PASS:-$TAWAM_STORE_PASS}"
export TAWAM_STORE_PASS TAWAM_KEY_PASS

mkdir -p dist
apk="dist/tawam-$version.apk"
aab="dist/tawam-$version.aab"

# APK: align, then sign (v2 and v3 schemes), then check who signed it.
"${tools}zipalign" -f -p 4 "$apk_in" "$work/aligned.apk"
"${tools}apksigner" sign --ks "$keystore" --ks-key-alias "$alias" \
    --ks-pass env:TAWAM_STORE_PASS --key-pass env:TAWAM_KEY_PASS \
    --out "$apk" "$work/aligned.apk"
certs="$("${tools}apksigner" verify --print-certs "$apk")"
if echo "$certs" | grep -q 'CN=Android Debug'; then
    echo "That's the debug key, not the upload key." >&2
    exit 1
fi
rm -f "$apk.idsig"

# Bundle: Google Play wants it signed with jarsigner, by the upload key.
cp "$aab_in" "$aab"
jarsigner -keystore "$keystore" -storepass:env TAWAM_STORE_PASS -keypass:env TAWAM_KEY_PASS \
    -sigalg SHA256withRSA -digestalg SHA-256 "$aab" "$alias" >/dev/null
jarsigner -verify "$aab" >/dev/null

echo "Signed by: $(echo "$certs" | sed -n 's/.*certificate DN: //p' | head -1)"
echo "Certificate SHA-256: $(echo "$certs" | sed -n 's/.*certificate SHA-256 digest: //p' | head -1)"

if [ -n "$offline" ]; then
    echo "Signed: $apk and $aab"
    exit 0
fi

# Swap the unsigned APK for the signed one on the draft, and fix the checksums.
grep -v -- "-unsigned\.a[pa][kb]$" "$work/SHA256SUMS" > "$work/sums" || true
(cd dist && sha256sum -- "tawam-$version.apk") >> "$work/sums"
sort -k2 "$work/sums" > "$work/SHA256SUMS"
gh release upload "$tag" "$apk" "$work/SHA256SUMS" --clobber
gh release delete-asset "$tag" "tawam-$version-unsigned.apk" --yes
gh release delete-asset "$tag" "tawam-$version-unsigned.aab" --yes

echo "Draft $tag now has the signed APK. Upload $aab to Google Play."
echo "Check the draft, then publish it: gh release view $tag --web"
