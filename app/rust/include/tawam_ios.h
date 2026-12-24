/* C ABI the iOS app calls (app/rust/src/ios/). Counterpart of the Android
 * JNI shim. Calls never block: they hand work to the core and return.
 *
 * Memory
 * - Strings in: UTF-8, NUL-terminated, borrowed for the call only.
 * - Strings out: owned by the caller; free with tawam_ios_free_string.
 * - Byte buffers in: borrowed for the call only.
 * - Byte buffers out of seal/unseal: allocated by the callback with malloc;
 *   Rust copies them, zeros the original, and frees it with free.
 * - Error strings out of seal/unseal: allocated by the callback with malloc;
 *   Rust copies them and frees them with free.
 * - Callbacks and their ctx: must stay valid until replaced (state) or for
 *   the life of the process (seal/unseal, set at start).
 *
 * Threading
 * - start, nudge, is_paired, feed_desktop: any thread.
 * - seal/unseal: a core thread, possibly not the main thread. The Keychain
 *   is thread-safe.
 * - on_state: a core thread, not the main thread. Hop to the main queue
 *   before touching UIKit.
 * - No panic crosses this ABI: a panic becomes an error or a no-op.
 */

#ifndef TAWAM_IOS_H
#define TAWAM_IOS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Link, as in phone_core's LinkState: 0 idle, 1 searching, 2 connected,
 * 3 refused. It speaks of the first paired desktop, and is called on any
 * change to any of them. `desktop_name` is borrowed for the call, or NULL if
 * unpaired. */
typedef void (*tawam_ios_state_fn)(void *ctx, int32_t link, const char *desktop_name);

/* Seal or unseal the device key. 0 on success: *output is malloc'd,
 * *output_len its length. Else non-zero and *error a malloc'd C string.
 * Never log the bytes. */
typedef int32_t (*tawam_ios_crypt_fn)(void *ctx, const uint8_t *input,
                                      size_t input_len, uint8_t **output,
                                      size_t *output_len, char **error);

/* Starts the core, or finds it running. Returns NULL on success, else an
 * error string the caller frees with tawam_ios_free_string.
 * `sealer_ctx`, `seal` and `unseal` are kept for the process lifetime. */
char *tawam_ios_start(const char *data_dir, const char *device_name,
                      void *sealer_ctx, tawam_ios_crypt_fn seal,
                      tawam_ios_crypt_fn unseal);

/* Frees a string tawam_ios_start returned. NULL is a no-op. */
void tawam_ios_free_string(char *s);

/* The network or the app came back: retry now rather than after the backoff. */
void tawam_ios_nudge(void);

/* Whether a desktop is paired. False if the core isn't running. */
bool tawam_ios_is_paired(void);

/* A paired desktop: its ID (64 hex characters) and name, borrowed for the
 * call. */
typedef void (*tawam_ios_desktop_fn)(void *ctx, const char *id,
                                     const char *name, bool connected);

/* Calls `cb` once for each paired desktop, in the order they were paired,
 * before returning. Returns how many there are. */
size_t tawam_ios_desktops(void *ctx, tawam_ios_desktop_fn cb);

/* Calls `cb` with the current state and on every change, from a core thread.
 * Replaces any earlier callback. NULL `cb` removes it. */
void tawam_ios_set_state_callback(void *ctx, tawam_ios_state_fn cb);

/* A desktop Network.framework resolved. `addrs` is `n_addrs` C strings of
 * the form IP:port, IPv6 with scope as [fe80::1%4]:port. `platform` is the
 * TXT `t` tag or NULL. Strings are borrowed for the call. */
void tawam_ios_feed_desktop(const char *short_id, const char *name,
                            const char *platform, uint32_t protocol_version,
                            const char *const *addrs, size_t n_addrs);

/* That desktop stopped announcing itself. */
void tawam_ios_desktop_gone(const char *short_id);

/* --- Files, links, clipboard, socket rebind (ios/transfer.rs) --- */

/* iOS closed the UDP socket while suspended: bind a fresh one. Call on
 * foreground, before tawam_ios_nudge. Android never calls this. */
void tawam_ios_rebind(void);

/* Goes up each time that desktop answers; 0 if unknown. After being
 * suspended the link may be dead and not know it yet: a higher number proves
 * it isn't. */
uint64_t tawam_ios_heard(const char *desktop_id);

/* Sends files at `paths` to one desktop, offered as `names` (`n` of each). Returns how
 * many transfers that made, or -1. The core opens the files again on
 * resume, so they must stay until the transfer ends. */
int tawam_ios_send_files(const char *desktop_id, const char *const *paths,
                         const char *const *names, size_t n);

void tawam_ios_cancel_transfer(const char *id);

/* ClipboardSend: 0 sent, 1 queued, 2 skipped, 3 off, 4 not paired. */
int tawam_ios_send_clipboard_text(const char *text);
int tawam_ios_send_clipboard_image(const char *mime, const uint8_t *bytes,
                                   size_t len);

/* Opens a link on one desktop. LinkSend: 0 sent, 1 queued, 2 not a link, 3 not paired, 4 failed. */
int tawam_ios_send_link(const char *desktop_id, const char *text);

/* Cleaned relative path. Caller frees with tawam_ios_free_string. */
char *tawam_ios_clean_name(const char *name);

/* Moves a finished received file into dest_dir under a cleaned unique
 * name (never overwriting). Returns the path written, or NULL. Caller
 * frees with tawam_ios_free_string. */
char *tawam_ios_place_received(const char *src, const char *name,
                               const char *dest_dir);

