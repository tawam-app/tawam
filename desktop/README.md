# Desktop daemon (tawamd)

**`tawamd`** is Tawam's desktop daemon, on Linux and Windows (a preview). It keeps phones
connected, shows their notifications and sends replies, syncs the clipboard, sends and receives
files and links, passes calls to the phone, relays screen mirroring and the phone's camera to the
window that decodes them (and records the screen), controls media both ways, and lets phones lock
or sleep the desktop when allowed. It also owns the tray icon and the file managers' "Send with
Tawam". On Windows the same code builds as `tawamd.exe`, with `src/windows/` in place of the Linux
modules ([docs/architecture.md](../docs/architecture.md#windows-the-same-split-without-a-bus-preview)).

`tawamd` runs for the whole login session and owns the connection to your phones, so closing the
Tawam window doesn't drop them. It serves `app.tawam.Desktop.Daemon` on the session bus; the Flutter
window and any other tool are clients of that interface. See
[docs/architecture.md](../docs/architecture.md#linux-daemon--ui-client).

## Run it during development

```sh
just dev-daemon        # state in target/dev-daemon, real session bus
```

`tawamd --help` lists the flags; `tawamd send` and `tawamd autostart` are below. `--app COMMAND` is what the tray's "Open Tawam" runs (default
`tawam`; in development e.g. `--app app/build/linux/x64/debug/bundle/tawam`), `--no-tray` hides
the icon. Its state (device key, paired phones) lives in
`$XDG_DATA_HOME/tawam/` unless `--state DIR` says otherwise.

## D-Bus interface

Bus name, interface and object path: `app.tawam.Desktop.Daemon` (`/app/tawam/Desktop/Daemon`). It
sits under the app ID `app.tawam.Desktop`, which Flatpak lets the app own without extra permissions;
the window itself holds `app.tawam.Desktop` (GTK single instance). A breaking change would add a new
interface beside this one, so old clients keep working.

| Member | Kind | |
| --- | --- | --- |
| `GetState() → State` | method | This desktop, paired phones (confirmed? connected?), pairing window, replies to ask for |
| `StartPairing() → Pairing` | method | Opens a 2-minute window: 6-digit code and QR link |
| `CancelPairing()` | method | |
| `Rename(id, name)` | method | The name this desktop shows for a phone (asked for when allowing it, or from its menu) |
| `Confirm(id)` | method | Lets a newly paired phone exchange data |
| `Unpair(id)` | method | Unpairs, or rejects a phone waiting for confirmation |
| `SendReply(id, text)`, `CancelReply(id)` | methods | Answer a reply the window asked for (`State.replies`: Reply pressed where there's no inline reply) |
| `GetLog() → s` | method | Recent connection events (IDs and kinds only, never contents), for bug reports |
| `GetSettings() → Settings`, `SetSettings(Settings)` | methods | Feature switches (clipboard, notifications, receiving files, `links`: `ask`, `open` or `off`, `dnd_mirror`; read-only `dnd_available`), and where received files go (read-only `files_dir`, `files_dir_default`) |
| `PickFilesDir()`, `ResetFilesDir()` | methods | Pick the folder for received files (XDG portal; `Changed` follows a choice), or go back to the default |
| `SendFiles(id, paths) → as` | method | Sends files and folders to a phone; returns transfer IDs (queued while it's away) |
| `SendFilesWithNotice(id, paths) → as` | method | The same, with a notification: "Sending to", or that the phone isn't connected; then "Sent to" or why not. `tawamd send` uses it |
| `PickAndSend(id)` | method | Opens the desktop's file chooser (XDG portal), then sends what's picked |
| `SendLink(id, url)` | method | Sends an http, https or mailto link, or a number to call (`tel:` or as written), to a phone, which shows it as a notification to tap (queued while it's away) |
| `Call(number)` | method | A number clicked on this desktop (`tawam tel:NUMBER`, as the tel: handler): sent to the only phone with a notification saying so, or the call window opens to ask which phone (`tawam --call-number`) |
| `SendClipboard(id)` | method | Sends what's on this desktop's clipboard (text or an image) to a connected phone now, even with sending copies turned off |
| `GetTransfers() → a(Transfer)` | method | Transfers either way, newest first, with progress |
| `CancelTransfer(id)`, `ShowTransfer(id)` | methods | Stop one; show what one saved in the file manager |
| `OpenMirror(id)` | method | Opens the mirror window for a phone (`tawam --mirror ID`) |
| `StartMirror(id) → h` | method | Asks a phone to show its screen; returns a pipe with the video (H.264 byte stream). `State.mirror` says how it goes |
| `StopMirror()` | method | Ends screen mirroring |
| `MirrorStats() → (fps, kbps, late_ms)` | method | How the mirrored screen's video arrives: frames and kilobits in the last second, and how much later than the quickest frames the latest came. Zeros while none runs |
| `OpenCamera(id)` | method | Opens the camera window for a phone (`tawam --camera ID`) |
| `StartCamera(id, facing) → h` | method | Asks a phone for its camera (`back`, `front` or `""`, the phone's choice); returns a pipe as `StartMirror` does. `State.camera` says how it goes, with `facing`, `can_switch` and `rotation` |
| `StopCamera()`, `CameraFacing(facing)` | methods | End the camera session; switch it to the `back` or `front` camera |
| `MirrorPointer(action, x, y)`, `MirrorScroll(x, y, dx, dy)`, `MirrorButton(name)`, `MirrorText(text)`, `MirrorKey(name)`, `MirrorDim(on)` | methods | Control the mirrored phone: a finger (`down`, `move`, `up`, `cancel` at fractions of the picture), the wheel (notches), `back`/`home`/`recents`/`notifications`/`quick-settings`, typing, `enter`/`backspace`/`delete`/`left`/`right`, the phone's backlight to its lowest or back (`State.mirror.dimmed` follows). Dropped unless `State.mirror.control` is `ready` |
| `Changed` | signal | State changed; call `GetState` |
| `TransfersChanged` | signal | Call `GetTransfers` |
| `DevicePaired(Device)` | signal | A phone paired and waits for confirmation |

Try it: `busctl --user call app.tawam.Desktop.Daemon /app/tawam/Desktop/Daemon app.tawam.Desktop.Daemon GetState`.

## Tray icon

`tawamd` shows a status icon (StatusNotifierItem): the app icon, with the second dot hollow while
no phone is connected, and asking for attention while a new phone waits to be allowed. The tooltip
and menu list the phones and the pairing code. Each paired phone has a submenu with **Send
files…**, **Send a link…** (a small window of its own, `tawam --send-link ID`), **Call on
phone…** (`tawam --call ID`), and, while it's
connected, **Send clipboard** (a notification says how it went), **Show screen** and **Use as webcam**; a phone waiting to be allowed opens the window.
Then **Open Tawam**, **Pair a phone…** and **Quit Tawam**; clicking the icon opens the window. Plasma shows it out of the box; GNOME needs
the AppIndicator extension, and without it `tawamd` logs that and carries on.

Try it without touching a running `tawamd`: `cargo run -p tawam-desktop --example tray` cycles
through made-up states.

## Notifications

Phones' notifications show through the desktop's notification server
(`org.freedesktop.Notifications`, `src/notifications.rs`), with the app's icon (kept in
`$XDG_DATA_HOME/tawam/icons/`; Tawam's when the phone sent none) and the phone's buttons. Dismissing one, or pressing a button,
reaches the phone. On KDE Plasma they also get an inline reply field; elsewhere (GNOME) a
**Reply** button opens a small reply window (`tawam --reply ID`, its own process, not the main
window) with the message and a box for the answer; it closes once sent, and closing it drops the
reply (`State.replies`, then `SendReply` or `CancelReply`). The window gets the activation token
of the notification clicked (`XDG_ACTIVATION_TOKEN`), so GNOME lets it take focus. They're
resident and, except on GNOME, name the window's launcher (`desktop-entry`), so Plasma keeps them
in its history once the popup times out, buttons included (the reply field only while on screen);
GNOME would title them all "Tawam" with it, and keeps them in its list anyway, under the phone
app's name. They stay until the phone updates or removes its own. Without a notification server `tawamd` logs that and carries on.

Do Not Disturb follows the phone's, and the other way round (Settings → Notifications → Mirror Do
Not Disturb). On KDE Plasma `tawamd` reads the notification server's `Inhibited` and inhibits it
while the phone is on DND (Plasma shows "<phone> is on Do Not Disturb"); it can't turn off DND you
turned on yourself. On GNOME it reads and sets `org.gnome.desktop.notifications show-banners`.
Elsewhere DND isn't mirrored.

## Files

Files from a phone go to `~/Downloads/Tawam` (the `XDG_DOWNLOAD_DIR` from `user-dirs.dirs`, plus
`Tawam`), or the folder picked in the window's settings, never overwriting anything; folders keep their structure. While coming they're hidden
`.name.….tawam-part` files, kept across drops and restarts so the transfer resumes. When a transfer
is in, a notification offers **Open** and **Show in folder** (`org.freedesktop.FileManager1`,
which Nautilus, Dolphin and Nemo serve; else the folder opens); **Open** on a program or script
(`.desktop`, `.sh`, `.AppImage`, an exec bit, …) shows it in its folder instead of running it. Unfinished incoming transfers are
listed in `$XDG_DATA_HOME/tawam/transfers/`. Sending: **Send files** next to a phone in the window,
the tray menu, dropping files on the window (with several phones it asks which), right-clicking
files in a file manager, `tawamd send [--to ID] FILE...`, or `SendFiles` over D-Bus; folders are
sent whole, symlinks skipped.

The right-click entries (a "Send with Tawam" submenu with the app icon, one entry per phone)
are written by tawamd while it runs and follow pairing, unpairing and renaming: for Dolphin
`$XDG_DATA_HOME/kio/servicemenus/tawam-send.desktop` (executable, as KDE requires), for Nautilus
scripts in `$XDG_DATA_HOME/nautilus/scripts/Tawam/`. Only file managers found on `PATH` get them;
they're removed when no phone is paired. Sending this way (or from the tray) shows a notification, since nothing else
would: "Sending to <phone>", or "<phone> isn't connected" (it goes when it is), which becomes
"Sent to <phone>" or "Not sent" with the reason. They name the `tawamd` that wrote them, so a dev build's
entries run the dev build.

Try it: `busctl --user call app.tawam.Desktop.Daemon /app/tawam/Desktop/Daemon app.tawam.Desktop.Daemon SendFiles sas <phone-id> 1 /path/to/file`.

## Links

A link a phone shares to "Send to desktop" opens here as Settings → Links from your phone says:
**Ask first** (the default: a notification shows the host and the link, with **Open**), **Open
right away**, or **Off**. Only http, https and mailto links open, through the OpenURI portal (else
`xdg-open`); a link that waited while the phone was away always asks. **Send a link** next to a
phone in the window, or `SendLink` over D-Bus, sends one the other way; the phone shows it as a
notification to tap.

**Call** next to a phone sends it a number to call, as a `tel:` link over `SendLink`. The phone
shows "Number to call from…" with **Call**, which fills in its dialer; the user presses call there,
so the app needs no calling permission. Only digits, a leading `+`, and `,`/`;` pauses go: no `*`
or `#`, since some dialers run service codes as soon as they're filled in. The launcher handles
`x-scheme-handler/tel`, so a number clicked in a browser or mail app runs `tawam tel:NUMBER`, which
hands it to `tawamd` (`Call`) without a window: with one phone paired it goes straight there and a
notification says so, since the phone asks before dialing anyway; with several, a small window asks
which. The phone doesn't
send numbers to the desktop.

## Screen mirroring

**Show its screen** next to a connected phone opens a window of its own (`tawam --mirror ID`). The
phone shows a notification asking to share its screen; once its user agrees (Android asks every
time), the window shows the screen live. Closing the window, or Stop on the phone, ends it.

If the phone allows it ("Let your desktop control this screen" in Tawam, and "Tawam control" in
Android's accessibility settings), the window controls it too: click to tap, drag to swipe, the
wheel scrolls, right click is Back, middle click Home, typing goes into the focused field (Ctrl+V
types the desktop's clipboard), and a bar has Back, Home, Recent apps, Notifications, and a switch that dims the phone's screen
while the window stays bright.

`tawamd` relays the phone's H.264 frames into a pipe it hands the window (`StartMirror`), dropping
frames when the window falls behind and asking the phone for a keyframe. The window decodes with
GStreamer (`app/linux/runner/mirror.cc`; `decodebin` picks a VA-API hardware decoder when there is
one). Building the window needs `libgstreamer1.0-dev` and `libgstreamer-plugins-base1.0-dev`;
running it needs the H.264 parser and a decoder: `gstreamer1.0-plugins-bad` and
`gstreamer1.0-libav` (or `gstreamer1.0-vaapi`). The phone's sound comes through a second pipe
(`MirrorSoundPipe`) as AAC, which needs `gstreamer1.0-plugins-good` and an AAC decoder
(`gstreamer1.0-libav` has one). Built without GStreamer, the window says so.
Design: [docs/mirroring.md](../docs/mirroring.md).

## Phone as webcam

**Use its camera** next to a connected phone opens a window of its own (`tawam --camera ID`). The
phone asks its user ("Start camera"); then the window shows the camera and writes it to the
**Tawam camera**, a virtual camera that browsers and video call apps list like any webcam. The
window has a mirror switch and, on a phone with two cameras, a switch between them. Closing the
window, or Stop camera on the phone, ends it.

The Tawam camera is a v4l2loopback device, which needs the kernel module. The first time, the
window offers **Install**, which does it after asking for an administrator's password and keeps it
after a reboot. By hand, on Debian or Ubuntu:

```bash
sudo apt install v4l2loopback-dkms
```

```bash
sudo modprobe v4l2loopback devices=1 video_nr=42 card_label="Tawam camera" exclusive_caps=1
```

The device always gets 1280×720 at 30 frames a second, the picture turned upright and
letterboxed. The window's pipeline is the mirror window's plus `videoflip` and `v4l2sink`
(`app/linux/runner/mirror.cc`). Design and other distros: [docs/webcam.md](../docs/webcam.md).

## Starting with the session

[`data/`](data/) has the files packages install:

| File | Install to | Purpose |
| --- | --- | --- |
| `app.tawam.Desktop.Daemon.service` | `share/dbus-1/services/` | D-Bus activation: opening the window starts the daemon |
| `tawamd.service` | `lib/systemd/user/` | Start with the graphical session, restart on crash |
| `app.tawam.Desktop.Daemon.desktop` | `/etc/xdg/autostart/` | Same, for sessions without systemd user units |

### Inside Flatpak

A sandboxed app can't write an autostart entry or enable a systemd unit, so inside Flatpak
(`/.flatpak-info` exists) `tawamd` goes through the Background portal
(`src/background.rs`). The window's "Start Tawam when you log in" runs `tawamd autostart on` or
`off`, which asks the portal to start `tawamd` at login (or not to) and remembers the choice in
`autostart` in the state folder, since the portal can't be asked what it is; `tawamd autostart`
prints `on` or `off`, and exits 3 when the desktop says no. Each time it starts, `tawamd` asks
the portal again to run with no window, keeping autostart as chosen, so the desktop (GNOME's
background apps) doesn't stop it once the window closes.

Also different in the sandbox:

- **Phone numbers**: the launcher says it opens `tel:` links; choosing Tawam for them is the
  desktop's default apps settings, as `xdg-mime` would only change the sandbox's own list. The
  setup card says so in place of its switch.
- **Do Not Disturb**: KDE Plasma's works (the notification server); GNOME's setting isn't
  reachable through `gsettings` from the sandbox, so it isn't mirrored there.
- **Sleep** goes through logind on the system bus (`org.freedesktop.login1`), as it does outside;
  `systemctl suspend` is only the fallback.
- **The file managers' menus** need Dolphin or Nautilus on `PATH`, which the sandbox doesn't
  have, so none are written; dropping files on the window still works.
- **The Tawam camera**: the kernel module can't be loaded from the sandbox; the camera window says
  to install it on the system ([docs/webcam.md](../docs/webcam.md)).
| `app.tawam.Desktop.metainfo.xml` | `share/metainfo/` | AppStream metadata, for software centres |
| `app.tawam.Desktop.desktop` | `share/applications/` | The window's launcher. Notifications name it (`desktop-entry`): without it installed, KDE Plasma drops them from its history once the popup times out. In development: `just dev-install-launcher` |

The release archive's `install.sh` installs them for one user, with the paths fixed for `~/.local`.
A Flatpak build would use the Background portal instead.

## Network

Phones connect to **UDP 47120** and find the desktop by mDNS (**UDP 5353**). With a firewall,
allow both on your home network, e.g. `sudo ufw allow 47120/udp` and `sudo ufw allow mdns`.
