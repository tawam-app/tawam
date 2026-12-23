# Media control

Status: **current as of 1.0.**

Related: [protocol.md](protocol.md) ("Media control"), [architecture.md](architecture.md).

## What it does

Three parts. Each is useful on its own.

1. **Pause for calls.** When the phone rings, music and videos playing on the desktop pause
   (or turn down once it is answered). When the call ends (answered and hung up, declined, or missed), the players Tawam paused play
   again. Players the user played, stopped or closed during the call are left alone.
2. **The phone's media on the desktop.** What the phone is playing (Spotify, YouTube, a
   podcast app) shows on the desktop as a player of its own, "Spotify on Pixel". The desktop's
   media keys, KDE's media widget and GNOME's media controls pause it, skip it and seek in it.
3. **The desktop's media on the phone.** A media notification on the phone shows what the
   desktop is playing, with play/pause, previous and next. It also shows on the lock screen and on
   watches.

Answering or declining a call on the desktop, and call audio there, aren't part of Tawam. Part 1
only needs to know that a call is happening.

## Knowing a call is happening (phone)

`PhoneMedia.kt`. Two signals, either one is enough, and neither needs a permission:

- **Call notifications**, seen through the notification access Tawam already has. A call
  notification (category `call`, from the dialer and from WhatsApp, Signal, Telegram, Meet and
  Teams alike) is **ringing** when it has a full-screen intent and **in a call** when it's
  ongoing. Missed-call notifications have the category too, but neither of those, so they don't
  count.
- **The audio mode**, which Android sets for phone calls and for VoIP apps that use its call
  system: `MODE_RINGTONE` is ringing, `MODE_IN_CALL` and `MODE_IN_COMMUNICATION` are in a call.
  Android 12+ reports changes (`addOnModeChangedListener`); before that it's read whenever a
  call notification comes or goes, and every 2 seconds while a call is on, so the end is noticed.

Android 12+ hides ongoing notifications from listeners by default (`default_filter_types` is
conversations and alerting), so there the audio mode does most of the work; before 12 the
notifications do.

`READ_PHONE_STATE` would be exact for ordinary phone calls, but it's a runtime permission that
only covers the dialer, so Tawam doesn't ask for it.

The phone sends the phase only when it changes, and once after each reconnect.

## Pausing and resuming (desktop)

`desktop/src/mpris.rs` and `desktop/src/daemon/media.rs`. `tawamd` talks to players over **MPRIS** on
the session bus.

- **The call starts** (the first phone in a call): every `org.mpris.MediaPlayer2.*` player whose
  `PlaybackStatus` is `Playing` and that can pause is paused, and remembered.
- **The call ends** (the last phone out of one): each remembered player still there and still
  `Paused` is played again.
- **The phone drops off during a call**: if it's back within 10 minutes and says the call is over,
  the players come back as above. After that nothing is played again: music coming on long after
  a call is a surprise.
- **Unpairing** during a call ends it without playing anything again.
- Tawam's own players (the phones', `org.mpris.MediaPlayer2.tawam.*`) are never paused: the phone
  pauses those itself.
- **Browsers**: Firefox and Chromium are MPRIS players, so YouTube and web players pause too. A
  browser with media keys turned off isn't one, and can't be paused.

Desktop settings, in **Music and calls**: *When your phone rings*, **Pause** (the default),
**Turn down** or **Keep playing**; with Pause, *Play again after the call* (on).

## Turning it down instead of pausing

Some people would rather keep the music on, quietly, through a call. The setting becomes one
choice with three answers:

*When your phone rings*: **Pause** (as above) · **Turn down**, with *Volume during calls* (20 %
by default, 5–90 %) · **Keep playing**.

### Which volume

Not the player's own: MPRIS `Volume` is optional, and Firefox, Chromium and Spotify don't take it
reliably. Not the speakers' either: that would also mute the desktop's notification sounds.
Instead, **each playing stream's volume in the sound server**,
the same slider the system's volume mixer shows per app.

