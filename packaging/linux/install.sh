#!/usr/bin/env bash
# Installs Tawam for this user from the unpacked release archive: the program
# in ~/.local/lib/tawam, `tawam` and `tawamd` in ~/.local/bin, and the launcher,
# icons, AppStream metadata, D-Bus activation and systemd user unit under
# ~/.local/share and ~/.config. No root needed.
#
#   ./install.sh              install, or update over an earlier install
#   ./install.sh --tel        also make Tawam open phone numbers, without asking
#   ./install.sh --no-tel     never ask about phone numbers
#   ./install.sh --uninstall  remove it again (keeps pairings in ~/.local/share)
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
config="${XDG_CONFIG_HOME:-$HOME/.config}"
lib="$HOME/.local/lib/tawam"
bin="$HOME/.local/bin"
app_id=app.tawam.Desktop
tel=x-scheme-handler/tel

tel_mode=ask
action=install
for arg in "$@"; do
    case "$arg" in
        --tel) tel_mode=yes ;;
        --no-tel) tel_mode=no ;;
        --uninstall) action=uninstall ;;
        -h | --help) sed -n '2,10s/^# \{0,1\}//p' "$0"; exit 0 ;;
        *) echo "Unknown option: $arg (try --help)" >&2; exit 2 ;;
    esac
done

refresh() {
    command -v update-desktop-database >/dev/null && update-desktop-database -q "$data/applications" || true
    command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$data/icons/hicolor" || true
    command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 >/dev/null 2>&1 || true
    command -v systemctl >/dev/null && systemctl --user daemon-reload 2>/dev/null || true
}

if [ "$action" = uninstall ]; then
    systemctl --user disable --now tawamd.service 2>/dev/null || true
    pkill -x tawamd 2>/dev/null || true
    rm -rf "$lib"
    rm -f "$bin/tawam" "$bin/tawamd" \
        "$data/applications/$app_id.desktop" \
        "$data/metainfo/$app_id.metainfo.xml" \
        "$data/dbus-1/services/$app_id.Daemon.service" \
        "$config/systemd/user/tawamd.service" \
        "$config/autostart/$app_id.Daemon.desktop" \
        "$data/kio/servicemenus/tawam-send.desktop"
    rm -rf "$data/nautilus/scripts/Tawam"
    find "$data/icons/hicolor" -name "$app_id*" -delete 2>/dev/null || true
    refresh
    echo "Tawam is uninstalled. Pairings and settings stay in $data/tawam; delete it to forget them."
    echo "The device key may be in your keyring, as \"Tawam device key\": without $data/tawam it's no longer used, and you can delete it there."
    exit 0
fi

[ -x "$here/tawam" ] && [ -x "$here/tawamd" ] || {
    echo "Run this from the unpacked Tawam archive (tawam and tawamd go beside it)." >&2
    exit 1
}

# Replace the program. A running daemon keeps its old copy until it restarts.
mkdir -p "$lib" "$bin"
rm -rf "$lib.new"
mkdir "$lib.new"
cp -a "$here/tawam" "$here/tawamd" "$here/lib" "$here/data" "$lib.new/"
# The licenses travel with the binaries.
cp -a "$here/LICENSE" "$here/THIRD-PARTY-NOTICES.txt" "$lib.new/"
rm -rf "$lib"
mv "$lib.new" "$lib"
ln -sf "$lib/tawam" "$bin/tawam"
ln -sf "$lib/tawamd" "$bin/tawamd"

share="$here/share"
install -Dm644 /dev/stdin "$data/applications/$app_id.desktop" \
    < <(sed "s|^Exec=tawam |Exec=$lib/tawam |" "$share/applications/$app_id.desktop")
install -Dm644 "$share/metainfo/$app_id.metainfo.xml" "$data/metainfo/$app_id.metainfo.xml"
install -Dm644 /dev/stdin "$data/dbus-1/services/$app_id.Daemon.service" \
    < <(sed "s|^Exec=.*|Exec=$lib/tawamd|" "$share/dbus-1/services/$app_id.Daemon.service")
install -Dm644 /dev/stdin "$config/systemd/user/tawamd.service" \
    < <(sed "s|^ExecStart=.*|ExecStart=$lib/tawamd|" "$share/systemd/user/tawamd.service")
(cd "$share/icons" && find . -type f) | while read -r icon; do
    install -Dm644 "$share/icons/$icon" "$data/icons/$icon"
done
refresh

# Phone numbers clicked anywhere go to the phone. Another app (KDE Connect,
# say) may already open them, so ask before taking over.
if [ "$tel_mode" != no ] && command -v xdg-mime >/dev/null; then
    current="$(xdg-mime query default "$tel" 2>/dev/null || true)"
    if [ "$current" != "$app_id.desktop" ]; then
        answer=n
        if [ "$tel_mode" = yes ]; then
            answer=y
        elif [ -t 0 ]; then
            what="${current:-nothing}"
            read -r -p "Open clicked phone numbers with Tawam, to call them from your phone? (now: $what) [Y/n] " answer || true
            answer="${answer:-y}"
        fi
        case "$answer" in
            [Yy]*) xdg-mime default "$app_id.desktop" "$tel" && echo "Phone numbers now open with Tawam." ;;
            *) echo "Phone numbers keep opening with ${current:-nothing}. Tawam's settings can change this later." ;;
        esac
    fi
fi

case ":$PATH:" in
    *":$bin:"*) ;;
    *) echo "Note: $bin isn't on your PATH; the app menu still finds Tawam." ;;
esac
if command -v gst-inspect-1.0 >/dev/null; then
    gst-inspect-1.0 h264parse >/dev/null 2>&1 \
        || echo "Note: screen mirroring needs GStreamer's H.264 plugins (gstreamer1.0-plugins-bad and gstreamer1.0-libav on Debian and Ubuntu)."
    gst-inspect-1.0 aacparse >/dev/null 2>&1 \
        || echo "Note: the phone's sound needs GStreamer's AAC parser (gstreamer1.0-plugins-good on Debian and Ubuntu)."
fi

echo "Tawam is installed. Open it from your app menu, or run: $lib/tawam"
