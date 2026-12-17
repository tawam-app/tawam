# Releasing and signing

Status: **current.** Every release follows this page.

Related: [security.md](security.md) for device keys (a different thing: those are generated per
device at runtime and never leave it).

## The Android signing key

Every Android build we ship is signed. Android only installs an update if it is signed with the
**same key** as the version already installed. Lose the key and nobody can update; leak it and
anyone can ship a "Tawam update". So these rules apply to every release, by hand or automated.

### Rules

1. **Create it once, before the first signed APK leaves our hands.** Anyone who
   installs that APK can only update to builds signed with the same key.
2. **Back it up offline** in at least two places (e.g. a password manager plus an encrypted USB
   drive). Back up the passwords with it.
3. **Never commit it.** `.gitignore` (root and `app/android/`) blocks `*.jks`, `*.keystore` and
   `key.properties`. Don't weaken those rules, and check `git status` before every commit.
4. **It never leaves the maintainer's machine.** Not in the repo, not in GitHub secrets, not in
   CI. CI builds unsigned; `scripts/sign-release.sh` signs on the maintainer's machine. A
   leaked upload key would let anyone sign an "update" for the GitHub Releases APK.
5. **Use Play App Signing.** Google holds the app signing key; our key becomes the *upload key*,
   which Google can reset if it is lost. This is the one safety net.

### Create the key

```bash
keytool -genkeypair -v -keystore ~/tawam-upload.jks -alias tawam \
  -keyalg RSA -keysize 4096 -validity 10000
```

Keep the `.jks` file **outside** the repo. Back it up now (rule 2).

### Local signed builds

Create `app/android/key.properties` (ignored by git):

```properties
storeFile=/absolute/path/to/tawam-upload.jks
storePassword=...
keyAlias=tawam
keyPassword=...
```

`app/android/app/build.gradle.kts` reads this file for release builds. Without it they fall back
to the debug key, so `flutter run --release` still works; never publish those. The release
workflow builds unsigned; `scripts/sign-release.sh` checks the signed APK's certificate and stops
if it is the debug key.

### Signing a release

The release workflow builds the APK and the bundle **unsigned** (`TAWAM_UNSIGNED=1`, which
`build.gradle.kts` reads) and attaches them to the draft release. Then, on the maintainer's
machine:

```bash
just sign-release 1.2.0
```

It downloads `tawam-1.2.0-unsigned.apk` and `.aab` from the draft, asks for the key's passwords,
signs the APK (apksigner, v2 and v3) and the bundle (jarsigner, as Google Play wants), refuses
the debug key, puts the signed APK and updated `SHA256SUMS` on the draft in place of the unsigned
files, and keeps the signed bundle in `dist/` for Google Play. It needs the Android SDK's
build tools (`ANDROID_HOME`, default `~/Android/Sdk`) and a JDK. The key is read from
`TAWAM_KEYSTORE` (default `~/tawam-upload.jks`). `scripts/sign-release.sh --files DIR` signs local
unsigned builds without GitHub.

## Where each store gets its signature

| Channel | Signed by |
| --- | --- |
| GitHub Releases APK | Our key |
| Google Play | Our upload key → re-signed by Google (Play App Signing) |
| F-Droid | F-Droid's key, unless the build is reproducible and they ship our signature |
| Flathub | Flathub signs the repo; no key of ours |

APKs signed by different channels can't update each other, so users switching between
Play/GitHub and F-Droid have to reinstall; the download page says so.

## Cutting a release

1. Set the version in `app/pubspec.yaml`: `version: 1.2.0+7`. The part after `+` is Android's
   version code and must go up by one with every release.
2. Add the release to `desktop/data/app.tawam.Desktop.metainfo.xml` (`<release version="1.2.0"
   date="…">`, newest first) and write `fastlane/metadata/android/en-US/changelogs/7.txt` (the
   version code; F-Droid shows it, at most 500 characters).
3. Commit, then tag with the release notes as the tag's message, and push the tag:

   ```bash
   git tag -a v1.2.0 -m "What's new in 1.2.0"
   ```

   ```bash
   git push origin v1.2.0
   ```

4. `.github/workflows/release.yml` checks that the tag matches `pubspec.yaml`, then builds:
   - the unsigned APK and Play bundle (`tawam-1.2.0-unsigned.apk`, `.aab`)
   - the Linux archive (`tawam-1.2.0-linux-x86_64.tar.gz`, built on the oldest supported Ubuntu
     runner so it runs on older distros too)
   - the Windows installer (`tawam-1.2.0-windows-x64-setup.exe`, Inno Setup,
     `packaging/windows/tawam.iss`)
   - `SHA256SUMS` for all of them

   and drafts a GitHub Release with them. A tag with a hyphen (`v1.2.0-rc1`) makes a pre-release.
5. When the workflow is done, sign the Android builds on your machine:
   `just sign-release 1.2.0` (above).
6. Install the APK, the archive and the installer from the draft on a real phone and desktops,
   then publish the draft by hand. Upload `dist/tawam-1.2.0.aab` to Play Console.

To build the Linux archive locally: `just package-linux` (output in `dist/`).