- **Linux**: PipeWire and PulseAudio both speak the PulseAudio protocol (`pipewire-pulse`). `tawamd`
  runs `pactl` (`list sink-inputs`, `set-sink-input-volume`): nothing to add to the build, and it's
  installed wherever PulseAudio or `pipewire-pulse` is. A crate (`libpulse-binding`) would save
  the process per call, but it's a new dependency: only if `pactl` turns out to be missing in
  practice. Flatpak needs `--socket=pulseaudio` and `pactl` in the runtime; if `pactl` isn't
  there, the choice falls back to pausing and the setting says so. Only a working `pactl` is
  remembered: the sound server may start after `tawamd`.
- **Windows**: Core Audio's audio sessions (`IAudioSessionManager2` on each playback device,
  `ISimpleAudioVolume`), the per-app sliders of Windows' volume mixer. A feature of the `windows`
  crate already used (`Win32_Media_Audio`), not a new dependency.

### The rules

- **When**: once the call is answered (`CALL_PHASE_IN_CALL`: also dialling out and VoIP calls), not
  while it rings. What plays may be a meeting, and a call left ringing, silenced or declined
  shouldn't make it hard to hear. Pausing still starts at the first ring, so the ring is heard
  (`counts_as_call`).
- **Which streams**: the ones playing (Linux: not corked; Windows: `AudioSessionStateActive`) and
  not muted when the call starts, but not `tawamd`'s own, nor Windows' system sounds.
- **How far**: to the chosen share of its volume, so 20 % makes a stream at 100 % play at 20 % and
  one at 50 % at 10 %. That keeps each app's balance, and the result never ends up louder.
- **Smoothly**: down over half a second, up again over 2 seconds, in a few steps, so it doesn't
  jump.
- **Back after the call**: each stream goes back to the volume it had, but only if it's still there
  and still at the volume Tawam set. If the user moved its slider during the call, it stays where
  they put it (as with pausing: what the user touched is theirs).
- **Never left quiet**: unlike pausing, turning down always comes back. When the phone drops off
  for more than 10 minutes, on unpairing, and when `tawamd` stops, the streams go back up straight
  away (no fade when stopping). The remembered volumes are written to `call-volume.json` in the
  state folder, so a crash during a call is put right at the next start (streams that are gone,
  or that were moved, are left alone).
- **What was done is undone**: the choice is read when the call starts. Changing it during a call
  changes the next one, not this one.
- *Play again after the call* applies to **Pause** only, and is hidden for the others.
- One at a time: a call starting while the last one's fade runs waits for it, so it reads the
  volumes after.
