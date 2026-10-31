# Clipboard on Linux (spike, early spike 1)

Question: can `tawamd`, a background daemon with no window, watch and set the desktop clipboard?
Short answer: **yes on KDE Plasma, wlroots compositors and COSMIC** (Wayland data-control), **and
on X11 sessions and GNOME** through the X11 selection (on GNOME via Xwayland, tried on GNOME 48).

Code: [desktop/src/clipboard/](../desktop/src/clipboard/) (`wayland.rs`, `x11.rs`, shared rules in
`mod.rs`) and [desktop/examples/clipboard.rs](../desktop/examples/clipboard.rs) (manual test tool;
`TAWAM_CLIPBOARD=x11` or `=wayland` forces a backend). `tawamd` uses data-control when the
compositor has it, else X11, and logs which.

## How it works: Wayland data-control

Normal Wayland clipboard access (`wl_data_device`) only works for the focused window. The
**data-control** protocol lets a privileged client (clipboard managers, `wl-clipboard`) see every
selection change and set the selection without focus. Two versions exist:

| Protocol | Who has it |
| --- | --- |
| `zwlr_data_control_manager_v1` (wlroots, unstable) | KDE Plasma (KWin), Sway, Hyprland, other wlroots compositors, COSMIC |
| `ext_data_control_manager_v1` (wayland-protocols staging, the successor) | Newer compositors; most keep the wlr one too |
| Neither | **GNOME (Mutter)**, on purpose: it treats background clipboard access as a sandbox hole |

It binds `ext_data_control_manager_v1` when offered, else the wlr one, through `wayland-client`
0.31 (pure Rust, no libwayland), `wayland-protocols` (staging) and `wayland-protocols-wlr`; the two
protocols share one implementation. It needs only the Wayland socket, so it also works inside
Flatpak.

Design in the module:

