# Onboarding: phone and desktop

The first run on both apps, and how each Android permission is asked for. Status: **current as
of 1.0.** The code is `app/lib/src/onboarding.dart` (both first runs), `explain.dart` (the
explanations, shared with Settings) and `setup_card.dart` (the desktop's setup).

## Principles

1. **One feature, one ask, one reason.** Every permission is asked for on a screen of its own that
   says what the feature does, what data it touches, where that data goes (only the paired desktop,
   over the local network) and what happens if the user says no.
2. **"Not now" turns the feature off, not just the screen.** Saying no sets that feature's switch
   off, so Tawam never nags and never runs half-working. Settings shows it as off with a
   "Turn on" that brings back the same explanation and then the Android prompt.
3. **Ask at the moment of use where we can.** Onboarding asks only for what the always-on link
   needs (status notification, notification access, running in the background). Camera, screen
   sharing and screen control are asked for the first time they're used, never at first run.
4. **Never block.** Every step but "Done" can be skipped, pairing included. The app works with no
   optional permission at all: clipboard, files and links need none.
5. **Our explanation first, Android's dialog second.** Play's "prominent disclosure" rule: the
   disclosure is in the app, before the system prompt, not hidden in a privacy policy, and it ends
   in an affirmative button ("Allow" / "Turn on"), with a decline button of equal weight.

## Phone: what is asked, and why

| Permission / access | Feature | When asked | If the user says no |
|---|---|---|---|
| `POST_NOTIFICATIONS` (13+, runtime) | Status notification with Send clipboard, transfer progress, incoming links and calls | Onboarding | Link still works; no progress, no link/call prompts. Banner in the home screen: "Notifications are off" |
| Notification access (`NotificationListenerService`, special access) | Phone notifications on the desktop, reply, dismiss | Onboarding, with a full disclosure | `notifications` switch set off |
| Battery exemption (`REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`) | Keep the connection open in the background | Onboarding | Works while the app is open or recently used; "Run in the background" in Settings |
| `CAMERA` (runtime) | Scan the pairing QR; phone as webcam | When the user taps "Scan QR code" or the desktop first asks for the camera | Pair by code; `camera` switch set off |
| MediaProjection (system consent every session) | Show this screen on the desktop | When the desktop first asks | `screen_mirror` switch set off |
| `RECORD_AUDIO` (10+, runtime) | The phone's sound while showing its screen, through playback capture; never the microphone | When the desktop first asks to show the screen, with `screen_sound` on, right before MediaProjection's consent | The screen shows without sound; the window says why; App info to allow it later |
| Accessibility service "Tawam control" | Control the phone from the mirror window | Only from the mirror card's switch, after its own `_explain()` dialog | `screen_control` stays off (default) |
| `WRITE_EXTERNAL_STORAGE` (≤ Android 9 only) | Save received files into Download | First file received on Android 8–9 | Files stay in the app's folder, "Receive files" explains |
| Modify system settings (`WRITE_SETTINGS`, special access) | Brightness from the desktop's phone controls | Only from "Allow brightness" in the phone controls card, which opens Android's screen | Brightness can't be set from the desktop; the other controls work |
| Normal (no prompt): `INTERNET`, network/Wi-Fi state, `CHANGE_WIFI_MULTICAST_STATE`, `WAKE_LOCK`, `RECEIVE_BOOT_COMPLETED`, `FOREGROUND_SERVICE*`, `ACCESS_NOTIFICATION_POLICY`, `VIBRATE` | The link, mDNS discovery, start after reboot, the ringer and Find my phone | — | — |

## Phone: the first run

```
Welcome → Pair → Status notification → Your notifications → Run in the background → Phone maker's battery saver → What's on → Done
```

Pairing is skipped once paired, and each permission step when Android already allows it.

1. **Welcome**. One screen: what Tawam is, "Everything stays between your phone and your
   computer; nothing goes through the internet or to us." Buttons: Get started.
2. **Pair**. "Not now" goes on to the permission steps instead of finishing, so a user
   (and a Play reviewer, who has no desktop) still sees every disclosure. Wording uses "your
   desktop" when nothing is paired.
3. **Status notification**. Buttons: **Allow** / **Not now**.
4. **Your notifications on your desktop**: the prominent disclosure. It says:
   - what is read: the notifications apps post (app name, title, text, and reply actions);
   - where it goes: only to the paired desktop, over the local network, end-to-end encrypted; not
     stored by Tawam on the phone, not sent anywhere else;
   - what is left out: password managers, banking apps and one-time codes are off by default;
   - how to stop: the switch in Settings, or Android's notification access settings.
   Buttons: **Allow** (opens Android's settings) / **Not now** (sets `notifications` off).
   The "Allow restricted settings" hint is shown only when the install isn't from Play
   (Play installs are exempt from restricted settings; F-Droid and APK installs aren't).
5. **Run in the background**. **Not now** leaves it in
   Settings; nothing is turned off, since the link still works in the foreground.
6. **Your phone maker's battery saver** (`PhoneMaker.kt`, `maker_settings.dart`), only on phones
   whose maker adds its own (Huawei/Honor, Xiaomi, Samsung, Oppo/Realme/OnePlus, Vivo, Asus): opens
   the maker's screen and says what to turn on. No app can read that setting, so "Done" is the
   user's word. The same item is in Settings, and a home card once Android allows Tawam.
7. **What's on**. One list of the features that need no permission now, each with its
   switch, so the user decides up front: Send/receive clipboard, Receive files, Links from your
   desktop, Let your desktop show this screen, Let your desktop use this camera. A line under the
   last two: "Android asks you the first time your desktop wants it." Screen control is not on
   this list; it's turned on only from the mirror card.
8. **Done**.

Outside the first run:
- Settings / cards: when a feature is on but its permission was revoked in Android (user went to
  App info), the switch shows off with "Allow" rather than failing silently (camera, sound).
- Turning a feature on in Settings shows the same explanation page (`explain.dart`) before the
  Android prompt, so the disclosure is identical in both places.
- Notifications off (turned off, or `POST_NOTIFICATIONS` refused): a banner on the home screen
  leads to Android's dialog or its settings page.
- Camera and QR scanning: the explanation comes before Android's prompt; once Android stops
  showing the dialog, the button goes to App info (`Permissions.kt`). "Pair by code" sits beside
  the scanner.

## Desktop: the first run

The desktop needs no permission prompts of its own, but several things decide whether the phone
can ever connect or whether a feature works. They're one short setup card, not a wizard. The first
run shows while no phone is paired and it hasn't been finished before.

```
Welcome  →  Get Tawam on your phone  →  Set up this desktop  →  pairing code/QR  →  main window
```

1. **Welcome**: what Tawam is, and that everything stays on the user's own network.
2. **Get Tawam on your phone**: a QR code for tawam.app's download section, with the store links.
3. **Set up this desktop**: the setup card (`setup_card.dart`, `desktop_setup.dart`), each item
   done or one click away:
   - **Start Tawam when you log in**: on Linux the user's XDG autostart entry (which wins over the
     system one; the systemd user unit is disabled when it's turned off), on Windows the user's
     `Run` registry key.
   - **Call numbers you click** (Linux): make Tawam the `tel:` handler. Offered, not imposed: it
     says which app holds it now (KDE Connect, say) and changes it only on click; turning it off
     gives the links back. On Windows the installer offers this instead.
   - **Send from your file manager**: "Send with Tawam" in Dolphin or Files, "Send to" in Explorer.
   - Warnings only when something can't work: no notification service, or no clipboard access in
     this session (GNOME on Wayland, see [clipboard.md](clipboard.md)).
4. **Pair your phone** opens pairing: the QR beside the 6-digit code. Under it, folded, "Your phone
   doesn't see this desktop?": same network, then the firewall fix: the ufw and firewalld commands
   for Tawam's UDP port (47120) and mDNS (UDP 5353) on Linux, a PowerShell line for Windows
   Firewall on Windows.
5. The setup card is also in desktop Settings, under "This desktop", so "Later" is never lost.

The phone as webcam needs `v4l2loopback` on Linux, which needs root, so it's not in the card: the
first time the user taps "Use its camera" and it's missing, the window's **Install** sets it up as
an administrator (`camera_setup.dart`).
