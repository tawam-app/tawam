# Screen mirroring

Status: **current as of 1.0.** Includes control from the desktop, sound, screenshots and
recording.

Related: [protocol.md](protocol.md#feature-messages-v1) (the messages), [architecture.md](architecture.md).

## What the user does

1. In the Tawam window, **Show its screen** next to a connected phone. A window of its own opens
   (`tawam --mirror ID`) and says "Accept on Pixel".
2. The phone shows a notification: "Show your screen on Workstation?" with **Show screen** and
   **Not now**. Tapping it opens Android's own "Start recording or casting?" screen. Android asks
   every time; Tawam can't skip it.
3. The window shows the screen live. It follows the phone when it turns.
4. Closing the window ends it, or **Stop** in Tawam's notification on the phone, or Android's own
   stop (status bar chip, lock). The window then says why and offers **Try again**.

The phone's settings have "Let your desktop show this screen" (on by default); off, the desktop's
request is refused at once and the window says so.

What's playing on the phone comes along ([Sound](#sound)), with a button in the window's bar to
silence it.

## How it works

```mermaid
sequenceDiagram
  participant W as Mirror window (Flutter + GStreamer)
  participant D as tawamd
  participant P as Phone core (Rust)
  participant A as Android (Kotlin)
  W->>D: StartMirror(id) over D-Bus
  D-->>W: pipe (read end)
  D->>P: MediaStart {session}
  P->>A: onMirror(ASK)
  A->>A: notification → consent → MediaProjection
  A->>P: mirrorStarted(w, h)
  P->>D: media stream: MediaHeader, then MediaPackets
  A->>P: mirrorFrame(encoded buffer) …
  D->>W: H.264 bytes into the pipe
  W->>W: h264parse ! decodebin ! RGBA → texture
```

- **Phone (Kotlin, `ScreenMirror.kt`).** The screen goes through a virtual display into a hardware
  H.264 encoder's input surface. Size: the screen's, scaled so the longer side is at most 1920
  (multiples of 8); up to 120 frames a second when the phone's screen and its encoder do that, else
  60; at most about 15 Mb/s at that size and 120 fps (10 at 60), less as the network needs
  ([below](#keeping-up-with-the-network)); a keyframe every 10 s or when asked, the
  last frame repeated after 100 ms of a still screen so a keyframe asked for always comes. When the
  phone turns, the old encoder is released first (many phones have only one), then a new one at
  the new shape takes over the same virtual display and the same media stream: its config packet
  carries the new size. The foreground
  service adds the `mediaProjection` type while it runs, as Android 10+ requires.
- **For the least delay on the phone**, the encoder is asked to hold one frame at most
  (`KEY_LATENCY`) and to send none out of order; the thread that takes its frames runs at display
  priority, so a game using every core doesn't hold them up; and a Wi-Fi lock keeps the radio's
  power saving off while video goes out.
- **Frames cross JNI encoded**, straight from the encoder's direct buffer (`mirrorFrame`); the core
  copies them into a packet. The answer says go on, make a keyframe, or stop.
- **Core (`core/src/media.rs`).** Each side queues at most 12 frames (about 100 ms at 120 fps).
  Live video is better late frames dropped than shown late: when the queue backs up, frames are
  dropped until the next keyframe; codec config (SPS, PPS) is never dropped for that, but only
  the newest 4 config packets wait (older ones are stale). The phone's queue
  backs up when the network is slow (once QUIC's own buffer, about 1 MB, is full: see below); the desktop's when the window decodes slowly, and then the
  desktop asks the phone for a keyframe (`MediaControl`).
- **Desktop (`desktop/src/daemon/mirror.rs`).** One screen session at a time (and one camera session beside it, [webcam.md](webcam.md)). `tawamd` writes each packet's
  bytes into the pipe from a thread of its own; a write failing means the window closed, and the
  phone is told. `State.mirror` (`asking`, `running`, `stopped` with why) is what the window shows.
- **Window (`app/linux/runner/mirror.cc`, `lib/src/mirror_window.dart`).**
  `fdsrc ! h264parse ! decodebin ! queue ! videoconvert ! RGBA ! appsink` with no clock, so each frame
  shows as soon as it's decoded; `decodebin` takes a VA-API decoder when there is one. Frames go
  into a Flutter pixel-buffer texture. `avdec_h264` (software, when there's no VA-API or NVDEC) is
  set to slice threading: its default frame threading holds back a frame per thread, a visible
  delay on many-core desktops. The pipe is a plain byte stream, where `h264parse` finds a frame's end
  only from what follows, so `tawamd` writes two access unit delimiters after each frame: without
  them the window held each picture back by two frames. Measured from the pipe to the decoded
  picture, 1920×864 at 60 a second with `avdec_h264`: 41 ms without, 8 ms with. `tawamd` logs the frame rate and drops when a session ends. The
  window keeps the picture's shape, black around it.

- **Windows (`app/windows/runner/mirror.cpp`, `video_decoder.cpp`).** Windows' connection to
  `tawamd` can't pass a handle, so `StartMirror` returns the name of a named pipe with a random
  name that only this user may open (`desktop/src/windows/pipe.rs`); the bridge opens it and hands
  the runner the handle, as Linux hands it the file descriptor. It's a message pipe: each frame
  `tawamd` writes comes out of one read, so the decoder gets whole frames and doesn't wait for
  the next one to find where a frame ends. Media Foundation's H.264 decoder (software; Windows'
  N editions need the Media Feature Pack), in low-latency mode, gives each frame back as soon as
  it's in; the runner turns its NV12 into RGBA through lookup tables (BT.601 or BT.709, limited
  or full range, as the stream says) for a Flutter pixel-buffer texture. A message from the
  decoder's thread reaches Dart through the window's message queue.

- **macOS (`app/macos/Runner/MirrorChannel.swift` and the files beside it).** The window reaches
  `tawamd` over peer-to-peer D-Bus on a private Unix socket (`desktop/src/macos/ipc.rs`), which
  passes the pipe's file descriptor as on Linux (`desktop/tests/mirror_macos.rs`). A thread reads
  the pipe, finds where each frame ends (the access unit delimiters `tawamd` writes after it) and
  hands it to VideoToolbox, which decodes it at once into an IOSurface `CVPixelBuffer`; vImage
  turns it when asked, and the newest one is the Flutter texture, so a late frame is replaced, not
  queued. Every length in the stream is checked, and a stream that won't decode ends with an error.
  The sound is AAC into an AudioQueue, at most 5 frames (about 107 ms) queued; more are dropped.
  One window per phone: a lock file in `$TMPDIR` holds the window's PID, which a second one brings
  up instead.

## Why these choices

- **The window decodes, not `tawamd`.** Frames never cross D-Bus, and `tawamd` stays small and
  free of GStreamer. A pipe is the simplest way to hand a byte stream from one process to another,
  and D-Bus passes its file descriptor.
- **A window of its own** (another process of the same app, like the reply window): Flutter on
  Linux has one window per process, and the main window stays usable. One per phone: the mirror
  and camera windows hold a name of their own for their phone (a session-bus name on Linux, a
  named mutex on Windows, a locked file on macOS; `app/linux/runner/my_application.cc`,
  `app/windows/runner/main.cpp`, `app/macos/Runner/MediaWindowLock.swift`),
  so clicking "Show screen" again brings the open window up instead of opening another and
  restarting the phone's session.
- **H.264 only**: every Android encoder has it, and every desktop can decode it. H.265
  would halve the bitrate where both sides have it.

## Keeping up with the network

- **The desktop measures, the phone adjusts.** The two clocks differ, so `tawamd` compares each
  frame's arrival with its capture time, and that with the quickest of the last 20 to 40 seconds:
  the difference is what has piled up on the way (`Meter`, `core/src/media.rs`). It tells the phone
  four times a second (`MediaControl.late_ms`), counting the least late frame since the last report,
  so one late frame changes nothing.
- **The phone's bitrate** (`RateControl`) goes down by a quarter when frames come over 80 ms late, by
  half over 300 ms, and not again for 0.7 s; to 10% at the least. Once they've been under 40 ms for
  2 s it goes up by an eighth a second, to full. The encoder changes without a restart. The camera
  does the same.
- **Frames a second** go from 120 to 60 for the rest of the session when the window's queue backs up
  three times in 10 seconds although the frames came in time: then it's the desktop that can't
  keep up (`MediaControl.max_fps`).
- **The badge** in the picture's corner shows frames a second, Mb/s and the network's health, from
  the same numbers (D-Bus `MirrorStats`): good under 40 ms late, fair to 80, then poor. A click
  shrinks it to its icon. It isn't in screenshots or recordings.

## Control

With control on, the mirror window works the phone: the mouse is a finger, and the keyboard types.

- **The user turns it on, twice.** "Let your desktop control this screen" in Tawam's settings (off
  by default; an explanation comes first, as Play requires for an accessibility service), then
  "Tawam control" in Android's accessibility settings, where Tawam sends them. The phone tells the
  desktop which of the two is missing (`MediaInfo`), and the window says so in its bar.
- **Android's only way** for an ordinary app to inject input is an accessibility service
  (`ControlService.kt`): `dispatchGesture` for touches, `performGlobalAction` for Back, Home,
  Recent apps and the notification shade. (scrcpy injects real input events, but as the shell
  user, over adb.)
- **A drag is one continued stroke.** `dispatchGesture` plays whole strokes, so a touch starts as a
  1 ms stroke that will continue (`willContinue`, Android 8+), and each later piece carries the
  moves that came while the last one played. The finger stays down in between, so a press held
  still is a long press. A click is a tap; the wheel is a short swipe held still at its end (no
  fling), notches that come meanwhile added up.
- **Typing** goes into the focused field with `ACTION_SET_TEXT`, at the cursor, then moves the
  cursor (`ACTION_SET_SELECTION`). Backspace, Delete and the arrows edit the same way; Enter is a
  new line in a multi-line field, else the keyboard's action (Android 11+). Password fields hide
  their text, so what was typed into one is remembered while it has the focus. There are no raw
  key events (shortcuts, games): those need an input method of our own or the shell.
- **Order and coalescing.** The window sends input one D-Bus call at a time, a pending move
  replaced by the newest; `tawamd` passes it on only while the phone says ready; the phone's core
  passes it to Android only for the running session and with control on.
- **While controlled**, Tawam's notification says "Workstation is controlling your screen", and the
  screen is kept on (and turned on) for 5 minutes after the last input, so it doesn't lock under
  the user.

**Dimming the phone.** A switch in the window's bar (off each session until turned on) turns the
phone's backlight to its lowest while the desktop works it: the accessibility service adds a
one-pixel transparent overlay that ignores touches and asks for brightness 0. The backlight comes
after capture, so the window's picture stays bright, and the phone stays usable: its notification
gets **Brighten**, and it brightens when mirroring ends. It's the lowest the phone allows, not off:
nearly black on OLED, faint on LCD. Turning the panel off while still capturing (scrcpy's
`--turn-screen-off`) needs the shell user.

**Unlocking.** No app can unlock a phone with a PIN, pattern or password, and Tawam won't store
one to replay it. Android may also stop screen capture when the phone locks (Android 15 QPR1
doesn't resume it). So unlock the phone, then share its screen; keeping it awake while it's
controlled stops it locking meanwhile. Android's own Smart Lock / Extend Unlock (trusted Bluetooth
devices) can keep it unlocked near the desktop.

## Sound

What apps are playing goes to the mirror window, and into a recording. "Send the phone's sound" in
the phone's settings (on by default) turns it off.

- **Android's playback capture (Android 10+, `SoundCapture.kt`)** takes what's playing, through the
  same MediaProjection consent as the screen. Only what apps let be captured, in the media, game and
  unknown categories: no calls, alarms or notifications, and apps can opt out (DRM video does). It
  also keeps playing on the phone; turn the phone down if both are heard.
- **Android asks for its microphone permission** to allow it, the first time the desktop asks to
  show the screen with the setting on, before its own consent screen. Tawam never uses the
  microphone; the settings switch says so, since Android's words don't. Saying no leaves the sound
  out: the screen still shows, and the window says why. While capturing, the service is also a
  `microphone` foreground service, which Android 11+ wants of whatever records in the background.
- **It's AAC-LC at 48 kHz, stereo, 128 kb/s**, chosen because Android's encoder, GStreamer and Windows
  all have it, and an MP4 takes it as it is. It goes on a media stream of its own (`SCREEN_SOUND`),
  so a late picture never holds it up, at a higher priority than the video. `MediaInfo.sound` says
  whether it's coming, or why not.
- **On the desktop**, `tawamd`'s queue holds at most a third of a second. `tawamd` puts an ADTS header on each
  frame and writes it to a second pipe the window asks for (`MirrorSoundPipe`), and the recorder takes
  the same frames. On Linux the window runs a second GStreamer pipeline, `fdsrc ! aacparse ! decodebin
  ! audioconvert ! audioresample ! volume ! queue ! autoaudiosink`, with no clock and a leaky queue,
  so a backlog is dropped rather than staying as delay. On Windows, Media Foundation's AAC decoder
  (`sound_player.cpp`) into `waveOut`, at most about 160 ms queued. If it can't play (no decoder, no
  output), the window says so and the picture goes on.
- **Its delay.** With no clock, sound that waited once (a Wi-Fi hiccup, the output starting) goes on
  waiting, so the buffers are short: 60 ms in the leaky queue, 50 ms in the output. Measured on
  Debian 12 with PipeWire from the pipe to the output: about 100 ms, also after a hiccup (with 200 and 100 ms buffers: 220, and 285 after one). On the phone, each
  encoded frame is sent as soon as it's made, not when the next is read (21 ms earlier).
- **With the picture:** both go by the phone's monotonic clock. Live, each plays as it arrives. In a
  recording the sound starts at its time from the first frame (an edit list).

Android 8 and 9 have no way to do this; the window says so.

## Screenshots and recording

The mirror window's bar saves the newest frame as a PNG (the runner hands the window its RGBA
bytes) and records the screen. Recording happens in `tawamd`, on the frames going to the window's
pipe, so it needs no re-encoding and is the same code on Linux and Windows: `core/src/mp4.rs`
writes an MP4 as frames arrive, starting from a keyframe it asks the phone for. Both go in the
folder for received files, and never over a file already there. When the picture changes shape (the
phone turned) the file ends and `… part 2` starts, since an MP4's track has one size. Stopping,
closing the window and the phone going away all finish the file. While it records, a hidden
journal beside the file (`.<name>.mp4.index`) lists each frame's size and time, and the file and
journal are flushed about once a second; if `tawamd` dies, it rebuilds the index from the journal
when it next starts, keeping the frames that reached the disk, and says so. The sound, when it's coming, goes in the same file as
a second track; silencing it in the window doesn't silence the recording.

