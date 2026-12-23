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

## Needed from people

- An Apple Developer team ID, and a real iPhone.
- Apple's approval for the multicast entitlement (Wake-on-LAN).
- Every copyright holder's agreement to an App Store exception to the GPL, before any App Store release.
- The maintainer's agreement: the README says Tawam stays on Android, Linux and Windows.

## Decisions

Recorded here as they're made.
