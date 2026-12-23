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
 * 3 refused. `desktop_name` is borrowed for the call, or NULL if unpaired. */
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

/* Battery, as UIDevice reads it. Percent over 100 is dropped. */
void tawam_ios_battery_changed(uint32_t percent, bool charging);

/* The phone's controls as read now. iPhone has no ringer or media volume.
 * `brightness` is 0-100, or negative if it can't be read. */
void tawam_ios_phone_controls_changed(bool torch_available, bool torch,
                                      int32_t brightness, bool ringing);

/* Whether `url` is a tel: link the core would let the phone open. */
bool tawam_ios_tel_link_ok(const char *url);

/* Commands from the core: a wake callback, then drain the queues.
 * The callback runs on a core thread; hop to the main queue before UIKit. */
typedef void (*tawam_ios_wake_fn)(void *ctx);

/* Replaces the command wake callback. NULL `cb` removes it. */
void tawam_ios_set_command_callback(void *ctx, tawam_ios_wake_fn cb);

/* Next control: true if `kind` and `value` were filled. Kinds match Android:
 * 0 ring, 1 ringer, 2 media volume, 3 torch, 4 brightness. */
bool tawam_ios_take_control(int32_t *kind, int32_t *value);

/* Next tel: link from the desktop, or NULL. Other links stay queued.
 * Free with tawam_ios_free_string. */
char *tawam_ios_take_tel(void);

#ifdef __cplusplus
}
#endif

#endif /* TAWAM_IOS_H */
