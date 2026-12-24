# Tawam protocol

Status: **protocol version 1**, as Tawam 1.0 ships it. Changes follow the
[versioning rules](#versioning).

Related: [architecture.md](architecture.md), [security.md](security.md).

## Overview

| Layer | Choice |
| --- | --- |
| Discovery | mDNS / DNS-SD, service type `_tawam._udp`, plus manually entered addresses |
| Transport | QUIC (RFC 9000) via `quinn`, one connection per paired device pair |
| Security | TLS 1.3 inside QUIC (`rustls`), mutual authentication, self-signed certificates pinned at pairing |
| ALPN | `tawam/1`; `tawam-media/1` for [helper connections](#helper-connections) |
| Default port | UDP **47120** on the desktop; next free port if taken (the actual port is in mDNS) |
| Messages | Protocol Buffers (`proto/tawam/v1/*.proto`), compiled with `prost` + `protox` (no `protoc` needed) |

### Why QUIC rather than TCP + TLS

The original plan said TCP + TLS with separate channels for bulk data. QUIC gives us that and more:

- **Streams built in.** The control stream, each file transfer and each video stream are separate
  QUIC streams on one connection, so a 4 GB file never delays a notification (no head-of-line
  blocking), and we don't write our own multiplexer.
- **Faster reconnects.** One round trip to (re)connect, versus TCP + TLS handshakes.
- **Connection migration.** When the phone's IP changes (Wi-Fi roam, DHCP renew) the connection can
  survive instead of dropping, which goes straight at "never disconnects".
- **Keep-alive and idle timeout** are transport features, not something we bolt on.

Cost: UDP. Home and office LANs pass it fine; if field reports show networks that block it, we add a
TCP + TLS fallback carrying the same framing over a multiplexer. Not planned for v1.

## Roles

- **Desktop = listener.** It runs the QUIC endpoint on its port and advertises over mDNS.
- **Phone = dialer.** It always opens the connection. This removes "both sides dialed at once"
  races, and the phone is the side that knows when it has woken up or changed network.
- The desktop nudges a reconnect by re-announcing over mDNS (on resume, IP change), which the phone
  is browsing for.

## Discovery

The desktop advertises (`core/src/discovery.rs`):

```
instance:  <device ID, short form>._tawam._udp.local.   unique and DNS-safe
host:      tawam-<short ID, lowercase>.local.
port:      47120
TXT:       v=1                  protocol version
           id=<device ID, short form>
           n=<display name>     cut to 200 bytes
           t=linux              platform: android, linux or windows
```

`Platform` in the proto also has `PLATFORM_MACOS` and `PLATFORM_IOS` (tags `macos`, `ios`):
reserved, and no Tawam build sends them.

The display name lives in TXT rather than the instance name, so names with spaces, apostrophes or
Arabic never collide or need escaping.

To reconnect, the phone tries addresses in this order (`discovery::candidate_addrs`), stopping at the
first that connects. A certificate refusal doesn't stop it: it can come from whoever answers at
that address, before the desktop has proven who it is (see [Unpairing](#unpairing)):

1. The **last-known address** for that desktop, at once, without waiting for mDNS: it's right most
   of the time and much faster.
2. **Manually entered** addresses (`IP`, `IP:port`, `[IPv6]:port`), for networks that block multicast.
3. Addresses from **mDNS** for the desktop whose short ID matches; IPv4 before IPv6.

Discovery only suggests addresses. The TLS pin checks the full device ID, so a spoofed mDNS record
costs failed attempts (and, if it refuses the phone, a "didn't accept this phone" notice meanwhile)
but never the pairing. On Android, browsing needs a
`WifiManager.MulticastLock`, held by the app while it looks for desktops.

## Identity

- Each device generates an **Ed25519** keypair and a self-signed X.509 certificate on first run.
- **Device ID** = SHA-256 of the certificate's SubjectPublicKeyInfo (32 bytes).
  - Full form (pinning): lowercase hex.
  - Short form (display, mDNS): first 10 bytes, base32, grouped `ABCD-EFGH-…`.
- The certificate's subject and validity dates are ignored; trust comes only from the pinned
  device ID. Certificates are valid for 100 years so expiry never breaks a pairing.

## Pairing

### QR code (main path)

The desktop enters pairing mode for **2 minutes** and shows a QR code:

```
tawam://pair?v=1&h=192.168.1.20,fd00::5&p=47120&id=<desktop device ID, full hex>&s=<secret, base64url, 16 bytes>&n=<name>
```

1. The phone scans it and connects to one of the hosts with ALPN `tawam/1`, presenting its own
   certificate.
2. The phone verifies the desktop's certificate hashes to `id`. Mismatch → abort (someone else
   answered).
3. In pairing mode only, the desktop accepts a client certificate it doesn't know yet.
4. The phone opens the control stream and sends `PairRequest { proof, name, platform }`, where
   `proof = HMAC-SHA256(secret, "tawam-pair-v1" || phone_id || desktop_id)`.
5. The desktop checks `proof` with the same inputs, taking `phone_id` from the TLS session (not from
   the message). If valid, it stores the phone as trusted, **invalidates the secret**, and replies
   `PairResult { ok }`. Both sides now pin each other's device ID.

The secret is single-use and never sent on the wire; binding both device IDs into the proof means a
proof can't be replayed against another pairing.

### Code (fallback, no camera)

The desktop shows a 6-digit code. Six digits can be brute-forced offline if used in a hash, so this
path uses a PAKE:

- **SPAKE2** (`spake2` crate, Ed25519 group), password = the code, identities = both device IDs.
- Messages: phone `PairCodeStart { spake_msg }` → desktop `PairCodeReply { spake_msg }` → phone
  `PairCodeConfirm { tag }` → desktop checks it, then `PairCodeConfirm { tag }` + `PairResult`.
  Tags are HMAC-SHA256 over a role byte and both device IDs, keyed by the SPAKE2 output.
- The phone can't know the desktop's ID in advance here, so it accepts any certificate for this
  one handshake. That's safe: SPAKE2 binds the device IDs from the TLS session, so a man in the
  middle (with a different ID) fails the confirmation.
- The phone accepts the code typed with ASCII, Arabic-Indic (٠–٩) or Persian (۰–۹) digits and
  normalises it before use, so both sides always derive from the same six ASCII digits.
- A wrong guess gives an attacker one online attempt; the desktop allows **3 failed attempts** per
  pairing session, then needs a new code.

### Allowing a new phone

A newly paired phone waits for the desktop's user to allow it. Until then it may connect, but the
desktop drops everything it sends apart from the connection's own messages (pings, `PowerState`,
`Unpair`), and sends it nothing. When the user allows it while it's connected, the desktop sends
`Allowed {}`; the phone then sends again what it sends on connecting (battery, controls, DND,
media players), since those are sent only when they change, and sends app icons again with its
next notifications. Notifications it sent before then aren't sent again.

### Unpairing

Either side sends `Unpair {}` if connected, then deletes the peer. A device that receives a
connection from an unknown or removed ID (outside pairing mode) closes it with error `UNKNOWN_PEER`.
The phone shows "<desktop> didn't accept this phone" with a button to forget it, but keeps the
pairing (and its outbox) and keeps trying: anyone on the network can send such a refusal before the
desktop has proven who it is, so it's no proof that the desktop unpaired the phone.

## Connection lifecycle

```
phone                                  desktop
  |-- QUIC handshake (mutual TLS) ------->|   reject unless peer ID is pinned (or pairing mode)
  |-- open control stream (bidi #0) ----->|
  |-- Hello ----------------------------->|
  |<----------------------------- Hello --|
  |   (both: check versions, intersect capabilities)
  |<========= messages, both ways ========>|
```

### Hello

```proto
message Hello {
  uint32 protocol_version = 1;      // what I speak (1)
  uint32 min_protocol_version = 2;  // oldest I still accept
  string device_name = 3;
  Platform platform = 4;
  string app_version = 5;           // "0.3.1", for diagnostics only
  repeated string capabilities = 6; // e.g. "notify.reply/1", "clipboard.image/1"
}
```

- If the version ranges don't overlap, the side with the newer version sends
  `Error { code: VERSION_MISMATCH }` and both UIs say which side needs updating.
- **Capabilities** let one side add a feature without a protocol version bump. A feature is used
  only if both sides list it, after the rules below. Format: `<area>.<feature>/<n>`, or
  `<feature>/<n>` when there's no smaller part. Names are directional: each side lists what it
  can do.
- **Empty list.** A peer that sends no capabilities is a build from before them. It is read as a
  frozen legacy set for its platform: today's Android phone features, or today's Linux/Windows
  desktop features. macOS and iOS never shipped without capabilities, so an empty list from them
  grants nothing.
- **The marker.** New builds always send `capabilities/1`, even when they support no feature, so
  they are not mistaken for a legacy build. The marker itself grants nothing.
- **Unknown names** grant nothing. A later build may send names this one does not know; they are
  ignored.
- Capabilities are not permission. A user switch or a security check still decides whether a
  supported feature is used.
- Before sending a feature message, or offering that action, each side checks the peer supports
  it. Connection messages (`Hello`, `Ping`, pairing, `Unpair`, `Ack`, …) always go.

Today's names (`core/src/capabilities.rs`):

| Name | Feature |
| --- | --- |
| `capabilities/1` | Marker: this build knows about capabilities |
| `clipboard.text/1` | Clipboard text, both ways |
| `clipboard.image/1` | Clipboard images, both ways |
| `clipboard.settings/1` | Clipboard send/receive switches |
| `files/1` | File drop |
| `links/1` | Opening a link on the other device |
| `notify/1` | Notifications, dismiss and action buttons |
| `notify.reply/1` | Typed reply to a notification |
| `dnd/1` | Do Not Disturb mirrored |
| `media.phone/1` | The phone's players on the desktop |
| `media.desktop/1` | The desktop's players on the phone |
| `call/1` | The phone's call state |
| `mirror/1` | Screen mirroring |
| `mirror.control/1` | Controlling the mirrored screen |
| `mirror.sound/1` | The mirrored screen's sound |
| `mirror.helper/1` | The screen over a [helper connection](#helper-connections) |
| `webcam/1` | The phone as a webcam |
| `battery/1` | The phone's battery |
| `phone.ring/1` | Ring the phone to find it |
| `phone.ringer/1` | The phone's ringer mode |
| `phone.volume/1` | The phone's media volume |
| `phone.flashlight/1` | The phone's flashlight |
| `phone.brightness/1` | The phone's brightness |
| `phone.dial/1` | A number to call (`tel:` link) |
| `desktop.power/1` | Lock, sleep or wake the desktop |

Linux/Windows desktops send the full list above. Android phones send it without
`mirror.helper/1`: they send their screen themselves. A Mac sends what it does so far (`MACOS` in
that file). An iPhone sends what an app can do there (`IOS` in that file): no ringer, media
volume, Do Not Disturb, notifications or media, and its camera but not yet its screen. The frozen
legacy lists never include `mirror.helper/1`: a peer that sent no list has no helper.

### Keep-alive and dead-link detection

The phone's link supervisor (`core/src/link/`) sends `Ping` on a timer and treats the link as dead
when **nothing at all** has arrived for a while. Timing trades detection speed against battery, so
it follows the phone's screen:

| Phone state | `Ping` every | Dead after silence of | Desktop gives up after |
| --- | --- | --- | --- |
| Screen on, or a feature active (transfer, mirroring) | 3 s | 9 s | 12 s |
| Screen off | 20 s | 60 s | 80 s |

- The phone sends `PowerState { screen_on }` on connect and on every change, so the desktop waits
  the matching time. The desktop allows one extra ping interval, so the phone (which can act on it)
  notices first.
- `Pong` replies give the round-trip time for the connection-health indicator.
- This is an application heartbeat rather than QUIC keep-alive because its timing has to change
  mid-connection with the screen. QUIC's idle timeout (75 s) stays only as a backstop.
- **Measured** on the Android emulator against a Linux desktop: killing the desktop was noticed after
  9 s of silence, as designed, and the phone reconnected within 30 ms of the desktop coming back.
  The numbers are still starting points; tune them with long-running and battery measurements.

### Reconnect

On loss, the phone retries: immediately, then 1 s, 2 s, 4 s … capped at 30 s, with ±20 % jitter.
Backoff resets and a retry happens at once on: network change, screen on, mDNS announce from that
desktop, or the user opening the app (`PhoneLink::nudge`). Unpairing or stopping cuts a
connection attempt short. The desktop never dials; it just accepts.
If a phone reconnects while its old connection still looks alive (it died silently), the new
connection replaces the old one.

### Closing

QUIC discards data a peer has received but not yet *read* when a close arrives first, so:

- The side that ends a session (unpairing, shutting down) finishes its stream and **waits for the
  peer to close**, for up to 500 ms.
- The side that receives the final message (`Unpair`, or the end of the stream) closes at once.
- Each side keeps reading until its close is done. Dropping an unfinished receive stream tells the
  peer to stop sending, which would fail the peer's reply to an in-flight `Ping` and make it drop
  the link before reading the last message.

## Streams and framing

| Stream | Opened by | Kind | Carries |
| --- | --- | --- | --- |
| Control | Phone, first after handshake | Bidirectional | `Envelope` messages, both directions, for the life of the connection |
| Bulk | Either side | Unidirectional, one per file | `BulkHeader`, the file's bytes, then its BLAKE3 hash (see Files) |
| Media | Sender (phone) | Unidirectional, one per session | `BulkHeader { media }`, then `MediaPacket` frames |

**Framing on control and media streams:** each message is a QUIC-varint length followed by that
many bytes of protobuf. Maximum frame size: **1 MiB** (larger → `FRAME_TOO_LARGE`, close the
stream). Anything bigger than a few KB goes over a bulk stream instead.

### Envelope

```proto
message Envelope {
  uint64 id = 1;          // sender-assigned, increasing per connection; 0 = needs no ack
  uint64 in_reply_to = 2; // id of the message this answers, if any
  bytes delivery_id = 3;  // outbox messages only: stable across resends (see Delivery)
  oneof body {
    Hello hello = 9;
    Ping ping = 10;               Pong pong = 11;
    PowerState power_state = 12;  Error error = 13;    Ack ack = 14;
    PairRequest pair_request = 20; PairResult pair_result = 21;
    PairCodeStart pair_code_start = 22; PairCodeReply pair_code_reply = 23;
    Unpair unpair = 24;           PairCodeConfirm pair_code_confirm = 25;
    Allowed allowed = 26;
    NotificationPosted notification_posted = 30;
    NotificationRemoved notification_removed = 31;
    NotificationAction notification_action = 32;
    NotificationReply notification_reply = 33;
    ClipboardSet clipboard_set = 40;
    OpenUrl open_url = 50;
    FileOffer file_offer = 60;  FileAnswer file_answer = 61;
    FileDone file_done = 62;    FileCancel file_cancel = 63;
    MediaStart media_start = 70;  MediaStop media_stop = 71;
    MediaControl media_control = 72;
    MediaInput media_input = 73;  MediaInfo media_info = 74;
    MediaHelper media_helper = 75;
    MediaHelperReady media_helper_ready = 76;
  }
}
```

Field numbers are grouped by area (10s = connection, 20s = pairing, 30s = notifications …) so each
area has room to grow.

## Delivery

Two kinds of message:

- **State-like** (clipboard, notification posted/removed by the phone, power state): only the
  latest value matters. Not queued across disconnects; on reconnect each side re-sends what changed
  while offline (notifications posted and still there if under an hour old, removals of ones the
  desktop shows, the clipboard if it changed and is under 5 minutes old).
- **Event-like** (notification reply, button or dismissal from the desktop, file offer, open URL): must arrive exactly once. The
  sender stores it in the **outbox** (`core/src/outbox.rs`) under a random 16-byte
  `delivery_id` before sending; the receiver answers `Ack { delivery_id }` once it has handed
  the message on, and remembers the ID so a repeat is acked again but not handed on twice. The
  outbox is persisted, so a reply typed on the desktop while the phone was in a tunnel is
  delivered when it comes back. (`Unpair` is the exception: it's refused on reconnect instead,
  see [Unpairing](#unpairing).)

| Rule | Value |
| --- | --- |
| Sent | at once if connected; else first thing on every new connection, oldest first |
| Sent again on the same connection | when no `Ack` came within the active dead-after time (9 s), e.g. the desktop dropped it while the phone was still unconfirmed |
| Expires unsent | after 24 h (a reply that old is worse than none) |
| Limit per peer | 500 messages or 1 MiB; more is refused, so the feature can tell the user |
| Received IDs remembered | 25 h, at most 5,000 per peer |
| Unpairing | drops both lists for that peer |
| Storage | one JSON file per peer: `filesDir/tawam/outbox/` on Android, `$XDG_DATA_HOME/tawam/outbox/` on Linux |

## Feature messages (v1)

The source of truth is [`proto/tawam/v1/tawam.proto`](../proto/tawam/v1/tawam.proto).

**Notifications** (implemented; Envelope fields 30–33)
- `NotificationPosted { key, app_package, app_name, title, text, posted_at_ms, actions[{id, title}],
  reply_action_id, silent, app_icon }`, phone → desktop, state-like. The same `key` again replaces
  the one shown. Title up to 1 KiB, text 4 KiB, 3 buttons; an unchanged repost isn't sent. The
  app's icon (PNG, at most 32 KiB) comes only with the app's first notification on each
  connection, and the desktop keeps it.
- `NotificationRemoved { key }`: phone → desktop when it's gone from the phone (state-like),
  desktop → phone when the user dismisses it there (outbox-backed). A dismissal from the desktop
  isn't echoed back.
- `NotificationAction { key, action_id }`, `NotificationReply { key, action_id, text }` (text up to
  4 KiB): desktop → phone, outbox-backed. The phone acts on these and on dismissals only for
  notifications still there, of apps still allowed, that it would send now and not hidden for a
  code, and only through a button or reply it would send with them.
- Rules: `core/src/notifications.rs`.

**Battery** (implemented; Envelope field 90)
- `BatteryStatus { percent, charging }`, phone → desktop, state-like: on each change and after each
  reconnect. The desktop shows it while connected and alerts once per low (20 % or under, not
  charging) or full spell, if its switch is on. Rules: `core/src/battery.rs`.

**Phone controls** (implemented; Envelope fields 91–92)
- `PhoneControls`, phone → desktop, state-like: the ringer, media volume, flashlight, brightness and
  whether it's ringing to be found. `allowed` false, with the rest empty, when the phone's user
  turned them off (on by default). `ringer` unspecified means the phone has no ringer to set.
  `media_volume_available` false means it has no media volume; unset means it has one (older
  phones). The desktop shows only the controls the phone has.
- `SetPhoneControl`, desktop → phone, only while connected: ring or stop, or set one of them.
  Percentages over 100 and unknown modes are dropped on both sides. Ringing stops by itself after a
  minute. Rules: `core/src/phone_controls.rs`.

**Desktop power** (implemented; Envelope fields 93–94)
- `DesktopPowerInfo { allowed, macs }`, desktop → phone, state-like: whether it takes requests (**off
  by default**), and its network cards' addresses, kept on the phone to wake it with a Wake-on-LAN
  magic packet (UDP broadcast, port 9, which needs no connection) and forgotten on unpairing.
- `DesktopPower { action }`, phone → desktop, only while connected: lock or sleep, ignored while the
  switch is off. Rules: `core/src/power.rs`.

**Do Not Disturb** (implemented; Envelope field 34)
- `DoNotDisturb { on, changed_at_ms, catch_up }`, either way, state-like: sent when the sender's
  DND goes on or off, if its user lets it mirror (on by default, a switch on each side). The
  receiver turns its own DND to match; the change that causes isn't sent back. A change made while
  apart is sent on connecting with `catch_up`; if both sides changed while apart, the later
  `changed_at_ms` wins (clocks only matter then). Rules: `core/src/dnd.rs`.
- Android reads and requests the interruption filter through the notification listener (on is
  priority-only); KDE Plasma through the notification server's `Inhibited` and `Inhibit`, so Tawam
  can't turn off DND the user turned on there; GNOME through `show-banners`.

**Clipboard** (implemented: text and images)
- `ClipboardSet { text, manual }` (Envelope field 40), either way, state-like (see Delivery):
  text up to 256 KiB. Each side drops a copy equal to the last one it sent or received, so nothing
  echoes back; the rules are in `core/src/clipboard.rs`. `manual` marks a copy the user sent on
  purpose ("Send clipboard", the share sheet, the tile): it is sent with automatic sending off, and
  taken with automatic receiving off, even if it repeats the last one. `ClipboardImage` carries the
  same flag.
- `ClipboardSettings { send, receive, changed_at_ms }` (Envelope field 41), either way,
  state-like: the sender's two switches, on each connection and when its user changes them. The
  receiver takes them mirrored (the sender's `send` is its `receive`) when `changed_at_ms` is
  later than its own last change, so both devices show the same switches. A desktop passes a
  phone's change on to its other phones. Older builds ignore it.
- Images go on a bulk stream of their own, as they can be bigger than a control frame: a
  `BulkHeader` with only `clipboard_image { mime, size }` set (PNG, JPEG, WebP or GIF, up to
  32 MiB), then the bytes, then their BLAKE3 hash. Same rules as text (echo, the latest copy made
  while away sent on reconnect). The receiver reads a bulk stream's header first and hands file
  streams to the transfer engine (`clipboard::read_bulk`).

**Links** (implemented; Envelope field 50)
- `OpenUrl { url, sent_at_ms }`, either way, outbox-backed: http, https or mailto, at most 8 KiB;
  anything else is ignored. The desktop asks first by default (a notification with Open), or opens
  it at once, or ignores links, as its user chose; a link sent more than 2 minutes ago (it waited
  in the outbox) is always asked about. The phone always shows it as a notification to tap
  (Android doesn't let a background app open the browser), or ignores links if turned off. On the
  phone, "Send to desktop" with a single web link sends `OpenUrl`; other text goes to the
  clipboard. Rules: `core/src/links.rs`.

**Files** (implemented; design in [files.md](files.md))
- `FileOffer { transfer_id, files[{name, size}] }` (Envelope field 60), sender → receiver: at most
  1,000 files and 512 KiB. Not outbox-backed: the sender offers an unfinished transfer again, same
  ID, on each new connection.
- `FileAnswer { transfer_id, accept, offsets[], refusal, finished[] }` (61): accepted with, for
  each file, the bytes already received and whether it's already in (resume), or refused (off, no
  space, invalid, cancelled).
- One unidirectional bulk stream per file, one at a time: a length-prefixed
  `BulkHeader { transfer_id, index, offset }`, exactly `size - offset` bytes, then the BLAKE3 hash
  of the whole file. `FileDone { transfer_id, index, ok }` (62) from the receiver once the hash
  checks out and the file is under its name; then the next file. `FileCancel { transfer_id }` (63)
  either way.
- Names are untrusted and cleaned part by part; files never overwrite. Rules: `core/src/files.rs`.

**Screen mirroring and the camera** (implemented; Envelope fields 70–74; design in
[mirroring.md](mirroring.md) and [webcam.md](webcam.md))
- `MediaStart { session_id, kind: SCREEN, max_size }` (70), desktop → phone, only while connected:
  please start. `session_id` is 16 random bytes; `max_size` the longest side wanted (0: the phone's
  choice, 1920). The phone asks its user every time; a new `MediaStart` replaces a running session.
- The phone opens a unidirectional stream whose `BulkHeader` has only `media` set:
  `MediaHeader { session_id, kind, codec: H264, width, height }`. Then length-prefixed
  `MediaPacket { pts_us, keyframe, config, data, width, height }` frames until it finishes the
  stream. `data` is H.264 in Annex B; `config` packets carry SPS and PPS, first and again when
  the picture's size changes (the phone turned). A packet fits in one 1 MiB frame.
- `MediaStop { session_id, reason: USER|DENIED|OFF|FAILED|BACKGROUND }` (71), either way: over, or
  never started (the phone's user said no, it's off in the phone's settings, capture failed, or
  the phone's app isn't on its screen, where iOS lets it use the camera; older desktops read
  BACKGROUND as unspecified).
- `MediaControl { session_id, request_keyframe, facing, late_ms, max_fps }` (72), desktop → phone;
  `facing` (camera sessions) switches to that camera, the stream going on. `late_ms`, about four
  times a second, says how much later than the quickest frames the latest came: the phone's bitrate
  follows it. `max_fps` (screen sessions) asks for fewer frames when the window can't keep up. An
  older phone ignores both.
- Live video doesn't wait: each side keeps at most 12 frames queued (100 ms at 120 a second). When a queue
  backs up, frames are dropped until the next keyframe, which the desktop asks for; codec config is
  never dropped (`core/src/media.rs`).
- `MediaInfo { session_id, control: OFF|NOT_ENABLED|READY, dimmed, sound }` (74), phone → desktop, once
  the video starts and whenever it changes: whether the phone acts on input (off in its settings;
  on, but Android's accessibility service for it isn't; ready), and whether its backlight is at
  its lowest. Unspecified (an older phone): don't
  send input.
- `MediaInput { session_id, one of pointer, scroll, button, text, key }` (73), desktop → phone,
  only while the phone said `READY`; it ignores input for any other session. `pointer` is
  `{ action: DOWN|MOVE|UP|CANCEL, x, y }`, one finger at fractions (0..1) of the picture;
  `scroll` `{ x, y, dx, dy }` in wheel notches (positive: right, down); `button`
  BACK|HOME|RECENTS|NOTIFICATIONS|QUICK_SETTINGS; `text` typed at the cursor of the focused field;
  `key` ENTER|BACKSPACE|DELETE|LEFT|RIGHT; `dim` true to turn the phone's backlight to its lowest,
  false to turn it back (the picture sent doesn't change).
- **Sound.** Beside a screen session, a second stream with `kind: SCREEN_SOUND`, `codec: AAC` and the
  same `session_id`: a `config` packet holds the AudioSpecificConfig, every other packet one raw
  AAC-LC frame (`keyframe` set). At most one per session, and it ending doesn't end the session.
  `MediaInfo.sound` is `OFF|NOT_ALLOWED|UNSUPPORTED|FAILED|ON`; unspecified: the phone hasn't said.
- **The camera** uses the same messages with `kind: CAMERA`; a screen session and a camera session
  can run at once, told apart by `session_id`. `MediaStart.facing` (BACK|FRONT, unspecified: the
  phone's choice) picks the camera; the desktop asks for `max_size` 1280. `MediaInfo` carries
  `facing` (the camera sending), `can_switch` (there's another) and `rotation` (0, 90, 180, 270:
  degrees to turn the picture clockwise so it's upright, since a camera sends at its sensor's
  angle); the phone sends it once the video starts and whenever those change. `MediaStop.reason`
  OFF means "Let your desktop use this camera" is off on the phone.
- **A screen over a helper** (Envelope fields 75–76): see [Helper connections](#helper-connections).

### Helper connections

An iPhone records its screen in a broadcast extension, a process apart from the app that iOS
suspends once the user leaves it. The extension can't use the phone's key or its connection, so
it sends the screen over a connection of its own, with a key made for that one session
(`core/src/transport/media_helper.rs`, grants in `core/src/transport/grants.rs`). Both sides
must list `mirror/1` and `mirror.helper/1`; nothing about it is assumed for a peer that sent no
list.

1. The desktop sends `MediaStart { kind: SCREEN }` as usual.
2. The phone's app makes a new key pair and sends `MediaHelper { session_id, helper_id }` (75),
   phone → desktop: `helper_id` is the key's device ID (32 bytes).
3. The desktop grants it only for the screen session it asked that phone for and hasn't granted
   yet, for a confirmed phone, and for a key that is no paired device's. It answers
   `MediaHelperReady { session_id, connect_ttl_ms }` (76), desktop → phone: the key has that long
   to connect (60 s, less if the session nears its 4 hours). A refusal gets no answer; the
   desktop ends the session with `MediaStop { FAILED }`.
4. The extension connects to the same address and port, pinning the desktop's device ID like the
   phone does, with its key and ALPN `tawam-media/1`, no 0-RTT. The desktop admits it only on a
   live grant for that exact key, claimed once: a second connection with it, or one after the
   time ran out, is refused. Refusals close the connection with `UNKNOWN_PEER`, or fail TLS.
5. The extension opens one bidirectional control stream and sends `MediaInfo` for the session
   first; the desktop answers `MediaControl { request_keyframe }`, which says it's in. After that
   the extension sends only `MediaInfo` and `MediaStop` on it, the desktop only `MediaControl`
   and `MediaStop`.
6. The extension opens one unidirectional `SCREEN`/`H264` media stream and at most one
   `SCREEN_SOUND`/`AAC`, framed as above.

Anything else closes the connection with `MALFORMED`: a message the sender may not send, another
session's ID, a second control stream, a third media stream, or one of the wrong kind, codec or
session. The helper's key is never a phone: on `tawam/1` it is refused at once, even while pairing
is open. A helper connection never gets `Hello`, pairing, `Ping` or bulk streams; QUIC keep-alive
(every 2 s, dead after 10 s of silence) keeps it, as a still screen may send nothing.

The session goes on when the phone's own link drops, which is the point: `MediaControl` goes to
the helper, not the phone, and the desktop takes no input for it (`MediaInfo.control` is ignored).
It ends on `MediaStop` from the desktop, the phone or the helper, the helper hanging up or going
silent, unpairing, or after 4 hours; the grant ends with it. Grants live only in the desktop's
memory: a restart forgets them. `MediaHelper` and `MediaHelperReady` are sent only while
connected, never through the outbox.

**Media control** (implemented; Envelope fields 80–82; design in [media.md](media.md))
- `CallState { phase: IDLE|RINGING|IN_CALL }` (80), phone → desktop, state-like: sent when it
  changes and after each reconnect. No caller name or number. The desktop pauses its players on
  the first phone to ring and plays the ones it paused again when the last call ends; a phone
  gone more than 10 minutes mid-call gets nothing played again.
- `MediaPlayers { players[{ id, app_name, title, artist, album, duration_ms, position_ms,
  playing, can_play, can_pause, can_next, can_previous, can_seek, art_id, art }] }` (81), either
  way, state-like: all the sender's players (at most 8, texts up to 1 KiB) whenever one changes
  and after each reconnect; empty when there are none or the sender's user turned sharing off.
  `art` (JPEG or PNG, at most 256 KiB) comes the first time a cover is sent on a connection;
  after that only `art_id` (the start of its BLAKE3 hash) names it. While playing, the receiver
  counts the position on from when the message arrived.
- `MediaCommand { player_id, action: PLAY|PAUSE|PLAY_PAUSE|NEXT|PREVIOUS|SEEK, position_ms }`
  (82), either way, only while connected (not outbox-backed: a pause an hour late is wrong). The
  receiver acts only on its own players, and only while it shares them.
- Gated on `media.phone/1`, `media.desktop/1` and `call/1`. A build that does not list them is
  not sent these messages. An older build that ignores an unknown body still just doesn't pause.
- Rules: `core/src/media_control.rs`.

## Errors

`Error { code, message }` on the control stream, or as the QUIC application close code:

| Code | Meaning |
| --- | --- |
| 1 `VERSION_MISMATCH` | No overlapping protocol version |
| 2 `UNKNOWN_PEER` | Certificate not trusted and not in pairing mode (normally refused earlier, as a TLS alert during the handshake; the app reports both as "refused") |
| 3 `PAIRING_FAILED` | Bad proof, expired secret or wrong code |
| 4 `PAIRING_RATE_LIMITED` | Too many failed code attempts |
| 5 `FRAME_TOO_LARGE` | Frame over the 1 MiB limit |
| 6 `MALFORMED` | Message didn't decode |
| 7 `UNSUPPORTED` | Message needs a capability the receiver didn't advertise |
| 8 `REJECTED` | User declined (file, URL) |
| 9 `INTERNAL` | Bug on the sender; details in its logs |

Unknown message types (a `oneof` case the receiver doesn't know) are **ignored**, not errors, so
newer peers can send optional messages to older ones.

## Versioning

- Adding a field or a message type: allowed any time; gate behaviour on a capability.
- Removing or changing the meaning of a field: never; reserve the number and add a new field.
- Breaking changes bump `protocol_version`, and builds keep accepting the previous version for at
  least 6 months (`min_protocol_version`).

## Testing requirements

- Every message type round-trips through encode/decode in unit tests.
- The frame decoder and every message decoder are fuzzed (`cargo fuzz`), run in CI for a short
  budget per PR.
- An in-process two-peer test harness with injectable packet loss, latency and network changes
  (quinn over a simulated socket) covers pairing, reconnect and outbox delivery.