## An iPhone

An iPhone shows its screen too, with what apps play, but can't be controlled: its window has no
bar and takes no taps or typing. The window says "Open Tawam on your iPhone, tap “Continue”, then
“Start Broadcast”." Tawam must be open on the phone when the desktop asks; it asks "Show this
iPhone’s screen on Workstation?", then shows iOS's broadcast button with the time left to start.
The screen keeps going after the user leaves Tawam, until it's stopped from the desktop, the red
time at the top of the phone's screen or Control Center. It comes from a broadcast extension over
a connection of its own ([protocol.md](protocol.md#helper-connections),
[ios-macos.md](ios-macos.md), decision 9).

## Known limits

- H.264 only, no H.265. On a network too slow for the video, up to about 1 MB (a second) can wait
  in QUIC's send buffer before the phone's queue notices and drops frames.
- Apps that block capture (banking, DRM video) show black.
- Sound plays on both phone and desktop; Android can't silence the phone from here without shell
  rights. On Windows up to about 160 ms of sound can queue, on macOS about 107 ms.
- A still screen's keyframe can be up to about a second old, so a recording's sound may start that
  much after its picture.
- The desktop asks; the phone can't start it from its side. A broadcast started from an iPhone's
  Control Center, not from Tawam, ends at once.
- Control has no raw key events (keyboard shortcuts, games) and no two-finger gestures (pinch).

## Testing without a phone

The dev phone answers mirroring requests with a video file:

```bash
ffmpeg -f lavfi -i testsrc2=size=720x1280:rate=30 -t 10 -c:v libx264 -profile:v baseline -bsf:v h264_mp4toannexb -f h264 test.h264
ffmpeg -f lavfi -i sine=frequency=440:sample_rate=48000 -t 10 -ac 2 -c:a aac -f adts test.aac
cargo run -p tawam-core --example phone -- --state DIR script 127.0.0.1 600 screen:test.h264 sound:test.aac
```

Then **Show its screen** in the window. `desktop/tests/mirror.rs` covers the relay without a window, and `desktop/tests/phone_controls.rs` the sound's.
`control:ready` makes the dev phone take taps and typing and print them, and `camera:FILE` (with
`rotation:DEGREES`) answers camera requests.
