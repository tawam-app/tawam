# iPhone and Mac support

Status: **plan, in progress** on the `ios-macos` branch. Nothing here ships yet.

Goal: an iPhone app that works with Tawam on Linux, Windows and macOS, and a Mac desktop that
works with both phones, as close to what Android has as Apple allows.

"Works" is claimed per feature and per pair only after a test on real hardware. The simulator has
no Bluetooth, camera or ReplayKit broadcast, so it can't stand in for that.

## What the iPhone can do

| Feature | Way on iPhone | Compared with Android |
| --- | --- | --- |
| Pairing, encryption, discovery | shared core; Bonjour through Network.framework | same |
| Files, links | share extension, document picker, Photos | same while open; background is limited |
| Notifications on the desktop | ANCS: the desktop reads them over Bluetooth LE | read and dismiss; some have an action; **no typed reply** |
| Clipboard, desktop to phone | written when the app runs | delayed until it runs |
| Clipboard, phone to desktop | paste button, share sheet, Shortcuts | **by hand**: iOS has no background clipboard access |
| Webcam | AVFoundation + VideoToolbox | app must stay open |
| Mirroring, with sound | ReplayKit broadcast extension | the user starts it; protected content is black |
| Controlling the mirrored screen | no app API. Research only: the desktop as a Bluetooth HID mouse | **not promised** |
| Phone's players on the desktop | Apple Media Service (AMS) over Bluetooth LE | play state, track, commands |
| Desktop's players on the phone | in the app; Live Activity to be tried | no permanent system player |
| Battery | UIDevice; Bluetooth battery service | same or delayed |
| Calls | desktop opens the dialler | the app must be open; the user confirms |
| Find my phone | sound or local notification when woken | not if the app was force-quit; can't beat silent mode |
| Flashlight, brightness | AVCaptureDevice, UIScreen | app open |
| Ringer, system volume, Do Not Disturb sync | none | **not possible** |
| Lock, sleep, wake the desktop | shared core; wake needs the multicast entitlement | same |

iOS suspends an app soon after it leaves the screen, so the QUIC link can't be permanent. The
proposal is a Bluetooth LE side channel: the desktop is the peripheral, the app has the
`bluetooth-central` background mode, and the desktop wakes it for short work. Bluetooth only
wakes; content keeps going over the existing pinned QUIC link. No push server and no silent-audio trick.

## Progress

- Phase 0 done on the simulator: Bonjour, pairing and reconnecting. Not yet tried on an iPhone.
- Phase 1 done. Desktops only show the screen, webcam, ringer and volume of a phone that has them;
  the Android screens don't use it yet.
- Phase 2, files, links, clipboard and the share extension, on the simulator: files both ways, and
  a file, a link and text shared while the desktop was off, sent after the app was killed and
  reopened. Not tried: the share sheet's own screen, the pickers, the Paste button, an iPhone.
  Installing on one needs a team with the App Group; no team ID is committed.
- Phase 2, controls: battery, find my phone, flashlight, brightness, calling a number and the
  desktop's power. Ringing was tried from the Mac's `tawamd` to the simulator, which has no
  battery or flashlight and ignores brightness: those need an iPhone. It rings only while Tawam is
  on screen, at the volume the phone is set to.
- Phase 3: `tawamd` runs on macOS. Paired with the iPhone app in the simulator and with the
  headless Android dev phone, which also sent it a file. `app/macos` is the Flutter window
  (macOS 13+, for SMAppService); it embeds `tawamd` as `Contents/Helpers/TawamDaemon.app`, which
  owns the menu bar icon, UserNotifications and file choosers, so they outlive the window. Seen
  with the headless phone on an unsigned build: pairing, files, phone notifications reaching
  Notification Center and removed when the phone removes them, the window restarting `tawamd`.
  The file chooser opens and leaves the rest running. Not clicked by anyone yet: the menu bar's
  entries, a notification's buttons and typed reply, picking and dropping files. Not yet:
  Do Not Disturb, and starting at login, which needs a signed app.
- Phase 3, video and media with Android. The Mac window shows the phone's screen with its sound,
  taps, typing and buttons, and its camera (in the window only: no camera for other apps until
  phase 4). The phone's players show in Now Playing; the Mac turns its whole volume down for calls
  but can't pause or show its own players (no public API). Seen with the headless phone on an
  unsigned debug build: the decoded screen and camera pictures saved from the window, the camera
  turned and mirrored, Home and Back reaching the phone, and 10 sessions in one window and 10
  windows opened and closed leaving no extra threads, files or processes. Not tried: a real
  phone, Now Playing showing and its buttons, scrolling and typing on the real window, recording.
