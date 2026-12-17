# Architecture

Status: **current as of 1.0.** This describes how Tawam links an Android phone with a Linux or
Windows desktop (Windows is a preview). Where code and this doc disagree, one is wrong: fix it.

Related: [protocol.md](protocol.md) (the wire format), [security.md](security.md) (threat model).

## Goals that shape the design

1. **The connection must outlive the UI.** Closing the window on Linux or swiping the app away on
   Android must not drop the link. The connection lives in a long-running background component;
   the UI is a client of it.
2. **One protocol implementation.** Phone and desktop run the same Rust code for networking,
   crypto and message handling (`tawam-core`). Platform code only does platform things.
3. **Platform events don't go through Dart.** A notification posted on the phone must reach the
   desktop even when no Flutter UI is running, so platform code talks to Rust directly.
4. **Same Dart API on both platforms.** The Flutter UI calls the same `tawam_bridge` functions on
   Android and Linux; only what's behind them differs.

## Components

```mermaid
flowchart LR
  subgraph Phone[Android phone, one process]
    UIA[Flutter UI<br/>Activity] -- FRB --> BA[tawam_bridge]
    BA --> CA[tawam-core runtime]
    FGS[Kotlin foreground service<br/>owns lifetime] -- JNI --> CA
    NL[Kotlin platform modules<br/>notifications, share, capture, camera] -- JNI --> CA
  end

  subgraph Desktop[Linux desktop]
    D[tawamd daemon<br/>tawam-core runtime + tawam-desktop]
    UIL[Flutter UI window] -- FRB --> BL[tawam_bridge<br/>D-Bus client] -- D-Bus session bus --> D
    D -- portals / D-Bus --> OS[Notifications, clipboard,<br/>files, browser, camera]
  end

  CA <-- QUIC + TLS 1.3, LAN --> D
```

| Component | Language | Location | Responsibility |
| --- | --- | --- | --- |
| `tawam-core` | Rust | `core/` | Identity, pairing, discovery, QUIC transport, protocol messages, reconnect logic, outbox, feature state machines. No platform or UI code |
| `tawam_bridge` | Rust | `app/rust/` | The API Dart calls (via flutter_rust_bridge). In-process on Android, a D-Bus client on Linux and Windows |
| Flutter UI | Dart | `app/lib/` | Pairing screen, device status, settings, file/mirror windows. Holds no connection state of its own |
| Android platform | Kotlin | `app/android/` | Foreground service, NotificationListenerService, share target, quick-settings tile, MediaProjection + MediaCodec, CameraX, Keystore |
| Android JNI shim | Rust | `app/rust/src/android/` | `extern "system"` functions Kotlin calls: start/stop core, push platform events, receive commands |
| `tawamd` | Rust | `desktop/` (binary) | Desktop daemon: runs `tawam-core`, exposes it on D-Bus, talks to the desktop through portals |
| `tawam-desktop` | Rust | `desktop/` (library) | Notifications, clipboard (X11 + Wayland), file save/open, OpenURI, GStreamer decode, virtual camera; on Windows its `windows/` modules instead |

## Process model

### Android: one process, Rust runtime owned by the service

- `TawamService` is a foreground service (`foregroundServiceType="connectedDevice"`, plus
  `mediaProjection` / `camera` while those features run). It starts when the user pairs a device
  and on boot (`BOOT_COMPLETED`) or app update, and it is the **owner** of the connection's
  lifetime. It holds a Wi-Fi multicast lock (for mDNS) and feeds the core network changes
  (`nudge`) and screen on/off (heartbeat profile).
- `TawamApp` (the `Application`) loads `libtawam_bridge.so` and calls `TawamCore.start` over JNI
  whenever the process starts, whatever started it: the launcher, boot, or the system restarting
  the service. This creates the process-wide core (`app/rust/src/phone_core.rs`: a tokio runtime
  with 2 worker threads) as a singleton.
- The Flutter Activity loads the same `.so` in the same process. Its `tawam_bridge` calls reach the
  same singleton, so the UI just attaches to a core that's already running (verified on Android 16).
- The core publishes its state (paired desktop, link status) on a channel that Kotlin listens to
  over JNI and Dart through FRB. `TawamApp` uses it to run the service **exactly while a desktop
  is paired**: pairing starts it, unpairing stops it. Unpaired, no service and no notification.
- Kotlin platform modules (notification listener, share target, tile) push events into the core
  over JNI and receive commands (e.g. "dismiss notification X", "reply to Y") through a callback
  interface the service registers at start-up.
