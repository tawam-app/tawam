# Phone as webcam

Status: **current as of 1.0.** On Linux the desktop shows the phone's camera to other apps
through v4l2loopback, on Windows as a DirectShow camera. On macOS it shows in the camera window
only, for now. The phone side and the stream follow [mirroring.md](mirroring.md).

Related: [mirroring.md](mirroring.md) (the same media stream), [protocol.md](protocol.md),
[architecture.md](architecture.md).

## The question

A Linux app sees a camera one of two ways:

- **V4L2**: a `/dev/videoN` device. Every app reads these. A virtual one needs the
  **v4l2loopback** kernel module, which isn't in the mainline kernel, so the user (or their
  distro) installs it, and loading it needs root. Flatpak can't install or load a module, but an
  app with `--device=all` can write to the device once it's there. OBS's virtual camera works
  this way.
- **PipeWire**: a node with `media.class=Video/Source` and `media.role=Camera`. No root and no
  module, and it works from a Flatpak sandbox. But only apps that look for cameras in PipeWire
  (directly or through the camera portal) see it.

## Who sees what

| App | V4L2 (v4l2loopback) | PipeWire camera node |
|---|---|---|
| Firefox | Yes | Yes when `media.webrtc.camera.allow-pipewire` is on (Fedora 41+ turns it on; elsewhere it's in `about:config`) |
| Chrome, Chromium, Brave, Edge (so Meet, Teams and Zoom on the web) | Yes | Only with the `chrome://flags` "PipeWire Camera support" flag (`--enable-features=WebRtcPipeWireCamera`), still off by default; some users report a blank picture |
| Electron apps (Discord, Slack, Teams desktop) | Yes | Mostly no; Electron needs the same Chromium feature switched on by each app |
| Zoom (desktop) | Yes | No |
| OBS | Yes | Yes (its PipeWire camera source, OBS 30+) |
| GNOME Snapshot, Cheese, other camera apps | Yes | Snapshot and newer apps yes; older ones no |

Sources: Chromium added PipeWire capture behind a flag in M127 ([Phoronix][chrome127]) and a
December 2025 guide still tells users to turn it on by hand; Fedora made PipeWire Firefox's camera
back end in Fedora 41 ([Phoronix][fedora41]); in a February 2026 kernel-list thread a
`pipewiresink` virtual camera worked "pretty reliably" in Firefox and Chromium
([LKML][lkml]), and a Zoom forum thread from January 2026 shows Zoom still only reading V4L2.

## What was tested

On Debian 12 (KDE Plasma on Wayland, PipeWire 0.3.65, WirePlumber 0.4.13) with Firefox, Chrome
(the Flathub build) and Brave:

- `pipewiresink mode=provide` with `media.class=Video/Source` and `media.role=Camera` makes a node
  that `pw-cli` lists as a camera, but nothing can read it: `pipewiresrc` connects, gets no format
  and drops back to unconnected. The `provide` mode of Debian 12's GStreamer plugin doesn't offer
  its format; newer PipeWire (1.x) is what the kernel-list thread used.
- v4l2loopback works: with the module loaded as below, `/dev/video42` belongs to the `video`
  group, which the desktop user is in, so Tawam writes to it without root. **Firefox and Chrome
  both list "Tawam camera" and show the picture.**
- The loopback device doesn't appear as a PipeWire node (WirePlumber scans for cameras at start).
  Apps that read V4L2 don't care.

So on a stable distro from 2023, the no-setup route doesn't work at all, and on current ones it
still misses Chrome by default and Zoom, while v4l2loopback worked in both browsers on the first
try.

## Decision

**v4l2loopback on Linux.**

1. **V4L2 through v4l2loopback** is the route: it's the only one every app sees, including
   Chrome (and so Meet), Zoom and Discord, on every distro we target. The camera window writes raw
   frames (1280×720 YUY2) to the loopback device with `v4l2sink`, after the same GStreamer decode
   as mirroring ([below](#how-it-works)).
   - The device is made once, at a fixed number so other loopback users (OBS) aren't disturbed:
     `video_nr=42 card_label="Tawam camera" exclusive_caps=1`. `exclusive_caps=1` is needed for
     Chrome to list it.
   - Setup: Tawam's window checks for the device. Without it, **Install** does it all from the window
     ([below](#setup-from-the-window)), through `pkexec`.
2. **A PipeWire camera node** isn't built. It would serve users who can't or won't load a module
   (Flatpak-only systems, Secure Boot without signing the module, immutable distros), needs
   PipeWire 1.0 or newer, and would be written with the PipeWire library directly rather than
   `pipewiresink`, so it doesn't depend on the plugin's version.

A Flatpak build would need `--device=all` for the V4L2 route (Flathub accepts it for camera apps).

## What the user does

1. In the Tawam window, **Use its camera** next to a connected phone. A window of its own opens
   (`tawam --camera ID`). Without the Tawam camera device it offers **Install**, which asks for an
   administrator's password, then goes on by itself.
2. The phone shows a notification: "Use this phone's camera on Workstation?" with **Start camera**
   and **Not now**. Tapping it opens Tawam for a moment (Android asks for the camera permission the
   first time). An iPhone asks the same in Tawam itself, which must be open on its screen.
3. The window shows the camera, and video apps list **Tawam camera**. The bar has **Mirror** (flips
   the picture for apps and the window alike) and, on a phone with two cameras, **Use the front
   camera** / **back camera**.
4. Closing the window ends it, or **Stop camera** in Tawam's notification on the phone. On an
   iPhone, Tawam shows the camera over the whole app with **Stop camera**, and the camera stops
   when Tawam leaves the screen; the window says to open Tawam on the phone.

The phone's settings have "Let your desktop use this camera" (on by default); off, the request is
refused at once and the window says so. Screen mirroring can run at the same time.

## How it works

- **Protocol.** The screen's messages with `kind: CAMERA` ([protocol.md](protocol.md)), plus the
  camera's `facing` in `MediaStart` and `MediaControl` (switch) and `facing`, `can_switch` and
  `rotation` in `MediaInfo`. tawamd and the phone core keep a camera session next to the screen
  one; messages go to whichever has the `session_id`.
- **Phone (`PhoneCamera.kt`).** Camera2, not CameraX: the camera records straight into the
  hardware H.264 encoder's input surface (`VideoEncoder.kt`, shared with mirroring), so there's
  no extra library. 30 fps (the steadiest frame-rate range the camera has with 30 at the top),
  the largest 16:9 size within 1280 on the longer side, about 2.8 Mb/s. The tap on the
  notification opens an invisible activity because Android 11+ lets a foreground service use the
  camera only if it starts while the app is in front; the service then adds the `camera` type.
- **iPhone (`PhoneCamera.swift`, `CameraSource.swift`, `H264Encoder.swift`).** The same session
  logic in the phone core (`phone_core/camera.rs`), reached through the C ABI
  (`app/rust/src/ios/camera.rs`). AVFoundation picks the size and rate as Android does; each
  frame goes to a VideoToolbox H.264 encoder (real time, Baseline, no reordering, a keyframe every
  10 s or when asked, at most 3 frames waiting, newer ones dropped meanwhile), whose output is
  turned from AVCC into Annex B, SPS and PPS in a config packet before the first frame and after
  each change. iOS lets an app use the camera only while it's on the screen, so the camera stops
  when Tawam leaves it, or iOS interrupts it, with `MediaStop.reason` BACKGROUND; a request while
  it's away is refused the same way. The screen stays on meanwhile. Both sensors' angle is taken to
  be 90, not yet checked on an iPhone (the newest front cameras may differ). The simulator has no camera: tests use a
  drawn picture (`PatternCameraSource`, debug builds only) and
  `scripts/ios-camera-e2e.py` runs the whole path against the `desktop` example.
- **Upright.** A camera sends at its sensor's angle, whichever way the phone is held. The phone
  follows how it's held with the accelerometer (so it works with auto-rotate off) and sends the
  turn (`rotation`, as for a JPEG's orientation); the window turns the picture with `videoflip`,
  combined with the mirror switch.
- **Desktop (`camera_window.dart`, `mirror.cc`).** The mirror window's pipeline, then `videoflip`
  and a `tee`: one branch to the window's texture, the other scaled with borders to 1280×720 YUY2
  into `v4l2sink`. The device's size never changes (apps reading it can't follow a change), so an
  upright phone is pillarboxed. Android's encoder doesn't put a frame rate in the stream and
  v4l2sink won't take a stream without one (not-negotiated), so the window tells `h264parse` it's
  30 a second.

- **Windows (`app/windows/camera/`, `runner/mirror.cpp`).** No kernel module: a DirectShow
  camera, `tawam_camera.dll`, built from [Softcam](https://github.com/tshino/softcam) (MIT) with
  Tawam's name and class ID, beside `tawam.exe`. The camera window decodes as the mirror window
  does, turns the picture, letterboxes it into 1280×720 BGR and hands it to the DLL's sender,
  which shares it with the camera through shared memory; the camera is loaded into the app that
  uses it (a browser, Zoom). It's registered by the installer, for all-users installs only:
  registration is for the whole machine, so the DLL must be where only administrators can write
  (the window says so when it isn't registered; on a development build, `regsvr32
  tawam_camera.dll` as an administrator). Apps that list DirectShow
  cameras find it: browsers, Zoom, OBS. Windows 11's own virtual cameras
  (`MFCreateVirtualCamera`, which Media Foundation-only apps such as Windows' Camera app list)
  aren't used. Only while the window sends is there a picture: an app that opens it
  otherwise finds it empty; when the window closes the app keeps the last picture, and the
  picture comes back when a window sends again (no reopening the camera). Tried in Chrome on
  Windows 10: 1280×720 at 30 a second, mirroring and switching cameras carried through.

- **macOS (`app/macos/Runner/MirrorChannel.swift`).** The camera window decodes and turns the
  picture as the mirror window does, and shows it; switching cameras and mirroring work. There's
  no camera for other apps yet: that's a CoreMediaIO camera extension, which needs a signed app
  and the user's approval (phase 4 of [ios-macos.md](ios-macos.md)). The window says other apps
  can't use it.

## Setup from the window

**Install** (`app/lib/src/camera_setup.dart`) runs one script as root with `pkexec`; the desktop asks
for the password, Tawam never sees it. The script is passed as an argument, not a file another
program could change, and holds nothing from outside. It:

1. installs the module from the distro's own packages, with the running kernel's headers, unless
   it's there (`apt` with `--no-remove`);
2. writes the two files below, so the camera is there after a restart;
3. loads the module and checks the Tawam camera appeared.

It leaves another program's v4l2loopback options alone, and adds our device beside them with
`v4l2loopback-ctl` if it can. When something stops it, the window says what: RPM Fusion off on
Fedora, a kernel that needs a restart, Secure Boot. The commands to do it by hand (below) show only
after Tawam couldn't: an unknown distro, Flatpak, no `pkexec`.

To undo it: remove `/etc/modprobe.d/tawam-camera.conf` and `/etc/modules-load.d/tawam-camera.conf`,
and the package.

## Setup per distro

The module, then loading it now and at every boot, by hand.

| Distro | Install |
|---|---|
| Debian 12+, Ubuntu 22.04+ | `sudo apt install v4l2loopback-dkms` |
| Fedora | Enable RPM Fusion free, then `sudo dnf install akmod-v4l2loopback` (and reboot once so akmods builds it) |
| Arch, Manjaro | `sudo pacman -S v4l2loopback-dkms` (plus the headers for the running kernel, e.g. `linux-headers`) |
| openSUSE Tumbleweed | `sudo zypper install v4l2loopback-kmp-default` |

Then on all of them:

```bash
echo 'options v4l2loopback devices=1 video_nr=42 card_label="Tawam camera" exclusive_caps=1' | sudo tee /etc/modprobe.d/tawam-camera.conf
```

```bash
echo v4l2loopback | sudo tee /etc/modules-load.d/tawam-camera.conf
```

```bash
sudo modprobe v4l2loopback
```

With **Secure Boot** on, a DKMS module must be signed with a key enrolled in the firmware (Ubuntu
and Fedora's akmods walk the user through enrolling one on the next boot); otherwise the module
won't load; the window says so when that stops **Install**.

If the module is already set up for something else (OBS's virtual camera), two option files would
fight; then setup adds our device to the loaded module with `v4l2loopback-ctl add` instead
(v4l2loopback 0.12.5+). The setup check looks for our label, not just any loopback device.

## Known limits

- On Linux the device has no writer between sessions, so an app that had it open loses it and
  has to open it again. On Windows the app keeps the last picture until a window sends again.
- The camera window stays open while the camera is in use.
- On an iPhone, Tawam must stay open on the phone's screen.
- 1280×720 at 30 frames a second; no choice of size, and no flash, zoom or focus.
- On Linux it needs v4l2loopback, so root once, and a signed module with Secure Boot on. There's
  no PipeWire camera node.
- On Windows only apps that list DirectShow cameras see it (browsers, Zoom, OBS), not Media
  Foundation-only ones such as Windows' Camera app.
- On macOS no other app sees it yet.

## Open questions

- Whether Zoom and Electron apps take YUY2 from the device as Chrome and Firefox did (I420 is
  cheaper to make).
- PipeWire node on PipeWire 1.x (Fedora, Arch): does Firefox list it with no setting changed?

[chrome127]: https://www.phoronix.com/news/Chrome-127-PipeWire-Capture
[fedora41]: https://www.phoronix.com/news/Fedora-41-Firefox-PipeWire-Cam
[lkml]: https://lkml.iu.edu/2602.0/03433.html
