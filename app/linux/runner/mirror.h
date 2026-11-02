#ifndef RUNNER_MIRROR_H_
#define RUNNER_MIRROR_H_

#include <flutter_linux/flutter_linux.h>

// The mirror window's video (`--mirror ID`), on the tawam/mirror channel:
// "start" with a file descriptor (from StartMirror over D-Bus) decodes the
// H.264 byte stream in it with GStreamer into a texture and returns the
// texture's ID; "stop" ends it. The runner tells Dart "size" ([width,
// height]) when the picture's size changes, "ended" at the end of the stream
// and "error" (a message) if decoding fails. Without GStreamer at build time,
// "start" fails with code "unavailable".
//
// The camera window (`--camera ID`) uses the same channel: "start" with a map
// {fd, device, width, height} also writes the picture to a V4L2 loopback
// device, and "direction" turns or flips it (videoflip's video-direction).
//
// "startSound" with a file descriptor (from MirrorSoundPipe) plays the AAC in
// it beside the picture; "soundMuted" (a bool) silences it. The runner tells
// Dart "soundError" (a message) if that fails; the picture goes on.
//
// "fit" with [width, height, extra] shapes the window to a picture of that
// size with `extra` pixels of buttons under it, as when the phone turns.
void mirror_setup(FlView* view);

#endif  // RUNNER_MIRROR_H_
