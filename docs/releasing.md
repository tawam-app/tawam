# Releasing and signing

Status: **draft.** Nothing is released yet. Every release follows this page.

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

`app/android/app/build.gradle.kts` must read this file for the release build. Until then, release
builds are signed with the debug key and must not be published.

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
