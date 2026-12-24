// The broadcast extension's link to the desktop (app/broadcast/src/lib.rs):
// one helper connection for one screen session. Every function checks its
// pointers and lengths and never lets a Rust panic out.

#ifndef TAWAM_BROADCAST_H
#define TAWAM_BROADCAST_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct TawamBroadcast TawamBroadcast;

// Events: connected (at most once), the desktop wants a keyframe, it shows at
// most `value` frames a second, encode at `value`% of the full bitrate, and
// the end (once, last), `value` saying why.
#define TAWAM_BC_CONNECTED 1
#define TAWAM_BC_KEYFRAME 2
#define TAWAM_BC_MAX_FPS 3
#define TAWAM_BC_BITRATE 4
#define TAWAM_BC_ENDED 5

// Why it ended.
#define TAWAM_BC_END_HERE 0
#define TAWAM_BC_END_DESKTOP 1
#define TAWAM_BC_END_UNREACHABLE 2
#define TAWAM_BC_END_REFUSED 3
#define TAWAM_BC_END_LOST 4

// What became of a packet.
#define TAWAM_BC_QUEUED 0
#define TAWAM_BC_WANT_KEYFRAME 1
#define TAWAM_BC_OVER 2
#define TAWAM_BC_NOT_YET 3

// Called on the link's own thread.
typedef void (*TawamBcEvent)(void *context, int32_t event, int32_t value);

// Connects in the background with the session's own key (DER) to the desktop
// `desktop_id` (32 bytes) at `address` ("ip:port"), for the 16-byte session.
// `width` × `height` is the picture's size to start with. NULL if an argument
// is wrong. `context` must stay valid until tawam_bc_free returns.
TawamBroadcast *tawam_bc_start(const uint8_t *cert, size_t cert_len,
                               const uint8_t *key, size_t key_len,
                               const uint8_t *desktop_id, size_t desktop_id_len,
                               const char *address, const uint8_t *session_id,
                               size_t session_id_len, uint32_t width,
                               uint32_t height, bool sound, void *context,
                               TawamBcEvent on_event);

// An H.264 packet (Annex B). Config packets (SPS and PPS) carry the
// picture's size. Returns one of TAWAM_BC_QUEUED and the rest.
int32_t tawam_bc_video(const TawamBroadcast *broadcast, const uint8_t *data,
                       size_t len, int64_t pts_us, bool keyframe, bool config,
                       uint32_t width, uint32_t height);

// An AAC packet: the AudioSpecificConfig first (config), then raw frames.
int32_t tawam_bc_sound(const TawamBroadcast *broadcast, const uint8_t *data,
                       size_t len, int64_t pts_us, bool config);

// The sound stopped working: the desktop is told, the video goes on.
void tawam_bc_sound_failed(const TawamBroadcast *broadcast);

// Ends the session, telling the desktop `reason` (a MediaStopReason: 1 the
// user stopped it, 4 it failed). TAWAM_BC_ENDED follows.
void tawam_bc_stop(const TawamBroadcast *broadcast, int32_t reason);

// Ends the session if it isn't over and waits for its thread. Never from the
// callback.
void tawam_bc_free(TawamBroadcast *broadcast);

#endif