- A stream that starts during the call plays at its own volume. Turning those down too
  (`pactl subscribe`, Windows' session-created event) can come after, if it's missed.

### Code

- `core/src/settings.rs`: `media_pause_calls` stays the on/off (old settings files keep working),
  with `media_call_lower: bool` (off: pause) and `media_call_volume: u8` (percent, 5–90, default
  20).
- `core/src/media_control.rs`: `CallPause` remembers what was done (`Done { paused, lowered }`,
  each `Lowered` with the stream's id, volume before and volume set) and hands back streams to
  turn up on unpairing (`forget`) and when the phone is gone too long (`overdue`). The rules above
  are plain functions with tests (`call_volume`, `fade`, `restore`), and `LoweredFile` is the crash
  file. Volumes are PulseAudio's units (65536 is 100 %) per channel; Windows has one channel.
- `desktop/src/volume.rs` (Linux, `pactl --format=json`, so PulseAudio 16 or later) and
  `desktop/src/windows/volume.rs`: `available()`, `playing()`, `volume(id)`, `set(id, volume)`.
  `daemon/media.rs` `call_from` picks pause or turn down; `media_shutdown` turns back up.
- Settings over D-Bus (`dbus.rs`, with read-only `media_call_lower_available`), the bridge
  (`api/desktop.rs`, `DesktopMediaSettings`), and `media_card.dart`: a segmented button for the
  three answers, the slider under it when **Turn down** is picked.
- No protocol change: the phone sends the same `CallState`.
- Website: the Music tile and demo say it can turn down instead.

## The phone's media on the desktop

- **Phone**: `MediaSessionManager.getActiveSessions` works because Tawam is a notification
  listener. Each session's title, artist, album, duration, position, state and actions go to the
  core once a burst of changes settles (300 ms). The cover is scaled to 320 px and sent as a JPEG.
  Tawam's own session (part 3) is left out. The app's name comes from its notification, which
  needs no package visibility.
- **Desktop**: each phone player is served as an MPRIS player on a D-Bus connection of its own,
  `org.mpris.MediaPlayer2.tawam.p<phone>_<n>`, with `Identity` "<app> on <phone>". Covers are
  written to `media-art/` in the state folder for `mpris:artUrl`. Play, Pause, Next, Previous,
  Seek and SetPosition go back to the phone, which calls the session's transport controls. The
  players go when the phone disconnects.
- Phone switch, in **Music and calls**: *Show what's playing on your desktop* (on).

## The desktop's media on the phone

- **Desktop**: `tawamd` watches `PropertiesChanged`, `Seeked` and players coming and going, reads
  them all once things settle (300 ms), and sends the list when it changed. Covers come from
  `mpris:artUrl`, only `file://` URLs of at most 256 KiB: `tawamd` doesn't fetch from the web.
- **Phone**: a `MediaSession` of its own and a `MediaStyle` notification on a low-importance
  "Desktop media" channel, showing the playing player, else the one that played last. Collapsed,
  before Android 11, it's a layout of Tawam's own (`desktop_media_small.xml`): EMUI draws the
  standard one's cover over the last button. Its buttons use Android's own media icons, which
  EMUI draws right where it stretches an app's. Its
  buttons, and the lock screen's and a watch's, send commands to the desktop, which calls the
  player's MPRIS method. It goes when the desktop disconnects or nothing is playing there.
- Desktop switch: *Show what's playing here on your phone* (on). On the phone, the channel can be
  turned off in Android's settings like any other.

Flatpak: the sandbox needs `--talk-name=org.mpris.MediaPlayer2.*` to see players and
`--own-name=org.mpris.MediaPlayer2.tawam.*` to serve the phones'.

## Windows

`desktop/src/windows/media.rs` stands in for MPRIS with Windows' media sessions, the ones its volume
flyout shows (`GlobalSystemMediaTransportControlsSessionManager`); the rules are the same.

- The desktop's players are its sessions, by app ID (Edge's is `msedge.exe`), watched through
  their change events. Their names come from the Store, the Start menu, or the running program's
  file description ("Microsoft Edge"). A playing track's position moves on by itself, so only a
  jump of more than 2 s is sent as news.
- Each phone player gets a session of its own: a hidden window's media controls
  (`SystemMediaTransportControls`), on a thread that pumps its messages. The flyout shows its
  title, "<artist> · <app> on <phone>" and the cover; media keys reach it when Windows routes
  them there. A program's sessions are named after its file whatever app ID it sets, so
  `tawamd.exe`'s are the ones left out of the desktop's.

## macOS

`desktop/src/macos/media.rs` stands in for MPRIS.

- The phone's players show in Control Center's Now Playing (`MPNowPlayingInfoCenter`), with play,
  pause, next, previous and seek from there and the media keys (`MPRemoteCommandCenter`). It's
  served by `tawamd`'s embedded agent, which has the AppKit run loop, and MediaPlayer is loaded
  when first needed. A process has one Now Playing entry, so it shows the player that started
  playing last, else the one heard from last, as "<artist> · <app> on <phone>".
- The Mac's own players: macOS has no public way to see or control other apps' players (only
  the private MediaRemote framework, which Tawam doesn't use). So nothing goes to the phone,
  and **Pause** for calls can't work; the window says so and greys it out.
- **Turn down** works, on the whole output (`desktop/src/macos/volume.rs`): macOS has no public
  per-app volume. The rules above apply, with one stream.

## Protocol

Envelope fields 80–82, in [protocol.md](protocol.md): `CallState`, `MediaPlayers` (covers inline,
once per connection) and `MediaCommand` (not queued). There's no capability: a build without
media control skips the unknown messages. Rules and tests are in `core/src/media_control.rs`.

## Privacy

- Track titles and covers go only to the paired device, over the same encrypted link as
  notifications. The logs say how many players were paused, never what was playing.
- `CallState` carries no caller details.
- Each direction has its own switch, and pausing for calls has its own on the desktop.
