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
   For a new major or minor version, update the closing line of `site/index.html` too ("Tawam
   1.1 is out.").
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
   - the Mac app (`tawam-1.2.0-macos-universal.zip`), only once Mac signing is on
     ([below](#macos)); until then it's built unsigned and kept on the run, not the release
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
  Windows, iPhone and both Mac chips); `scripts/licenses/rust.hbs` is the file's layout. The app registers it with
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

`packaging/fdroid/app.tawam.mobile.yml` is the draft for a merge request to
[fdroiddata](https://gitlab.com/fdroid/fdroiddata). Before submitting, run it with
`fdroid build -v -l app.tawam.mobile` in an fdroiddata checkout. F-Droid builds from the tag,
unsigned (`TAWAM_UNSIGNED=1`), and signs with its own key. The listing's texts and icon come
from `fastlane/metadata/android/`. Review takes weeks: submit soon after the first release.

## Windows

The installer asks who to install for: just this user, without administrator rights, to
`%LOCALAPPDATA%\Programs\Tawam`, or all users, to Program Files. It offers to start tawamd at
sign-in (the same `Run` value as the app's setting) and to make Tawam open phone numbers (Windows
only lets the user choose that, so it opens Settings). The Tawam camera is offered for all users
only: it's registered for the whole machine and loads into any app that lists cameras, so its DLL
must sit in a folder only administrators can write. The uninstaller removes what tawamd wrote too:
Send to entries, the toasts' app ID and, if registered, the camera.

The installer isn't code-signed yet, so Windows SmartScreen warns before running it ("More info"
→ "Run anyway").

### Code signing (applying, not in effect)

Tawam is applying to SignPath Foundation's free plan for open-source projects. The rules we
follow are in the [code signing policy](code-signing.md). Windows signing has nothing to do with
the Android key: the certificate is SignPath Foundation's and stays on SignPath's servers.

The release workflow already has the steps, switched off. They run only when the repository
variable `SIGNPATH_ENABLED` is `true`:

1. After `flutter build windows`, the `windows` job uploads our own binaries (`tawam.exe`,
   `tawamd.exe`, `tawam_bridge.dll`, `tawam_camera.dll`) as an artifact and asks SignPath to sign
   them (artifact configuration `binaries`). It waits for the approval and puts the signed
   files back before Inno Setup packs them.
2. After Inno Setup, it does the same for the setup exe (artifact configuration `installer`).

So each release needs **two approvals** in SignPath, one per request. Approve only requests
from the release workflow for the tag you just pushed. The run waits up to an hour for each.

To switch it on, after approval:

1. In SignPath: add the trusted build system "GitHub.com" to the project, create the artifact
   configurations from `packaging/windows/signpath/` (slugs `binaries` and `installer`) and the
   signing policy `release-signing`, and create an API token for a user who may submit to it.
2. In GitHub (Settings → Secrets and variables → Actions): add the secret
   `SIGNPATH_API_TOKEN`, and the variables `SIGNPATH_ORGANIZATION_ID`, `SIGNPATH_PROJECT_SLUG`
   and `SIGNPATH_ENABLED=true`. The token never goes in the repository.
3. Run the workflow by hand once (`gh workflow run release.yml`) and check the signatures:
   `Get-AuthenticodeSignature tawam.exe` on Windows.
4. Update the README, the site and [code-signing.md](code-signing.md) to say releases are
   signed, from which version.

Every file SignPath signs says product "Tawam" and the version from `pubspec.yaml` without the
`+build` part (`1.2.0`, `1.2.0-rc1`), which the artifact configurations check: `Runner.rc` for
`tawam.exe`, `packaging/windows/winres/version.rc.in` for `tawamd.exe`, `tawam_bridge.dll` and
`tawam_camera.dll`, and `tawam.iss` for the installer.

Still to do before the first signed release:

- Inno Setup writes the uninstaller itself and only signs it through its own `SignTool`, which
  can't wait for a SignPath approval. Until that's solved, the uninstaller stays unsigned.

## macOS

Status: **built, not released.** No Developer ID yet, so nothing is signed or notarised.

`scripts/package-macos.sh` (`just package-macos`) builds `Tawam.app` for both Mac chips (arm64
and x86_64), with `tawamd` inside it as `Contents/Helpers/TawamDaemon.app`
(`app/macos/embed_tawamd.sh` builds it once per chip and joins them with `lipo`). It checks that
every program in the app has both chips and links nothing from outside the app and macOS, that
the embedded daemon has the right bundle ID, the app's version and macOS 13 as its oldest system,
and that the login agent points at it. Then it zips the app with `ditto` and writes a `.sha256`
beside the zip in `dist/`. A zip, not a disk image: the notarisation ticket is stapled to the app
inside it, so it opens offline too, and there's one step fewer to go wrong.

Signing and notarisation run only when the environment asks for them:

| Set | You get |
| --- | --- |
| nothing | `tawam-VERSION-macos-universal-unsigned.zip`, only ad-hoc signed. For testing: macOS blocks it until the user allows it in System Settings → Privacy & Security |
| `TAWAM_MACOS_SIGN_IDENTITY` | `...-not-notarized.zip`, signed with the hardened runtime. macOS still blocks it when downloaded |
| both, and `TAWAM_NOTARY_PROFILE` | `tawam-VERSION-macos-universal.zip`, signed, notarised and stapled |

The script signs from the inside out: the frameworks, then `TawamDaemon.app`, then `Tawam.app`.
It never asks for, prints or stores a password: the identity and the notary profile stay in the
keychain.

### Hardened runtime and entitlements

Notarisation needs a Developer ID signature, the hardened runtime on every program, and a
secure timestamp. Entitlements, exactly:

- `Tawam.app`, the window: `app/macos/Runner/Release.entitlements`. It says the app isn't
  sandboxed (`tawamd` listens on the network and keeps the device key in the login Keychain),
  and has `network.client` and `network.server`, which only matter in a sandbox. Nothing else:
  release builds of Dart are compiled ahead of time, so no JIT (`allow-jit` is in
  `DebugProfile.entitlements` only), and every framework is signed by our team, so library
  validation stays on.
- `TawamDaemon.app`: none. Its Keychain item is in the login Keychain, which needs no group
  outside a sandbox. It loads only Apple's frameworks, which library validation allows.
  Notifications and the local network need only the `Info.plist` texts it already has.
- Not needed on a Mac: the multicast entitlement, which is for iPhones.

A `tawamd` signed this way (ad-hoc, hardened runtime, no entitlements) was started and made its
Keychain item. Signing with a real identity changes what the Keychain sees, so the first signed
build asks once before it uses a key an unsigned build made.

### Signing on your Mac

1. Make a "Developer ID Application" certificate (only the team's Account Holder can) and
   install it in your login keychain. `security find-identity -v -p codesigning` shows its name.
2. Make an App Store Connect API key (Users and Access → Integrations, role Developer), then
   store it for `notarytool` once:

   ```bash
   xcrun notarytool store-credentials tawam-notary --key AuthKey_XXXX.p8 --key-id XXXX --issuer ISSUER-ID
   ```

3. Build:

   ```bash
   TAWAM_MACOS_SIGN_IDENTITY="Developer ID Application: NAME (TEAMID)" \
     TAWAM_NOTARY_PROFILE=tawam-notary just package-macos 1.2.0
   ```

4. Check it: `spctl --assess --type execute --verbose=2 Tawam.app` says "Notarized Developer ID".

### Signing in the release workflow

The `macos` job in `release.yml` always builds the zip. Until the repository variable
`MACOS_SIGNING_ENABLED` is `true` it's unsigned, kept on the run as the artifact
`macos-unsigned` and **not** put on the release: an unsigned Mac app on the release page would
look like a supported download that macOS then refuses to open. A failure of that job doesn't
hold back the release either. Once the variable is `true`, the signed and notarised zip goes on
the draft with the other files, and a failure stops the release.

To switch it on, add these secrets (Settings → Secrets and variables → Actions):
`MACOS_CERTIFICATE_P12` (the Developer ID certificate and its key, exported as `.p12`, then
`base64`), `MACOS_CERTIFICATE_PASSWORD`, `APPLE_NOTARY_KEY_P8` (the API key file's text),
`APPLE_NOTARY_KEY_ID` and `APPLE_NOTARY_ISSUER_ID`. Then set `MACOS_SIGNING_ENABLED=true` and run
the workflow by hand once. The job puts them in a keychain of its own and deletes it at the end.
Unlike the Android key, a Developer ID can be revoked and replaced by Apple, which is why it may
live in CI. If you'd rather keep it off GitHub, leave the variable unset, sign on your Mac as
above and upload the zip to the draft.

## iPhone and TestFlight

Status: **not started.** Nothing is uploaded automatically, and there's no team yet.

CI builds the iPhone app for a device without signing it (`just build-ios`) and checks that
both extensions are in it, that their entitlements files keep the screen's key apart, and that
the debug-only screen sender isn't in a release build. An unsigned build carries no entitlements,
so `scripts/check-ios-build.sh` reads the file each target's `CODE_SIGN_ENTITLEMENTS` names, in
every configuration.

The first TestFlight build, by hand:

1. Set the team on the Runner, ShareExtension and BroadcastExtension targets in Xcode (Signing
   & Capabilities, automatic signing).
2. In App Store Connect, add an app with the bundle ID `app.tawam.mobile`.
3. Build and upload: `flutter build ipa --release` in `app/`, then upload
   `build/ios/ipa/*.ipa` with Apple's Transporter app (or Xcode's Organizer).
4. Answer the export question: Tawam uses only standard encryption (TLS 1.3 over QUIC).
5. Add internal testers (people in the team; no review needed). External testers need Apple's
   beta review first.
6. Try what [ios-macos.md](ios-macos.md) lists as untried, on a real iPhone.

## Apple: what the owner must do

In this order:

1. **Join the Apple Developer Program** as an organisation (the store shows its name) and note
   the team ID. It isn't secret, but none is committed yet.
2. **Register the bundle IDs** (Certificates, Identifiers & Profiles → Identifiers):
   `app.tawam.mobile` (the iPhone app), `app.tawam.mobile.share` (share extension),
   `app.tawam.mobile.broadcast` (screen broadcast), and for the Mac `app.tawam.Desktop` and
   `app.tawam.Desktop.Daemon`.
3. **Make the App Group** `group.app.tawam.mobile` and turn it on for `app.tawam.mobile` and
   `app.tawam.mobile.share` only. Never for the broadcast extension.
4. **Keychain groups** need no registration: `TEAMID.app.tawam.mobile` (the app's own, with the
   device key) and `TEAMID.app.tawam.mobile.screen` (the app and the broadcast extension) come
   from the entitlements files and the team.
5. **Ask Apple for the multicast entitlement**
   (`com.apple.developer.networking.multicast`) for `app.tawam.mobile`, saying it's for
   Wake-on-LAN. Once granted, add it to `app/ios/Runner/Runner.entitlements`. Everything else
   works without it.
6. **Try the iPhone app on a real iPhone** (step 1 of TestFlight is enough to run it from Xcode).
7. **Get the copyright holders' answer on the App Store.** Tawam is GPL-3.0-or-later. Apple's
   terms add limits the GPL doesn't allow, so the App Store needs every copyright holder to agree
   to an exception for it. Ask before any App Store release, and before inviting external
   TestFlight testers.
8. **Make a Developer ID Application certificate and an App Store Connect API key**, and sign
   and notarise a Mac build ([above](#signing-on-your-mac)). Open it on a Mac that never had a
   Tawam build, and on an Intel Mac.
9. Optionally, **sign Mac builds in the release workflow** ([above](#signing-in-the-release-workflow)).
10. **Upload to TestFlight** ([above](#iphone-and-testflight)).
11. When a build is signed, update the README, the site and [code-signing.md](code-signing.md).
