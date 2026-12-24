# One phone, several computers

Status: **built, not yet tried on real phones**, on the `several-computers` branch (on top of `ios-macos`).

A desktop already takes several phones. This lets a phone be paired with several desktops and stay
connected to all of them at once. Desktops need no change: each still has its own pinned
connection to the phone, and **the wire protocol stays the same**. A phone never tells one desktop
that another exists: no names, IDs or counts, in messages, refusals or logs sent to it.

## What the user gets

| Feature | With several desktops |
| --- | --- |
| Notifications, calls, battery, the phone's controls | on every connected desktop that has them on; dismissing on one clears it on the others |
| Copied on the phone | to every desktop with sending on; "Send clipboard" and the share sheet's text too |
| Copied on a desktop | to the phone only, never on to the other desktops |
| Files, links | to the desktop the user picks; with one paired, no question |
| Screen, camera | one desktop at a time each; a second desktop's request is refused while one runs or is being asked about |
| Lock, sleep, wake | the desktop the user picks |
| The desktop's player in the phone's media notification | the one that played last; buttons go to that desktop |
| Do Not Disturb | the phone's state goes to every desktop with it on, so one desktop's change reaches the others through the phone |
| Settings | the switches are per desktop; blocked apps, hiding codes and first-run steps are for the whole phone |

At most `MAX_DESKTOPS` = 8 paired.

## Rust (`app/rust/src/phone_core*`)

1. **Links.** `PhoneCore.link: Mutex<Option<CurrentLink>>` becomes one
   `Mutex<BTreeMap<DeviceId, CurrentLink>>`: still one lock, taken before the others as now (never
   the other way round; `update_settings` still runs its hooks after letting go). `start` spawns a
   link for every trusted peer. Pairing works while others are paired. Pairing again with a paired
   desktop works only if that desktop forgot the phone (it then replaces the link; the `generation` check
   stays). One that still knows it ends the attempt, and the phone says it's already paired.
2. **Per desktop**, in `CurrentLink`: `ClipboardSync`, `Forwarder`, `dnd::Mirror`,
   `media_control::{Outgoing, Incoming}`, whether it takes power requests, last connected, its
   settings. **Per phone**, as now: the battery and controls as last read, the call phase, the
   phone's players, the app list, the event log, the screen's on/off. What's last known per phone goes
   to a desktop when *it* connects; `battery::Reporter` is shared only if a change still reaches all.
3. **Who asked.** Every incoming message is handled with the `DeviceId` of the link it came on, and
   every answer goes back on that link only. Nothing uses "the" desktop. Mirror, camera and helper
   screen sessions store their desktop; `MediaStop`, `MediaControl`, `MediaInput` and
   `MediaHelperReady` count only from that desktop, even with the right session ID. Losing or
   unpairing one desktop ends only its sessions.
4. **Busy.** `MediaStart` from desktop B while A has that kind of session (running, or the user is
   being asked): refuse B with `MEDIA_STOP_REASON_FAILED`, leave A alone. From A again: replaces, as
   now. Screen and camera are separate.
5. **Clipboard.** A clip received from one desktop is put on the phone and *noted* in every other
   desktop's `ClipboardSync` (new core method: remembers the hash, drops what's unsent, sends nothing),
   so the platform's own report of that change isn't forwarded. The user sending it on purpose still is.
   An automatic copy goes to each desktop whose `clipboard_send` is on. `send_clipboard` answers with
   the best of the desktops' answers: Sent, Queued, Skipped, Off, NotPaired.
6. **Do Not Disturb.** One `Mirror` each, all given each reading, so a change desktop A asked for is
   echoed to B but not to A. With `dnd_mirror` off for a desktop its mirror is still given readings.
7. **Notifications.** Per desktop: is it on for this desktop, then the phone-wide app rules. A
   command from a desktop counts only if notifications are on for *that* desktop. A dismissal makes only
   the asking desktop's `Forwarder` forget the key.
8. **Files.** An engine per link, as now, but each with its own receive state (`transfers-HEX.json`)
   and folder (`incoming/HEX/`): two engines must never write one file. `transfers.json` moves to the desktop
   paired when upgrading. Running transfers are kept by (desktop, ID): IDs are chosen by the other
   side, so one desktop must not be able to touch another's. Leftover handling on Android
   (`PhoneFiles.kt`) and iOS must not put the HEX folder in the saved name.
