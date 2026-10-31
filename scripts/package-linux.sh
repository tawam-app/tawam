#!/usr/bin/env bash
# Builds the Linux release archive: dist/tawam-VERSION-linux-x86_64.tar.gz with
# the desktop app, tawamd beside it, the files packages install (share/) and
# install.sh, LICENSE and the Rust crates' notices. VERSION defaults to the one in
# app/pubspec.yaml.
#
#   scripts/package-linux.sh [VERSION]
set -euo pipefail
cd "$(dirname "$0")/.."

version="${1:-$(sed -n 's/^version: *\([^+]*\).*/\1/p' app/pubspec.yaml)}"
name="tawam-$version-linux-x86_64"
out="dist/$name"

(cd app && flutter build linux --release)
cargo build --release --locked -p tawam-desktop --bin tawamd

rm -rf "$out"
mkdir -p "$out"
cp -a app/build/linux/x64/release/bundle/. "$out/"
install -m755 target/release/tawamd "$out/tawamd"
install -m755 packaging/linux/install.sh "$out/install.sh"
install -m644 LICENSE "$out/LICENSE"
# The Rust crates' notices (the app's and tawamd's); Flutter's are in the app's licenses page.
install -m644 app/assets/licenses/rust.txt "$out/THIRD-PARTY-NOTICES.txt"

share="$out/share"
install -Dm644 desktop/data/app.tawam.Desktop.desktop "$share/applications/app.tawam.Desktop.desktop"
install -Dm644 desktop/data/app.tawam.Desktop.metainfo.xml "$share/metainfo/app.tawam.Desktop.metainfo.xml"
install -Dm644 desktop/data/app.tawam.Desktop.Daemon.service "$share/dbus-1/services/app.tawam.Desktop.Daemon.service"
install -Dm644 desktop/data/tawamd.service "$share/systemd/user/tawamd.service"
for dir in packaging/flatpak/icons/*/; do
    size="$(basename "$dir")"
    for icon in "$dir"app.tawam.Desktop*; do
        install -Dm644 "$icon" "$share/icons/hicolor/$size/apps/$(basename "$icon")"
    done
done

tar -C dist -czf "dist/$name.tar.gz" --owner=0 --group=0 "$name"
echo "dist/$name.tar.gz"