To try the whole build before tagging, run the workflow by hand: `gh workflow run release.yml`
(or Actions → Release → Run workflow). It builds everything at `pubspec.yaml`'s version and keeps
the files on the run, without drafting a release.

## Third-party notices

Every package carries the copyright and license notices of what it compiles in:

- **Dart packages and the Flutter engine**: Flutter collects them; the app shows them on its
  licenses page (Settings → Licenses).
- **Rust crates** (the app's library and tawamd): `app/assets/licenses/rust.txt`, generated by
  `just licenses` with [cargo-about](https://github.com/EmbarkStudios/cargo-about) from
  `Cargo.lock`. `about.toml` lists the licenses we accept and the targets we ship (Android, Linux,
  Windows); `scripts/licenses/rust.hbs` is the file's layout. The app registers it with
  `LicenseRegistry` (`app/lib/src/licenses.dart`), so the licenses page lists every crate. The
  Linux archive (installed beside the binaries by `install.sh`) and the Windows installer ship it
  as `THIRD-PARTY-NOTICES.txt`.
- **Softcam** (the Tawam camera on Windows): `tawam_camera-LICENSE.txt` beside the DLL.

The file is committed, so it stays current like the bindings: after changing dependencies, run
`just licenses` and commit the result. `just licenses-check` (part of `just ci`, so CI runs it on
every PR) fails when the file doesn't match `Cargo.lock`, and the release workflow runs it too
and won't draft a release with stale notices. A crate under a license `about.toml` doesn't accept
also fails it: check the license is GPL-3.0-compatible before adding it there.

## F-Droid

`packaging/fdroid/app.tawam.mobile.yml` is the draft of `metadata/app.tawam.mobile.yml` for a
merge request to [fdroiddata](https://gitlab.com/fdroid/fdroiddata). F-Droid builds the app from
source on its own servers and signs it with its own key:

- **One build, no flavors.** The app has no Google Play services, Firebase or other closed SDKs,
  so F-Droid builds the same release as GitHub. Its Gradle repositories are Google, Maven Central
  and the Gradle Plugin Portal.
- **Rust from source.** Cargokit only downloads precompiled Rust libraries when a crate has a
  `cargokit.yaml` with `precompiled_binaries`; `app/rust` has none, so every build compiles the
  crate. Our Cargokit copy uses the toolchain pinned in `rust-toolchain.toml` (not "stable"), so
  F-Droid, CI and local builds use the same rustc.
- **Unsigned.** The recipe sets `TAWAM_UNSIGNED=1`. Flutter, Rust and the NDK are pinned in the
  recipe to the versions in `.github/workflows/*.yml` (`FLUTTER_VERSION`), `rust-toolchain.toml`
  and `app/android/app/build.gradle.kts` (`ndkVersion`): when one changes, the recipe's
  `srclibs`/`ndk` change with it.
- **Updates.** `AutoUpdateMode: Version` and `UpdateCheckMode: Tags`: F-Droid picks up every
  `vX.Y.Z` tag on its own, reading the version from `app/pubspec.yaml`, and shows
  `fastlane/metadata/android/en-US/changelogs/<version code>.txt`.
- **Listing.** Title, descriptions, changelogs, icon and screenshots come from
  `fastlane/metadata/android/en-US/`; fdroiddata doesn't take them in the merge request.
- **Anti-features: none.** The app talks only to the user's own paired desktops on the local
  network, has no tracking or update check, and its accessibility service (control from the
  desktop) is optional and explained when asked for.
- **Reproducible builds: not yet.** With them, F-Droid would ship our signature and users could
  move between GitHub and F-Droid without reinstalling. fdroiddata can only turn this on for the
  first submission: without it, F-Droid signs with its key for good. Getting there needs the
  GitHub APK and F-Droid's build to match byte for byte (same Flutter, rustc and NDK, and build
  paths remapped out of the Rust library), then `Binaries:` and `AllowedAPKSigningKeys:` in the
  recipe.

Before submitting, run `fdroid lint app.tawam.mobile`, `fdroid rewritemeta app.tawam.mobile` and
`fdroid build -v -l app.tawam.mobile` in an fdroiddata checkout, with the recipe's `commit` set to
the full hash of the release tag. fdroiddata's merge-request template asks for six months of
public development before inclusion, unless an exception applies (the repository went public on
2026-12-15). Review takes weeks.

## Windows

The installer asks who to install for: just this user, without administrator rights, to
`%LOCALAPPDATA%\Programs\Tawam`, or all users, to Program Files. It offers to start tawamd at
sign-in (the same `Run` value as the app's setting) and to make Tawam open phone numbers (Windows
only lets the user choose that, so it opens Settings). The Tawam camera is offered for all users
only: it's registered for the whole machine and loads into any app that lists cameras, so its DLL
must sit in a folder only administrators can write. The uninstaller removes what tawamd wrote too:
Send to entries, the toasts' app ID and, if registered, the camera.

The installer isn't code-signed yet, so Windows SmartScreen warns before running it ("More info"
→ "Run anyway"). Signing needs a code-signing certificate, separate from the Android key; for an
open-source project, SignPath's free plan or Azure Trusted Signing can sign from CI.

