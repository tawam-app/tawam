# Releasing and signing

Status: **ready for a first release.** The workflow is in place; nothing is released yet. Every
release follows this page.

Related: [security.md](security.md) for device keys (a different thing: those are generated per
device at runtime and never leave it).

## The Android signing key

Every Android build we ship is signed. Android only installs an update if it is signed with the
**same key** as the version already installed. Lose the key and nobody can update; leak it and
anyone can ship a "Tawam update". So these rules apply to every release, by hand or automated.

### Rules

1. **Create it once, before the first signed APK leaves our hands** (the first alpha). Testers who
   install that APK can only update to builds signed with the same key.
2. **Back it up offline** in at least two places (e.g. a password manager plus an encrypted USB
   drive). Back up the passwords with it.
3. **Never commit it.** `.gitignore` (root and `app/android/`) blocks `*.jks`, `*.keystore` and
   `key.properties`. Don't weaken those rules, and check `git status` before every commit.
4. **CI gets it only as encrypted GitHub secrets**, never as a file in the repo.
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
workflow checks the APK's certificate and stops if it is the debug key.

### CI secrets

In the repo's **Settings → Secrets and variables → Actions**, add:

| Secret | Value |
| --- | --- |
| `ANDROID_KEYSTORE_BASE64` | `base64 -w0 tawam-upload.jks` |
| `ANDROID_KEYSTORE_PASSWORD` | store password |
| `ANDROID_KEY_ALIAS` | `tawam` |
| `ANDROID_KEY_PASSWORD` | key password |

The release workflow decodes the keystore into a temp file, writes `key.properties`, builds, and
deletes both. It runs only on version tags, never on pull requests (forks can't read secrets
anyway).

## Where each store gets its signature

| Channel | Signed by |
| --- | --- |
| GitHub Releases APK | Our key |
| Google Play | Our upload key → re-signed by Google (Play App Signing) |
| F-Droid | F-Droid's key, unless the build is reproducible and they ship our signature |
| Flathub | Flathub signs the repo; no key of ours |

APKs signed by different channels can't update each other, so users switching between
Play/GitHub and F-Droid have to reinstall. Say so on the download page.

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
   - the signed APK (`tawam-1.2.0.apk`) and the Play bundle (`.aab`, a workflow artifact only)
   - the Linux archive (`tawam-1.2.0-linux-x86_64.tar.gz`, built on the oldest supported Ubuntu
     runner so it runs on older distros too)
   - `SHA256SUMS` for both

   and drafts a GitHub Release with them. A tag with a hyphen (`v1.2.0-rc1`) makes a pre-release.
5. Install the APK and the archive from the draft on a real phone and desktop, then publish the
   draft by hand. Upload the `.aab` to Play Console.

To build the Linux archive locally: `just package-linux` (output in `dist/`).

## F-Droid

`packaging/fdroid/app.tawam.mobile.yml` is the draft for a merge request to
[fdroiddata](https://gitlab.com/fdroid/fdroiddata). Before submitting, run it with
`fdroid build -v -l app.tawam.mobile` in an fdroiddata checkout. F-Droid builds from the tag,
with our signing config removed, and signs with its own key. The listing's texts and icon come
from `fastlane/metadata/android/`. Review takes weeks: submit soon after the first release.