- A Wayland thread dispatches events. On each new selection it picks the best text MIME type,
  or, with no text offered, the best image type (PNG, JPEG, WebP, GIF), reads it through a pipe on
  a short-lived thread (a hung owner app can't block the event loop), and calls `on_change`. Text
  over 1 MiB and images over 32 MiB are ignored. Text wins when both are offered: apps copying
  table cells or rich text often add a picture of them, and the text is what's wanted.
- `set(clip)` creates a data source offering the text MIME types (or the image's one type) and
  serves the bytes on request until another app copies (`cancelled`).
- The clipboard's content when `tawamd` starts is remembered but not sent: only copies made while
  it runs are.

### Echo prevention

1. Everything we set also offers a private MIME type, `application/x-tawam-origin`. When the
   selection carries it, it's ours: skipped without reading.
2. A hash of the last text set or seen: a change with the same text is dropped. This covers
   clipboard managers (Klipper) taking over the selection with the same text, and the
   phone → desktop → phone loop when the phone side has its own echo check.
3. Password managers mark secrets with `x-kde-passwordManagerHint` (KeePassXC does): those
   selections are never read or sent. Worth a per-app setting later; Android 13+ has a similar
   `EXTRA_IS_SENSITIVE` flag for the other direction.

### Sending on request

The desktop also keeps what's on the clipboard now (including what was there when `tawamd`
started, which isn't sent by itself), so **Send clipboard** on a phone's card or in the tray
(`SendClipboard`) sends it to that phone at once, even with sending copies turned off. A secret,
or a copy we can't read (files), clears it: the button never sends an older copy instead. The
phone still drops it if its "Receive your desktop's copies" switch is off.

## Results on KDE Plasma 5.27 (Wayland, Debian 12)

Tested with the example tool and Klipper's D-Bus API as "another app" (`qdbus org.kde.klipper
/klipper setClipboardContents …`):

| Test | Result |
| --- | --- |
| Data-control available | Yes (`zwlr_data_control_manager_v1`) |
| Another app copies, `tawamd` in background sees it | Yes, immediately |
| Same text copied again | Not reported (dedupe) |
| We set text, another app pastes it | Yes |
| Our own set reported back to us (`echo-test`) | No |
| Arabic text and emoji | Round-trips intact |
| Our selection replaced by another app | Seen as a normal change |

End to end with `tawamd` and an in-process phone on the same session:
`cargo test -p tawam-desktop --test clipboard_live -- --ignored` (opt-in: it changes the clipboard
and puts the old text back). Passes: desktop → phone, phone → desktop, no echo, no contents in the
log.

Not tested yet: copying from an X11 app through Xwayland (no X11 test client on this machine; KWin
syncs the X11 and Wayland clipboards, so it should show up as a normal change), the 1 MiB limit
with a real app, and KeePassXC's hint.

## X11 backend (X11 sessions, GNOME through Xwayland)

`x11rb` (pure Rust, no libxcb). A hidden window asks XFixes to report every new `CLIPBOARD` owner,
then reads the copy the ICCCM way: `TARGETS`, the best type by the same rules, then that type,
following `INCR` when it comes in parts. To copy, the window owns `CLIPBOARD` and answers
requests, in 256 KiB parts (`INCR`) past that. The marker type and the repeat check work as on
Wayland.

Tried on KDE Plasma 5.27 through its Xwayland (`TAWAM_CLIPBOARD=x11`) against a GTK app on X11:
text both ways (Arabic and emoji intact), a 1.9 MB PNG both ways (in parts), our own copy not
reported back. Two Tawam processes rightly ignore each other's copies (the marker). Not reachable
this way on Plasma: KWin hands the Wayland clipboard to X11 only while an X11 window has focus, so
there data-control stays the backend.

Tried on GNOME 48 (Debian 13, Wayland), `tawamd` started as a systemd user unit: it has `DISPLAY`
and picks X11. Copies in GNOME Text Editor (a Wayland app, no X11 window focused) reach it, Arabic
intact, five quick copies in a row each right; text it sets pastes into Text Editor. A first try
showed the race this exposed: when the owner changes twice quickly, a late `TARGETS` answer could
be read as the data, so an answer now counts only for the type asked for, and data must be 8-bit.

## GNOME (background)

Mutter implements neither data-control protocol. Options, best first:

1. **X11 through Xwayland.** Mutter keeps the X11 `CLIPBOARD` selection in step with the Wayland
   one, and an X11 client can watch it (XFixes selection events) and own it without focus. Other
   background clipboard tools use this on GNOME (open-vm-tools, for example). Costs: Xwayland
   must be running (Mutter starts it on demand), Flatpak needs the `x11` socket, and it breaks if a
   distro disables Xwayland. The same backend also covers **X11 sessions**, which we need anyway.
   **Must be tested on a GNOME machine before relying on it.**
2. **A small GNOME Shell extension** that exposes the clipboard to `tawamd` over the session bus
   (GSConnect works this way: it lives inside the shell). Reliable, but it has to be installed
   separately, reviewed on extensions.gnome.org, and kept working on each GNOME release.
3. **The Clipboard portal** (xdg-desktop-portal 1.18+). It only works attached to a RemoteDesktop
   session, which means a consent dialog and a "being controlled" indicator. Too heavy for this.
4. **Manual fallback UX** (always works): "Send clipboard to phone" in the Tawam window (a focused
   window may read the clipboard), and for phone → desktop a notification that opens a small Tawam
   window which sets the clipboard once it has focus.

## Recommendation

- Linux backends, in order: data-control (`ext` then `wlr`), then X11 (for X11 sessions
  and GNOME through Xwayland): **done**, and `tawamd` logs which. The manual UX when neither works
  is still to do.
- Test option 1 on GNOME (a VM is enough); if it fails, plan the extension.
- Done since: `tawamd` uses the module to sync text with phones (`ClipboardSet`, see
  [protocol.md](protocol.md#feature-messages-v1)); copies over 256 KiB aren't synced. Where
  data-control is missing, `tawamd` logs it and the window says clipboard sync isn't available.

Sources: [mutter#524](https://gitlab.gnome.org/GNOME/mutter/-/issues/524) (data-control request),
[open-vm-tools#792](https://github.com/vmware/open-vm-tools/issues/792) (Xwayland clipboard on
GNOME), [xdg-desktop-portal 1.18 notes](https://www.phoronix.com/news/Flatpak-1.18-Released)
(Clipboard portal).