typedef void (*tawam_ios_transfer_fn)(void *ctx, const char *id, bool incoming,
                                      const char *state, const char *name,
                                      uint32_t files, uint64_t done,
                                      uint64_t total, const char *detail,
                                      const char *desktop_id,
                                      const char *desktop_name);
typedef void (*tawam_ios_saved_fn)(void *ctx, const char *id, const char *path,
                                   const char *name, const char *desktop_id,
                                   const char *desktop_name);
typedef void (*tawam_ios_clip_text_fn)(void *ctx, const char *text);
typedef void (*tawam_ios_clip_image_fn)(void *ctx, const char *mime,
                                        const uint8_t *bytes, size_t len);
typedef void (*tawam_ios_link_fn)(void *ctx, const char *url,
                                  const char *desktop_id,
                                  const char *desktop_name);

/* Replaces the feature callbacks. All NULL removes them. Invoked from a
 * core thread; hop to the main queue before UIKit. Strings and bytes are
 * borrowed for the call. */
void tawam_ios_set_feature_callbacks(void *ctx,
                                     tawam_ios_transfer_fn transfer,
                                     tawam_ios_saved_fn saved,
                                     tawam_ios_clip_text_fn clip_text,
                                     tawam_ios_clip_image_fn clip_image,
                                     tawam_ios_link_fn link);

uint32_t tawam_ios_max_files(void);
uint32_t tawam_ios_max_clipboard_text(void);
uint32_t tawam_ios_max_clipboard_image(void);
/* Battery, as UIDevice reads it. Percent over 100 is dropped. */
void tawam_ios_battery_changed(uint32_t percent, bool charging);

/* The phone's controls as read now. iPhone has no ringer or media volume.
 * `brightness` is 0-100, or negative if it can't be read. */
void tawam_ios_phone_controls_changed(bool torch_available, bool torch,
                                      int32_t brightness, bool ringing);

/* Commands from the core: a wake callback, then drain the queues (controls
 * the camera and the screen). The callback runs on a core thread, maybe two at once
 * for different queues; hop to the main queue before UIKit. */
typedef void (*tawam_ios_wake_fn)(void *ctx);

/* Replaces the command wake callback. NULL `cb` removes it. */
void tawam_ios_set_command_callback(void *ctx, tawam_ios_wake_fn cb);

/* Next control: true if `kind` and `value` were filled. Kinds match Android:
 * 0 ring, 1 ringer, 2 media volume, 3 torch, 4 brightness. */
bool tawam_ios_take_control(int32_t *kind, int32_t *value);

/* --- The camera as the desktop's webcam (ios/camera.rs) --- */

/* Next camera command: true if all five were filled. Kinds: 0 ask the user,
 * then start camera `facing` at most `max_size` on the longer side (a running
 * camera just takes the new session); 1 stop; 2 switch to camera `facing`.
 * Facing: 0 the phone's choice, 1 back, 2 front. For an ask, *desktop is the
 * desktop's name and *desktop_id its ID, freed with tawam_ios_free_string;
 * else NULL. */
bool tawam_ios_take_camera(int32_t *kind, char **desktop, char **desktop_id,
                           uint32_t *max_size, int32_t *facing);

/* The camera sends at width x height. Call before its first frame, and again
 * after switching. False: the session is over, stop the camera. */
bool tawam_ios_camera_started(uint32_t width, uint32_t height);

/* The camera sending (1 back, 2 front), whether there's another, and the
 * degrees (0, 90, 180, 270) to turn its picture clockwise to be upright. */
void tawam_ios_camera_info(int32_t facing, bool can_switch, uint32_t rotation);

/* One encoded H.264 unit in Annex B; `config` for SPS and PPS, with the
 * picture's size. Borrowed for the call; the core copies it into a bounded
 * queue and never blocks. Returns 0 go on, 1 make a keyframe, 2 stop, plus
 * 256 times the percentage of the full bitrate to go on at (0: as now). */
int32_t tawam_ios_camera_frame(const uint8_t *data, size_t len, int64_t pts_us,
                               bool keyframe, bool config, uint32_t width,
                               uint32_t height);

/* The phone stopped the camera: 1 the user stopped it, 2 they said no,
 * 4 it failed, 5 the app left the screen. */
void tawam_ios_camera_stopped(int32_t reason);

/* --- The screen, sent by the broadcast extension (ios/screen.rs) --- */

/* Next screen command: true if all four were filled. Kinds: 0 ask the user
 * (*text the desktop's name), then call tawam_ios_screen_accepted or
 * tawam_ios_screen_stopped; 1 the desktop is waiting for the extension: save
 * *text (the record, JSON) for it in the Keychain and show the broadcast
 * picker; 2 the session is over: wipe the record and end the broadcast.
 * *text is NULL for 2; free it with tawam_ios_free_secret. For 0,
 * *desktop_id is the desktop's ID, freed with tawam_ios_free_string; else
 * NULL. */
bool tawam_ios_take_screen(int32_t *kind, char **text, char **desktop_id,
                           uint32_t *max_size);

/* The user said yes: the core makes this session's own key and names it to
 * the desktop. */
void tawam_ios_screen_accepted(void);

/* The app ended the session: 1 the user stopped it, 2 they said no or didn't
 * start the broadcast in time, 4 it failed, 5 the app wasn't on screen. */
void tawam_ios_screen_stopped(int32_t reason);

/* Overwrites, then frees, a string from tawam_ios_take_screen. */
void tawam_ios_free_secret(char *text);

#ifdef __cplusplus
}
#endif

#endif /* TAWAM_IOS_H */
