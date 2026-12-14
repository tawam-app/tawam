# Onboarding: phone and desktop

The first run on both apps, and how each Android permission is asked for so that a Play reviewer
has nothing to object to. Status: plan. What exists today is in `app/lib/src/onboarding.dart`
(phone: pair → notifications → notification access → battery → done) and `desktop.dart` (opens
pairing at once when no phone is paired).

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

| Permission / access | Feature | When asked | If the user says no | Play risk |
|---|---|---|---|---|
| `POST_NOTIFICATIONS` (13+, runtime) | Status notification with Send clipboard, transfer progress, incoming links and calls | Onboarding | Link still works; no progress, no link/call prompts. Banner in the home screen: "Notifications are off" | Low |
| Notification access (`NotificationListenerService`, special access) | Phone notifications on the desktop, reply, dismiss | Onboarding, with a full disclosure | `notifications` switch set off | **Medium**: personal data; needs disclosure + Data safety entry |
| Battery exemption (`REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`) | Keep the connection open in the background | Onboarding | Works while the app is open or recently used; "Run in the background" in Settings | **Medium–high**: restricted permission, see below |
| `CAMERA` (runtime) | Scan the pairing QR; phone as webcam | When the user taps "Scan QR code" or the desktop first asks for the camera | Pair by code; `camera` switch set off | Low |
| MediaProjection (system consent every session) | Show this screen on the desktop | When the desktop first asks | `screen_mirror` switch set off | Low (system dialog), but FGS declaration |
| `RECORD_AUDIO` (10+, runtime) | The phone's sound while showing its screen, through playback capture; never the microphone | When the desktop first asks to show the screen, with `screen_sound` on, right before MediaProjection's consent | The screen shows without sound; the window says why; App info to allow it later | **Medium**: Android calls it the microphone, so the Data safety form and listing must explain it; FGS declaration below |
| Accessibility service "Tawam control" | Control the phone from the mirror window | Only from the mirror card's switch, after the existing `_explain()` dialog | `screen_control` stays off (default) | **High**: see below |
| `WRITE_EXTERNAL_STORAGE` (≤ Android 9 only) | Save received files into Download | First file received on Android 8–9 | Files stay in the app's folder, "Receive files" explains | Low |
| Normal (no prompt): `INTERNET`, network/Wi-Fi state, `CHANGE_WIFI_MULTICAST_STATE`, `WAKE_LOCK`, `RECEIVE_BOOT_COMPLETED`, `FOREGROUND_SERVICE*` | The link, mDNS discovery, start after reboot | — | — | FGS types need a Console declaration |

## Phone: the new first run

```
Welcome → Pair → Status notification → Your notifications → Run in the background → What's on → Done
```

1. **Welcome** (new). One screen: what Tawam is, "Everything stays between your phone and your
   computer; nothing goes through the internet or to us." Buttons: Get started.
2. **Pair** (as today). "Not now" goes on to the permission steps instead of finishing, so a user
   (and a Play reviewer, who has no desktop) still sees every disclosure. Wording uses "your
   desktop" when nothing is paired.