- If Android kills the process, the service restarts (`START_STICKY`) and the core reconnects;
  undelivered outgoing messages survive in the on-disk outbox (see [protocol.md](protocol.md#delivery)).

### Linux: daemon + UI client

- `tawamd` (`desktop/`) is a headless binary that runs for the whole login session. It owns the
  connection, exactly like the Android service: it runs the desktop hub, announces itself over
  mDNS, and keeps state in `$XDG_DATA_HOME/tawam/`.
  It starts by D-Bus activation (opening the window starts it), a systemd user unit and an XDG
  autostart entry; see [desktop/README.md](../desktop/README.md). There's no Flatpak build yet;
  inside one, `tawamd` starts at login through the Background portal instead
  ([desktop/README.md](../desktop/README.md#inside-flatpak)).
- It serves `app.tawam.Desktop.Daemon` on the session bus: `GetState` returns everything a client
  shows (this desktop, paired phones, the pairing window), `Changed` says to read it again, plus
  `StartPairing`, `CancelPairing`, `Confirm` and `Unpair`. The name sits under the app ID
  `app.tawam.Desktop`, which Flatpak lets the app own without extra permissions. This interface is
  also what the file managers' "Send with Tawam" uses, and what other integrations (a GNOME Shell
  extension, a KDE applet) could use.
- The Flutter app is just a window. On Linux, `tawam_bridge` (`app/rust/src/api/desktop.rs`) is a
  `zbus` client of `tawamd`; it follows the daemon coming and going (`NameOwnerChanged`) and shows
  "not running" meanwhile. Only one copy of `tawamd` runs: a second exits at once.
- The status/tray icon (StatusNotifierItem, `desktop/src/tray.rs`) is owned by `tawamd`, not the UI,
  so it stays visible with the window closed. It's optional: GNOME shows it only with the
  AppIndicator extension, and everything in it is also in the window.

### Windows: the same split, without a bus (preview)

Windows ships as an installer and is a preview, built from the same pieces as Linux.

- `tawamd.exe` is the same daemon (`desktop/` builds on Windows too; the platform modules swap in
  `desktop/src/windows/`): the desktop hub, mDNS, state in `%LOCALAPPDATA%\Tawam`, its log in
  `tawamd.log` there (no journal). One per user, by a named mutex. It has no console window.
- There's no session bus, so the same D-Bus interface runs over a private connection per client:
  `tawamd` listens on a random loopback port and writes it, with a random token, to
  `daemon-address` in its state folder (only this user can read it). Before the D-Bus handshake
  each side proves it knows the token with an HMAC over both sides' nonces, `tawamd` first, so the
  token never goes on the wire and a client won't talk to another user's program on the port of a
  `tawamd` that has quit ([ipc.rs](../desktop/src/windows/ipc.rs)). The interface is served on
  each connection before it starts reading, so a call that comes at once isn't dropped. The token
  is the only check: zbus isn't given the client's credentials, which it can't read from an
  elevated client, so `tawamd send` works from an admin prompt too.
- The window (`tawam.exe`, beside `tawamd.exe`) starts `tawamd` when it can't reach it, as D-Bus
  activation does on Linux, and reconnects when it restarts: with no `NameOwnerChanged`, it pings
  every 2 s. The setup card's "Start when you log in" writes the user's `Run` registry key.
- Platform pieces: toasts (WinRT, with inline reply; a Start menu shortcut carries the app ID
  `app.tawam.Desktop`, which Windows 10 wants for banners; its icon is shaded, since Windows 10
  inverts a flat two-colour one; a phone toast that leaves the Action Center untouched, found by
  polling its list every 3 s, is reported dismissed), the Win32 clipboard (a message-only
  window with `AddClipboardFormatListener`), the shell's file dialog and Explorer, a notification
  area icon, "Send to" shortcuts per phone for Explorer, media control through Windows' media
  sessions ([docs/media.md](media.md), `desktop/src/windows/media.rs`), and Do Not Disturb through
  Focus assist (`desktop/src/windows/dnd.rs`: undocumented, as Windows has no API for it; read
  from its WNF state, set through the `QuietHoursSettings` service as the taskbar does).
- Windows Firewall asks the first time `tawamd` listens; Cancel makes block rules, which win over
  any allow rule. The window's "Your phone doesn't see this desktop?" gives a PowerShell line
  that drops them and lets `tawamd` in, and the phone's connection check says what to do.
- Screen mirroring: `StartMirror` returns a named pipe's name instead of a file descriptor (none
  cross the loopback connection; `desktop/src/windows/pipe.rs`, a message pipe only this user can
  open), and the runner decodes with Media Foundation (`runner/video_decoder.cpp`,
  `runner/mirror.cpp`); see [mirroring.md](mirroring.md).
- The webcam: the Tawam camera (`app/windows/camera/`, a DirectShow camera built from Softcam,
  registered by an all-users install); see [webcam.md](webcam.md).

Why a separate daemon rather than a Flutter window that hides itself: the UI can crash, be closed or
be updated without touching the connection, and other desktop tools get a stable D-Bus API. This is
the same split KDE Connect (`kdeconnectd`) and GSConnect use, and the part they get right.

## Inside `tawam-core`

```
core/src/
  identity/     device keypair + certificate, device ID, key storage trait
  pairing/      QR payload, pairing handshake (token and SPAKE2 code paths), trust store
  discovery/    mDNS advertise/browse, manual address book
  transport/    QUIC endpoint (quinn), TLS pinning, framing, sessions, pairing handshakes
  link/         connection supervisor: phone link (reconnect, backoff, heartbeat), desktop hub
  protocol/     generated protobuf types, framing, Hello/version negotiation
  outbox/       persistent queue for messages that must survive disconnects
  features/     one module per feature: notifications, clipboard, files, links, media
  events.rs     typed event bus the bridge and platform layers subscribe to
  lib.rs        `Core` handle: start/stop, commands, event stream
```

Rules:

- **Platform code is behind traits** that `tawam-core` defines and the platform implements, e.g.
  `KeyStore`, `ClipboardSink`, `NotificationSink`, `FileSink`. Tests use in-memory fakes.
- **One task per connection** (the connection supervisor) plus one task per open stream. A feature
  never blocks the control stream; slow consumers get bounded channels and drop/merge (e.g. only the
  newest clipboard value matters).
- **All state changes go through the event bus**, which is what the UI and the D-Bus interface
  observe. No polling.
- **No message contents in logs.** Log message types, sizes and timings only.

## Feature placement

| Feature | Phone side | Desktop side | Data path |
| --- | --- | --- | --- |
| Pairing | Dart UI (QR scanner) → core | `tawamd` shows QR in UI | Control stream |
| Connection health | core events → UI + service notification | core events → tray + UI | Control stream (Ping/Pong) |
| Notifications + reply | Kotlin NotificationListenerService → JNI | `tawam-desktop` notifications | Control stream |
| Clipboard | Kotlin share target / tile / foreground listener | `tawam-desktop` clipboard watcher | Control stream (text), bulk stream (images) |
| File drop | Kotlin share target, SAF for saving | `tawamd` + file chooser portal | Bulk stream per file |
| Continue on desktop | Kotlin share target (URLs) | OpenURI portal | Control stream |
| Phone as webcam | Kotlin CameraX + MediaCodec | GStreamer decode → virtual camera | Media stream |
| Screen mirroring | Kotlin MediaProjection + MediaCodec | GStreamer decode → Flutter texture | Media stream |

Video never crosses JNI into Rust as raw frames: Kotlin hands **encoded** H.264 access units to the
core, which forwards them unchanged. Decoding happens only on the desktop.

## Threading and async

- `tawam-core` is async (tokio). The bridge exposes async functions to Dart and `Stream`s for
  events (flutter_rust_bridge `StreamSink`).
- JNI entry points never block: they enqueue onto a channel and return.
- Desktop video decode runs on GStreamer's own threads; frames go to Flutter via a texture
  registrar, not through Dart.

## Storage

| Data | Android | Linux |
| --- | --- | --- |
| Device private key | Sealed with a non-exportable Android Keystore AES-256-GCM key; `filesDir/tawam/identity.json` holds the certificate and the sealed key | Secret Service, `identity.json` holding just the certificate; a `0600` file when no Secret Service takes it ([security.md](security.md#keys-and-secrets-at-rest)). Windows: sealed with DPAPI |
| Trusted peers (fingerprints, names) | `filesDir/tawam/peers.json` | `$XDG_DATA_HOME/tawam/peers.json` |
| Outbox | `filesDir/tawam/outbox/` | `$XDG_DATA_HOME/tawam/outbox/` (with `tawamd`'s other state) |
| Settings | Shared via core (`settings.json`) so service and UI agree | same |
| Connection log (no contents) | `filesDir/tawam/logs/link.log`, rotated at 512 KB (one `.1` kept) | stderr (the journal under systemd) and in memory for `GetLog` |

## Open questions

- GNOME on Wayland clipboard access from a background daemon: no data-control there; options in
  [clipboard.md](clipboard.md#gnome).
- A PipeWire camera node beside v4l2loopback, for systems that can't load the module
  ([webcam.md](webcam.md#decision)).
- Whether `tawam_bridge` on Linux should talk D-Bus, or whether the UI should embed the core when
  no daemon is present (e.g. AppImage users who don't want autostart).