9. **Settings.** The phone-wide file stays `settings.json`; each desktop has `desktops/HEX.json`, the
   same `Settings` type. Per desktop: `clipboard_*`, `notifications`, `dnd_mirror`, `files_receive`,
   `links`, `screen_mirror`, `screen_control`, `screen_sound`, `camera`, `media_share`, `phone_controls`,
   `wake_macs`. On start, a paired desktop without a file gets a copy of `settings.json` (the upgrade:
   nothing the user set changes). A newly paired desktop gets the defaults. Unpairing keeps the switches
   for if it's paired again, but clears `wake_macs`. Changes to one desktop's settings are sent only to it.
10. **Unpairing** takes a desktop ID and drops only its link, outbox and unsent files.
11. **State.** `PhoneState` is `{started, device_id, desktops: Vec<DesktopState>}`, in the order
    paired; `DesktopState` is `{info, link, attempt, address, rtt_ms, last_connected_ms, power, can_wake}`.
    One desktop's news must not wake the UI for nothing: publish only on a change.
12. **Addressed calls** in `api/phone.rs` take `desktop_id: String` (full hex): `unpair`, all the
    per-desktop switches, `lock/sleep/wake_desktop`, `diagnose`, `set_desktop_address`,
    `watch_clipboard_settings`. An unknown ID is an error, never "the first one".
13. **Platform calls** (JNI, C ABI). The existing ones stay for whole-phone things. `sendFiles` and
    `sendLink` take a desktop ID. What comes from a desktop for the user to see (link, transfer, saved file,
    mirror and camera asks) carries its ID and name. A `desktops` call lists the paired ones (ID, name,
    connected) for choosers.

## Interface

- **Home.** One paired: as today. Several: the band sums it up ("Together with 2 of 3 computers"), then
  a card for each with its state; tapping it opens that desktop's page (its connection help, switches,
  lock/sleep/wake, forget). "Pair another computer" is always there.
- **Choosing.** Sending files or links with several paired asks which, connected ones first, the last
  used on top. Away ones can be picked: it's queued, as today.
- **Android.** The share sheet offers each desktop as a direct target; the ongoing notification says how many
  are connected; the mirror and camera questions name the desktop asking.
- **iPhone.** The share extension lets the user pick when several are paired.

### Contract between Dart and the platforms (`app.tawam/system`)

- `pickAndSendFiles`: arguments `{'desktop': HEX}`. `sendLink`: `{'desktop': HEX, 'text': TEXT}`, answering a
  `LinkSend` as now. Dart always asks first which desktop; the platform never guesses when it's called this way.
- `sendClipboard`: no arguments, goes to every desktop.
- `lastDesktop`: no arguments; the ID last used for files or links (string or null). The platform keeps
  it, since the share sheet uses it too, and sets it on every send that names a desktop.
- `watchTransfers` and `receivedFiles` maps gain `desktopId` and `desktop` (name) where known.
- The words on screen stay "desktop", as everywhere else in the app.

## Phases

1. **Done.** Rust core, bindings, and the smallest changes that keep Dart, Kotlin and Swift building and working as
   today with one desktop.
2. **Done.** a) Flutter screens, b) Android, c) iPhone.
3. Review and runs against two test desktops are **done**: the Android release build on an emulator (pairing, links,
   text, files, a desktop leaving and returning, unpairing) and the iPhone simulator (`scripts/ios-transfer-e2e.py`).
   Left: real phones with real computers, battery use too, and the iPhone share sheet's list, never seen on screen.
   Two desktops with the same name look the same in the lists.

## Must be tested in phase 1

Two and three test desktops against one phone core: all connect; one going away leaves the others
connected; each gets notifications, and a dismissal on one reaches the others; a copy from A never
reaches B, one made on the phone reaches both; per-desktop switches; a file to B only; the same transfer ID
from two desktops; B can't stop, control or type into A's screen session; B refused while A's runs;
unpairing A leaves B; restart reconnects both; the upgrade from the one-desktop files keeps every switch.