3. **Status notification**: as today. Buttons: **Allow** / **Not now**.
4. **Your notifications on your desktop**: the prominent disclosure. Must say:
   - what is read: the notifications apps post (app name, title, text, and reply actions);
   - where it goes: only to the paired desktop, over the local network, end-to-end encrypted; not
     stored by Tawam on the phone, not sent anywhere else;
   - what is left out: password managers, banking apps and one-time codes are off by default;
   - how to stop: the switch in Settings, or Android's notification access settings.
   Buttons: **Allow** (opens Android's settings) / **Not now** (sets `notifications` off).
   Keep the "Allow restricted settings" hint, shown only when the install isn't from Play
   (Play installs are exempt from restricted settings; F-Droid and APK installs aren't).
5. **Run in the background**: as today, with the per-maker tips. **Not now** leaves it in
   Settings; nothing is turned off, since the link still works in the foreground.
6. **What's on** (new). One list of the features that need no permission now, each with its
   switch, so the user decides up front: Send/receive clipboard, Receive files, Links from your
   desktop, Let your desktop show this screen, Let your desktop use this camera. A line under the
   last two: "Android asks you the first time your desktop wants it." Screen control is not on
   this list; it's turned on only from the mirror card.
7. **Done**: as today.

Behaviour to change in code:
- `onboarding.dart`: add `welcome` and `features` steps; Pair's "Not now" calls `_next` instead of
  `_finish`; "Not now" on the notification-access step calls `setSettings(notifications: false)`.
- Settings / cards: when a feature is on but its permission was revoked in Android (user went to
  App info), show the switch off with "Android doesn't allow it. Allow" rather than a silent
  failure. `_skipAllowed` on resume already gives the pattern.
- Turning a feature on in Settings runs the same explanation page (reuse `_Page` in a dialog)
  before the Android prompt, so the disclosure is identical in both places.
- Camera: on first `CameraActivity` start, show the explanation before `requestPermissions`; if
  denied twice (Android stops showing the dialog), send to App info.

## Play Store review: where it can go wrong, and the plan for each

**1. Accessibility service (highest risk).** Play allows non-accessibility-tool use only with the
AccessibilityService declaration in the Console, a prominent disclosure + affirmative consent (we
have `_explain()`), and a video showing the disclosure and the feature. Remote control of one's own
phone is a known-accepted use, but rejections are common and slow the whole release.
- Add product flavors `play` and `full` (F-Droid, GitHub). `ControlService` and its manifest entry
  live in `src/full/` only; the `play` mirror card hides "control" and says it's in the GitHub/F-Droid
  build.
- First Play submission: `play` flavor without control. Submit the accessibility declaration in a
  later update once the app is approved, so a refusal can't block launch.

**2. Battery exemption permission.** `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` is restricted to apps
whose core function breaks without it. A device-link app that holds a persistent LAN connection
(no FCM possible: there is no server) is an accepted case, but it's a judgment call.
- Plan A: keep it, and state the reason in the review notes ("persistent local connection to the
  user's computer; no server, so no push messaging").
- Plan B (if refused): `play` flavor drops the permission and opens
  `ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS` (the list, no permission needed) with instructions
  on what to tap. The onboarding step stays; only the button's target changes.

**3. Foreground service types (Android 14+).** Each type needs a Console declaration with a short
video: `connectedDevice` (the link to the desktop, started by the user pairing; qualifies through
`CHANGE_WIFI_MULTICAST_STATE`), `mediaProjection` (only while screen sharing, user-started),
`camera` (only while the webcam runs, user-started), `microphone` (only while screen sharing sends
its sound; playback capture, never the microphone itself). The service must add the media/camera types
only while those run (it does), and must not start them from `BootReceiver` (Android 15 forbids
camera and mediaProjection from boot; connectedDevice is allowed).

**4. Notification access.** No special form, but the review checks the disclosure and the Data
safety form. The disclosure in step 4 above is the evidence; record it for the review video too.

**5. Data safety form and privacy policy.** Declare honestly: personal data handled = notifications
content, clipboard, files, photos/videos (camera, screen); transferred only to the user's own paired
device, encrypted in transit, not collected by the developer, not shared with third parties, no
analytics. Check the current Play wording on user-initiated transfers to the user's own device
before filling it. The privacy policy page says the same, linked from Settings →
About and the listing.

**6. Reviewer access.** Reviewers have no Linux desktop. In "App access" give instructions
(install `tawamd` from the site, or watch the linked demo video), and make sure every disclosure
is reachable without pairing (step 2 change above). Each permission screen should be reachable
from Settings too, so the video can show them.

**7. Least privilege check before submission.** Run `aapt dump permissions` on the release APK and
compare against the table above; plugins add permissions silently (as `CAMERA`'s plugin once did with `RECORD_AUDIO`). Anything
not in the table is removed with `tools:node="remove"`.

## Desktop: the new first run

The desktop needs no permission prompts of its own, but several things decide whether the phone
can ever connect or whether a feature works. They belong in a short checklist, not a wizard.

```
Welcome  →  Get Tawam on your phone  →  Set up this desktop  →  pairing code/QR  →  main window
```

1. **Pair** (as today): the window opens pairing at once, QR beside the 6-digit code, with one line
   on what to install on the phone (Play / F-Droid / APK links, QR to the store page).
2. **Can the phone reach this computer?** Shown while waiting: if no phone has knocked within
   ~30 s, "Not showing up?" expands into the firewall hint (mDNS UDP 5353 and Tawam's UDP 47121),
   with the exact command for ufw / firewalld when we detect one. The phone's diagnostics screen
   already names the same cause.
3. **Set up this desktop**, in the first run before pairing (built: the steps come first, before any phone):
   - **Start Tawam when you log in**: autostart (XDG autostart file, or the Background portal in
     Flatpak). On by default; the item just confirms it.
   - **Call numbers from your browser**: make Tawam the `tel:` handler. Offer, don't impose: the
     button runs `xdg-mime default app.tawam.Desktop.desktop x-scheme-handler/tel` only on click,
     and mentions when another app (KDE Connect) holds it now.
   - **Notifications from Tawam**: checks the notification portal/daemon answers; nothing to ask
     on most desktops.
   - **Clipboard sync on this desktop**: tells GNOME-on-Wayland users what works and what doesn't
     (see docs/clipboard.md), instead of letting them find out.
   - **Send files from your file manager**: install the Dolphin service menu / Nautilus script.
   - **Phone as webcam**: only when the user first taps "Use its camera" and `v4l2loopback` is
     missing: the window's **Install** sets it up, as an administrator (`camera_setup.dart`). Not in the
     checklist up front, since it needs root.
4. Every checklist item is also in desktop Settings, so "Later" is never lost.

## Build plan

Ticked as each lands. Tests on real devices stay unticked until tried.

### O1. Phone first run
- [x] Welcome step: what Tawam is, "stays between your phone and your computer"
- [x] Pair's "Not now" goes on to the permission steps instead of finishing
- [x] "Not now" on notification access turns the `notifications` switch off
- [x] Notification-access disclosure rewritten: what's read, where it goes, what's left out, how to stop
- [x] Wording without a paired desktop ("your desktop")
- [x] "What's on" step: switches for clipboard (send, receive), receive files, links from the desktop, screen sharing, camera
- [x] "Allow restricted settings" hint only for installs not from Play
- [x] Phone maker's own battery saver (`PhoneMaker.kt`, `maker_settings.dart`): Huawei/Honor App launch, Xiaomi Autostart, Samsung sleeping apps, Oppo/Realme/OnePlus, Vivo, Asus. A step after the battery one, a home card once Android allows it, and a Settings item; opens the maker's screen, says what to turn on, and "Done" is the user's word (no app can read it). Found on a Huawei (EMUI 8): Android allowed Tawam, yet the link stayed down ~9 min with the screen off
- [ ] Tried on a real phone: Android 8, 13+, 15

### O2. Phone: ask at the moment of use
- [x] Camera (webcam): explanation before Android's prompt; refused for good → App info (`Permissions.kt`: asked before, still denied, no rationale from Android)
- [x] Scan QR: explanation before Android's prompt; "Pair by code" beside it; App info once refused for good
- [x] Screen sharing: first ask from the desktop explains before the system consent (and again when it asks for the phone's sound, Android 10+)
- [x] A feature on but its permission revoked in Android shows off, with "Allow", in its card (camera, sound)
- [x] Turning a feature on in Settings shows the same explanation as onboarding (`explain.dart`: notifications, notification access, battery)
- [x] Notifications off (turned off, or `POST_NOTIFICATIONS` refused): banner on the home screen, Android's dialog or its settings page
- [x] Tried on Android 8 (Huawei): webcam explain, deny, App info; camera switch off when blocked and back on when allowed; screen-share explained once, skipped after · [ ] QR scan, notifications banner, Android 13+

### O3. Android builds for Play
- [ ] `play` and `full` product flavors (F-Droid and GitHub use `full`)
- [ ] `ControlService` and its manifest entry in `full` only; `play` mirror card says where control is
- [ ] Battery Plan B behind the `play` flavor, ready if Play refuses the exemption permission
- [ ] Release APK permission audit (`aapt dump permissions`) against the table above, in CI

### O4. Desktop first run
- [x] Where to get the phone app, under the pairing code (tawam.app for now) · [ ] store links (Play, F-Droid) once listed
- [x] "Your phone doesn't see this desktop?" under the pairing code, folded: same network, then the ufw and firewalld commands for UDP 47120 and mDNS (both shown; detecting which is installed doesn't work from inside Flatpak)
- [x] First run before any phone (`DesktopOnboarding` in `onboarding.dart`): Welcome → Get Tawam on your phone → Set up this desktop → "Pair your phone" opens pairing. Shown while no phone is paired and `~/.config/tawam/onboarded` is missing
- [x] The setup card (`setup_card.dart`, `desktop_setup.dart`), in the first run: start at login (the user's XDG autostart entry, which wins over the system one; systemd unit disabled when turned off), `tel:` handler (says who has it now; changed only on "Use Tawam"), "Send with Tawam" in Dolphin / Files, and warnings only when there's no notification service or no clipboard access
- [x] The same card in desktop Settings, under "This desktop"
- [ ] Start at login in Flatpak (Background portal; the switch is hidden there until then)
- [ ] Tried on a fresh user account (KDE, GNOME)

### O5. Play Console
- [ ] Privacy policy page, linked from Settings and the listing
- [ ] Data safety form
- [ ] FGS declarations with videos: connectedDevice, mediaProjection, camera, microphone
- [ ] App access notes for reviewers (no desktop needed to see every disclosure; demo video)
- [ ] Battery exemption reason in the review notes
- [ ] Later update: AccessibilityService declaration, disclosure, video