- Phase 4, the iPhone's camera as a webcam, on the simulator with a drawn picture in place of the
  camera (it has none), against the `desktop` example (`scripts/ios-camera-e2e.py`): the user
  saying no, H.264 arriving and decoding to the right picture, switching cameras, a keyframe
  asked for, a second request taking over, stopping from either side, the app leaving the screen
  (and a request while it's away), and the link lost. Linux, Windows and macOS enable only the
  webcam for an iPhone. Not tried: a real camera, the consent and permission prompts by hand,
  rotation on a held phone, a Linux, Windows or Mac window showing it.
- Phase 4, the iPhone's screen (decision 9): the core and `tawamd` half. Grants,
  the `tawam-media/1` connection, the helper's client half in the core and `tawamd` showing a
  helper's screen in the usual window, tested in `core/tests/media_helper.rs` and
  `desktop/tests/helper_mirror.rs`, and by hand with the headless phone's `helper-screen:` step.
- Phase 4, the iPhone's screen: the app and its broadcast extension (`app/ios/BroadcastExtension`,
  `app/broadcast`). The simulator runs no broadcast, so a debug-only sender in the app sends a
  drawn screen through the extension's own code to the `desktop` example
  (`scripts/ios-screen-e2e.py`): mirroring off, the user saying no, the screen arriving upright as
  880×1920 and, turned, 1920×880, with its sound, a keyframe asked for, stopping from either side,
  the picker waiting and cancelled, the app leaving while asking (and a request while it's away),
  and the desktop gone. The Keychain record and the device key's group are tested in
  `RunnerTests`. Linux, Windows and macOS show the screen of an iPhone that offers a helper. Not
  tried: a real iPhone (a real broadcast, the extension's memory with the hardware encoder, the
  lock screen, protected content), a desktop window showing it.
- Phase 6, the part that needs no Apple account. CI has a `macos` job (Rust checks and tests on a
  Mac, and the universal release build) and an `ios` job (clippy for the iPhone, `RunnerTests` on
  an iPhone 17 simulator, an unsigned device build checked by `scripts/check-ios-build.sh`).
  `scripts/package-macos.sh` makes the universal zip, signed and notarised only when given an
  identity and a notary profile; the release workflow builds it and puts it on a release only
  once signing is on. Tried on one Apple silicon Mac: the unsigned zip, both chips' `tawamd` from
  it answering `get_state` (Intel under Rosetta), and a hardened-runtime `tawamd`. Not tried: a
  real Developer ID, notarisation, an Intel Mac, the workflows on GitHub, TestFlight. What the
  owner must do: [releasing.md](releasing.md#apple-what-the-owner-must-do).
- Known risks to check on hardware: iOS may close the app's socket while it's suspended; macOS may
  ask before a background program reads the clipboard; a rebuilt unsigned `tawamd` may be asked
  for Keychain access again.

## Phases

Each ends with a review and passing checks before the next starts.

0. **Foundation.** `app/ios`, Rust building for iOS, phone core started from Swift, the device key
   sealed by the Keychain, Bonjour discovery, correct platform in `Hello`, UI shows the phone role.
   Done when: the simulator pairs with `just dev-desktop` and reconnects after a relaunch.
1. **Capabilities.** Fill in `Hello.capabilities` and hide on each side what the other can't do.
   Peers that send none are today's Android builds and keep every feature.
2. **iPhone basics.** Files, links, clipboard, share extension, battery, desktop power, flashlight,
   brightness, find my phone.
3. **Mac desktop.** `tawamd` on macOS (`desktop/src/macos/`), Flutter window, menu bar icon,
   notifications, clipboard, files, media, power, launch at login. Works with Android first.
4. **iPhone video.** Webcam, then mirroring with sound. Mac decode, and a Mac virtual camera
   (a CoreMediaIO system extension: needs signing and approval).
5. **Bluetooth.** Wake channel, ANCS notifications, AMS media: Linux, then Windows, then macOS,
   each after a small proof on hardware.
6. **Release.** Signing, notarisation, TestFlight, CI for iOS and macOS, docs, store texts.

## Pairs that must work

| | Linux | Windows | macOS |
| --- | --- | --- | --- |
| **Android** | today; must not change | today; must not change | **new: every Android feature macOS allows** (phase 3) |
| **iPhone** | new | new | new |

Android with macOS isn't held back by iPhone's limits: notifications with typed replies, automatic
clipboard, mirroring with control and sound, webcam, media both ways, calls and phone controls are
all in scope. Phase 3 isn't done until each is tested between a real Android phone and a Mac,
including an Android phone on the released 1.1.1. The webcam needs phase 4's Mac virtual camera.

## Needed from people

- An Apple Developer team ID, and a real iPhone.
- Apple's approval for the multicast entitlement (Wake-on-LAN).
- Every copyright holder's agreement to an App Store exception to the GPL, before any App Store release.
- The maintainer's agreement: the README said Tawam stays on Android, Linux and Windows; it now
  says iPhone and Mac versions are being built, not released.
- The Apple accounts, IDs and certificates, in order: [releasing.md](releasing.md#apple-what-the-owner-must-do).

## Decisions

Made by Claude and Codex, before phase 0. Nothing here has been tried on hardware yet.

1. **Swift to Rust: a narrow C ABI** (`app/rust/src/ios/`), the counterpart of `android.rs`: calls
   never block, commands come through queues with a wake callback. Dart keeps using FRB. Swift must
   not depend on the Flutter engine.
2. **Extensions never get the device key.** The share extension queues files in an App Group for the
   app to send. For the screen, see decision 9.
3. **Discovery: Network.framework** resolves desktops and hands addresses to the core, for pairing,
   reconnecting and diagnosis alike. `mdns-sd` stays everywhere else.
4. **Bluetooth wake is an experiment**, not a delivery guarantee: App Review may object, and a
   force-quit app isn't reliably woken. It uses a per-pair secret given over QUIC, a counter against
   replays, and ends on unpairing.
5. **ANCS and AMS need a proof per desktop system**; one that fails is dropped there. macOS is the
   least certain. The bond is tied to the pairing by a challenge, never by name or address.
6. **macOS IPC: peer-to-peer zbus on a private Unix socket**, checking the peer's user ID. A signed
   menu bar app holds notifications and clipboard; networking is in an embedded agent.
7. **Capabilities: an empty list means a build from before them**, read as a fixed list of what those
   builds had. New builds always send a list. Unknown names grant nothing.
8. **Hardware proofs come early.** ANCS, Bluetooth wake and capture are tried as soon as there's an
   iPhone to test on, alongside phases 1 to 3, so phases 4 and 5 aren't planned on hope.
9. **The iPhone's screen goes over a helper connection.** iOS suspends the app when the user leaves
   it, so a ReplayKit broadcast extension captures and sends. (iOS 27 has ScreenCaptureKit, which
   needs none: later, for those.) It gets a key pair made for one session, never the device key:
   - Over the main link the app sends `MediaHelper { session_id, helper_id }` for the screen session
     the desktop just asked for; the desktop answers `MediaHelperReady { session_id,
     connect_ttl_ms }`. Only to a desktop that says `mirror.helper/1`; others get a refusal.
   - The extension connects to the same UDP port (firewalls let in only that one) with ALPN
     `tawam-media/1`, pinning the desktop. That ALPN never leads to a normal session, pairing, the
     hub or the bulk acceptor, and a helper's ID on `tawam/1` is a stranger's.
   - A grant is in memory only, tied to phone, session and helper, used once, and timed by the
     desktop's own clock: 60 s to connect, 4 h at most. Unpairing, a stop or a restart ends it.
   - A helper may send `MediaInfo`, `MediaStop`, one H.264 screen stream and one AAC stream, and gets
     `MediaControl` and `MediaStop`. Anything else closes the connection.
   - The private key is in a Keychain group only the app and this extension share, not the App
     Group, which the share extension reads too. A broadcast started without a grant ends at once.
   - The app asks its user, naming the desktop, and only while it's on screen: in the background,
     with mirroring off, or for a desktop without `mirror.helper/1` the desktop gets a refusal and
     nobody is asked. Nothing starts without the user tapping **Continue** in Tawam, then **Start
     Broadcast** in iOS's own sheet (`RPSystemBroadcastPickerView`, with Tawam's extension chosen
     and no microphone button). The picker shows the time left; past it, it's as if they said no.
   - The core makes the key on **Continue** (`app/rust/src/phone_core/screen.rs`) and sends
     `MediaHelper`, waiting 15 s for `MediaHelperReady` (else `MediaStop { FAILED }`). Only then
     does the app write the record: session key, desktop ID, the address the app is connected to,
     session ID, max size, sound, and an expiry 3 s before the desktop's own deadline. So a record
     exists only for a live grant, and is never older than the grant. One item, service
     `app.tawam.mobile.screen`, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` (a broadcast can
     only be started on an unlocked phone), not synchronizable, never logged. It's wiped at launch,
     on refusal, stop, a new request, unpairing and expiry. The extension reads it, deletes it,
     then checks it: with none, an expired or a broken one it ends at once with
     `finishBroadcastWithError` and connects to nothing.
   - The device key's Keychain item is named into the app's own group
     (`$(AppIdentifierPrefix)app.tawam.mobile`, first in the app's entitlements, as the default
     was before), so the extension can't read it and existing
     installs still find theirs. The extension's entitlements list only the screen's group and no
     App Group.
   - The extension links its own small Rust library (`app/broadcast`: the helper link and a C ABI,
     one thread, no Flutter): 4.1 MB linked, release. It turns the picture upright itself (the
     desktop's window doesn't turn screens), lets VideoToolbox scale it to the size asked for in
     multiples of 8, encodes nothing until the link is up, drops frames when the encoder or the link is behind (at most 3 in the encoder,
     2 turned copies), and sends what apps play as AAC-LC at the rate ReplayKit gives. Never the
     microphone. It follows `MediaControl` (keyframe, frame rate, bitrate) and ends the broadcast
     with words saying why when the desktop stops or the link is lost.
   - The session ends when the desktop stops it, the user stops the broadcast or taps Cancel,
     unpairing, the helper's link is lost, or the desktop's 4 h. The app's own link dropping while
     iOS suspends it doesn't end it.
   - Memory, estimated (the simulator's encoder is software and needs 180–330 MB at 880×1920,
     nothing like a phone's): the helper link at most about 6.5 MB (its queues and send window),
     usually under 1 MB; turned copies up to 9 MB, only while the phone is on its side; the AAC
     encoder under 1 MB. The hardware encoder's own buffers need a real iPhone to measure against
     the extension's 50 MB.
