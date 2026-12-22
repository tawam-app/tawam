# packaging

- `linux/install.sh`: the installer in the Linux release archive (`just package-linux` builds the
  archive in `dist/`). Installs for one user under `~/.local`, offers to open `tel:` links.
- `fdroid/`: draft F-Droid build recipe (Android ID `app.tawam.mobile`) for the fdroiddata merge
  request: builds from source, unsigned, with the pinned Flutter, Rust and NDK. The listing's texts,
  icon and screenshots are in [`fastlane/metadata/android/`](../fastlane/metadata/android/). What
  F-Droid checks and how to submit: [docs/releasing.md](../docs/releasing.md#f-droid).
- `windows/tawam.iss`: the Windows installer (Inno Setup), built by the release workflow. For one
  user with no administrator, or all users; offers autostart and phone numbers, and the Tawam camera
  for all users.
- `flatpak/icons/`: the desktop app's icons (Linux ID `app.tawam.Desktop`). The Flathub manifest
  comes with Flatpak support in `tawamd` (the Background portal for starting at login).

The launcher, AppStream metadata, D-Bus activation and systemd unit are in
[`desktop/data/`](../desktop/data/). How releases are built and signed:
[docs/releasing.md](../docs/releasing.md).
