//! JNI entry points for `app.tawam.mobile.TawamCore` (Kotlin). They never
//! block: each one hands work to the core and returns.

use std::io::{Seek, SeekFrom};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use jni::objects::{
    GlobalRef, JByteArray, JByteBuffer, JClass, JIntArray, JLongArray, JObject, JObjectArray,
    JString, JValue,
};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_FALSE, JNI_TRUE};
use jni::{JNIEnv, JavaVM};

use crate::api::phone::{LinkState, PhoneState};
use tawam_core::clipboard::{Clip, Image};
use tawam_core::identity::{IdentityError, KeySealer, Zeroizing};
use tawam_core::notifications::Command;
use tawam_core::phone_controls::Command as ControlCommand;
use tawam_core::protocol::v1;

use crate::phone_core::{
    self, CameraCommand, ClipboardSend, DesktopMedia, DesktopRef, FileEvent, IncomingLink,
    LinkSend, MediaCommand, MirrorCommand, MirrorInput, NotificationCommand, TransferUpdate,
};
use tawam_core::transfer::LocalFile;

/// Starts the core (or finds it running), the device key sealed by
/// `device_key` (`DeviceKey.kt`). Returns null on success, else the reason.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_nativeStart(
    mut env: JNIEnv,
    _class: JClass,
    data_dir: JString,
    device_name: JString,
    device_key: JObject,
) -> jstring {
    let result = (|| {
        let data_dir: String = env.get_string(&data_dir)?.into();
        let device_name: String = env.get_string(&device_name)?.into();
        let sealer = KeystoreSealer {
            vm: env.get_java_vm()?,
            device_key: env.new_global_ref(&device_key)?,
        };
        anyhow::Ok((data_dir, device_name, sealer))
    })()
    .and_then(|(dir, name, sealer)| {
        phone_core::start(
            Path::new(&dir),
            &name,
            sealer,
            tawam_core::Platform::Android,
        )
        .map(|_| ())
    });
    match result {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => env
            .new_string(format!("{e:#}"))
            .map(JString::into_raw)
            .unwrap_or(std::ptr::null_mut()),
    }
}

/// Seals the device key with `DeviceKey.kt`'s key in the Android Keystore.
struct KeystoreSealer {
    vm: JavaVM,
    device_key: GlobalRef,
}

impl KeystoreSealer {
    /// `deviceKey.method(input)`, a `byte[] (byte[])`. Both arrays are
    /// zeroed after, since one of them is the key in plain text.
    fn call(&self, method: &str, input: &[u8]) -> Result<Zeroizing<Vec<u8>>, IdentityError> {
        let failed = |e: String| IdentityError::Keystore(format!("Android Keystore: {e}"));
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|e| failed(e.to_string()))?;
        let input = env
            .byte_array_from_slice(input)
            .map_err(|e| failed(e.to_string()))?;
        let result = env.call_method(
            &self.device_key,
            method,
            "([B)[B",
            &[JValue::Object(&input)],
        );
        let thrown = take_exception(&mut env);
        zero(&mut env, &input);
        let _ = env.delete_local_ref(input);
        let output = match (result.and_then(|v| v.l()), thrown) {
            (_, Some(thrown)) => return Err(failed(thrown)),
            (Err(e), None) => return Err(failed(e.to_string())),
            (Ok(output), None) if output.is_null() => return Err(failed("no result".into())),
            (Ok(output), None) => JByteArray::from(output),
        };
        let bytes = env.convert_byte_array(&output).map(Zeroizing::new);
        zero(&mut env, &output);
        let _ = env.delete_local_ref(output);
        bytes.map_err(|e| failed(e.to_string()))
    }
}

impl KeySealer for KeystoreSealer {
    fn seal(&self, key: &[u8]) -> Result<Vec<u8>, IdentityError> {
        Ok(self.call("seal", key)?.to_vec())
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, IdentityError> {
        self.call("unseal", sealed)
    }
}

/// Clears a pending Java exception, saying what it was.
fn take_exception(env: &mut JNIEnv) -> Option<String> {
    if !env.exception_check().unwrap_or(false) {
        return None;
    }
    let thrown = env.exception_occurred().ok();
    let _ = env.exception_clear();
    let described = thrown.and_then(|thrown| {
        let text = env
            .call_method(&thrown, "toString", "()Ljava/lang/String;", &[])
            .and_then(|v| v.l())
            .ok()
            .and_then(|s| string(env, &JString::from(s)).ok());
        let _ = env.exception_clear();
        let _ = env.delete_local_ref(thrown);
        text
    });
    Some(described.unwrap_or_else(|| "an exception".into()))
}

/// Overwrites a Java `byte[]` with zeros.
fn zero(env: &mut JNIEnv, array: &JByteArray) {
    if let Ok(len) = env.get_array_length(array) {
        let _ = env.set_byte_array_region(array, 0, &vec![0; len as usize]);
    }
}

#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_isPaired(
    _env: JNIEnv,
    _class: JClass,
) -> jboolean {
    match phone_core::get() {
        Ok(core) if core.is_paired() => JNI_TRUE,
        _ => JNI_FALSE,
    }
}

/// Whether a clipboard change would be sent anywhere
/// (`PhoneCore::clipboard_wanted`).
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_clipboardWanted(
    _env: JNIEnv,
    _class: JClass,
) -> jboolean {
    match phone_core::get() {
        Ok(core) if core.clipboard_wanted() => JNI_TRUE,
        _ => JNI_FALSE,
    }
}

#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_nudge(_env: JNIEnv, _class: JClass) {
    if let Ok(core) = phone_core::get() {
        core.nudge("network changed");
    }
}

#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_setScreenOn(
    _env: JNIEnv,
    _class: JClass,
    on: jboolean,
) {
    if let Ok(core) = phone_core::get() {
        core.set_screen_on(on != JNI_FALSE);
    }
}

/// The phone's clipboard holds `text` (shared to Tawam, sent from the tile,
/// or seen while the app is open; `explicit` for the first two). Returns a
/// `phone_core::ClipboardSend` as an int.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_sendClipboard(
    mut env: JNIEnv,
    _class: JClass,
    text: JString,
    explicit: jboolean,
) -> jint {
    let Ok(text) = env.get_string(&text).map(String::from) else {
        return ClipboardSend::Skipped as jint;
    };
    match phone_core::get() {
        Ok(core) => core.send_clipboard(Clip::Text(text), explicit != JNI_FALSE) as jint,
        Err(_) => ClipboardSend::NotPaired as jint,
    }
}

/// The phone's clipboard holds an image (`mime`, `bytes`); like
/// `sendClipboard`.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_sendClipboardImage(
    mut env: JNIEnv,
    _class: JClass,
    mime: JString,
    bytes: JByteArray,
    explicit: jboolean,
) -> jint {
    let (Ok(mime), Ok(bytes)) = (string(&mut env, &mime), env.convert_byte_array(&bytes)) else {
        return ClipboardSend::Skipped as jint;
    };
    let clip = Clip::Image(Image {
        mime,
        bytes: bytes.into(),
    });
    match phone_core::get() {
        Ok(core) => core.send_clipboard(clip, explicit != JNI_FALSE) as jint,
        Err(_) => ClipboardSend::NotPaired as jint,
    }
}

/// The paired desktops, as [`desktop_fields`].
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_desktops(
    mut env: JNIEnv,
    _class: JClass,
) -> jni::sys::jobjectArray {
    string_array(&mut env, &desktop_fields(&phone_core::state()))
        .map(JObjectArray::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// What Kotlin knows of the paired desktops, in the order they were paired:
/// `[id, name, link]` for each, one after the other, `link` 0 idle, 1
/// searching, 2 connected, 3 refused.
fn desktop_fields(state: &PhoneState) -> Vec<String> {
    state
        .desktops
        .iter()
        .flat_map(|d| {
            let link = match d.link {
                LinkState::Idle => "0",
                LinkState::Searching => "1",
                LinkState::Connected => "2",
                LinkState::Refused => "3",
            };
            [d.info.id.clone(), d.info.name.clone(), link.to_string()]
        })
        .collect()
}

/// A Java `String[]`.
fn string_array<'a>(env: &mut JNIEnv<'a>, strings: &[String]) -> anyhow::Result<JObjectArray<'a>> {
    let array = env.new_object_array(strings.len() as jint, "java/lang/String", JObject::null())?;
    for (i, string) in strings.iter().enumerate() {
        let string = env.new_string(string)?;
        env.set_object_array_element(&array, i as jint, &string)?;
        env.delete_local_ref(string)?;
    }
    Ok(array)
}

/// The user shared `text`: if it's a web link, the desktop `desktop_id` opens it.
/// Returns a `phone_core::LinkSend` as an int; `NotALink` means share it as
/// text instead.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_sendLink(
    mut env: JNIEnv,
    _class: JClass,
    desktop_id: JString,
    text: JString,
) -> jint {
    let Ok(text) = env.get_string(&text).map(String::from) else {
        return LinkSend::NotALink as jint;
    };
    let Ok(desktop_id) = string(&mut env, &desktop_id) else {
        return LinkSend::NotPaired as jint;
    };
    match phone_core::get() {
        Ok(core) => core.send_link(&desktop_id, &text) as jint,
        Err(_) => LinkSend::NotPaired as jint,
    }
}

/// A notification was posted or updated on the phone. `action_ids` and
/// `action_titles` are parallel (the buttons, besides the reply);
/// `reply_action_id` is null if it can't be replied to; `icon` is the app's
/// icon as PNG, or null.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_postNotification(
    mut env: JNIEnv,
    _class: JClass,
    key: JString,
    package: JString,
    app_name: JString,
    title: JString,
    text: JString,
    posted_at_ms: jlong,
    action_ids: JObjectArray,
    action_titles: JObjectArray,
    reply_action_id: JString,
    silent: jboolean,
    icon: JByteArray,
) {
    let Ok(core) = phone_core::get() else {
        return;
    };
    let result = (|| {
        let ids = strings(&mut env, &action_ids)?;
        let titles = strings(&mut env, &action_titles)?;
        let icon = if icon.is_null() {
            Vec::new()
        } else {
            env.convert_byte_array(&icon)?
        };
        anyhow::Ok(v1::NotificationPosted {
            key: string(&mut env, &key)?,
            app_package: string(&mut env, &package)?,
            app_name: string(&mut env, &app_name)?,
            title: string(&mut env, &title)?,
            text: string(&mut env, &text)?,
            posted_at_ms,
            actions: ids
                .into_iter()
                .zip(titles)
                .map(|(id, title)| v1::NotificationButton { id, title })
                .collect(),
            reply_action_id: string(&mut env, &reply_action_id)?,
            silent: silent != JNI_FALSE,
            app_icon: icon,
        })
    })();
    if let Ok(n) = result {
        core.post_notification(n);
    }
}

/// Whether the desktop's command (`kind` as in `onNotificationCommand`: 0
/// dismiss, 1 press button `action_id`, 2 reply through `action_id`) may be
/// carried out on a notification on the phone now, given as `postNotification`
/// would get it. False for anything else, or if the core isn't running.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_notificationCommandAllowed(
    mut env: JNIEnv,
    _class: JClass,
    kind: jint,
    action_id: JString,
    key: JString,
    package: JString,
    title: JString,
    text: JString,
    action_ids: JObjectArray,
    action_titles: JObjectArray,
    reply_action_id: JString,
) -> jboolean {
    let Ok(core) = phone_core::get() else {
        return JNI_FALSE;
    };
    let result = (|| {
        let ids = strings(&mut env, &action_ids)?;
        let titles = strings(&mut env, &action_titles)?;
        let n = v1::NotificationPosted {
            key: string(&mut env, &key)?,
            app_package: string(&mut env, &package)?,
            title: string(&mut env, &title)?,
            text: string(&mut env, &text)?,
            actions: ids
                .into_iter()
                .zip(titles)
                .map(|(id, title)| v1::NotificationButton { id, title })
                .collect(),
            reply_action_id: string(&mut env, &reply_action_id)?,
            ..Default::default()
        };
        anyhow::Ok((string(&mut env, &action_id)?, n))
    })();
    let Ok((action_id, n)) = result else {
        return JNI_FALSE;
    };
    let command = match kind {
        0 => Command::Dismiss,
        1 => Command::Button(&action_id),
        2 => Command::Reply(&action_id),
        _ => return JNI_FALSE,
    };
    if core.notification_command_allowed(n, command) {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// Android's Do Not Disturb as read now (on listener connect and each change).
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_dndChanged(
    _env: JNIEnv,
    _class: JClass,
    on: jboolean,
) {
    if let Ok(core) = phone_core::get() {
        core.dnd_changed(on != 0);
    }
}

/// Android's battery as read now (service start and each change).
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_batteryChanged(
    _env: JNIEnv,
    _class: JClass,
    percent: jint,
    charging: jboolean,
) {
    if let Ok(core) = phone_core::get() {
        core.battery_changed(percent.max(0) as u32, charging != 0);
    }
}

/// The phone's controls as read now; `brightness` -1 while Tawam can't set it.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_phoneControlsChanged(
    _env: JNIEnv,
    _class: JClass,
    ringer: jint,
    media_volume: jint,
    torch_available: jboolean,
    torch: jboolean,
    brightness: jint,
    ringing: jboolean,
) {
    if let Ok(core) = phone_core::get() {
        core.phone_controls_changed(v1::PhoneControls {
            allowed: false,
            ringer,
            media_volume: media_volume.max(0) as u32,
            torch_available: torch_available != 0,
            torch: torch != 0,
            brightness: u32::try_from(brightness).ok(),
            ringing: ringing != 0,
            media_volume_available: None,
        });
    }
}

/// Android's call state: 0 none, 1 ringing, 2 in a call (`CallPhase`).
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_callState(
    _env: JNIEnv,
    _class: JClass,
    phase: jint,
) {
    if let (Ok(core), Ok(phase)) = (phone_core::get(), v1::CallPhase::try_from(phase)) {
        core.call_state(phase);
    }
}

// Media player flags (`PhoneMedia.kt`).
const MEDIA_PLAYING: jint = 1;
const MEDIA_CAN_PLAY: jint = 2;
const MEDIA_CAN_PAUSE: jint = 4;
const MEDIA_CAN_NEXT: jint = 8;
const MEDIA_CAN_PREVIOUS: jint = 16;
const MEDIA_CAN_SEEK: jint = 32;

/// The phone's media sessions now, as parallel arrays; `arts` holds each
/// cover (JPEG) or null.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_mediaPlayers(
    mut env: JNIEnv,
    _class: JClass,
    ids: JObjectArray,
    apps: JObjectArray,
    titles: JObjectArray,
    artists: JObjectArray,
    albums: JObjectArray,
    durations: JLongArray,
    positions: JLongArray,
    flags: JIntArray,
    arts: JObjectArray,
) {
    let Ok(core) = phone_core::get() else {
        return;
    };
    let result = (|| {
        let ids = strings(&mut env, &ids)?;
        let apps = strings(&mut env, &apps)?;
        let titles = strings(&mut env, &titles)?;
        let artists = strings(&mut env, &artists)?;
        let albums = strings(&mut env, &albums)?;
        let n = ids.len();
        let mut durations_v = vec![0i64; n];
        let mut positions_v = vec![0i64; n];
        let mut flags_v = vec![0i32; n];
        env.get_long_array_region(&durations, 0, &mut durations_v)?;
        env.get_long_array_region(&positions, 0, &mut positions_v)?;
        env.get_int_array_region(&flags, 0, &mut flags_v)?;
        let mut players = Vec::with_capacity(n);
        for i in 0..n {
            let art = env.get_object_array_element(&arts, i as i32)?;
            let art_bytes = if art.is_null() {
                Vec::new()
            } else {
                let array = JByteArray::from(art);
                let bytes = env.convert_byte_array(&array)?;
                env.delete_local_ref(array)?;
                bytes
            };
            let f = flags_v[i];
            players.push(v1::MediaPlayer {
                id: ids[i].clone(),
                app_name: apps.get(i).cloned().unwrap_or_default(),
                title: titles.get(i).cloned().unwrap_or_default(),
                artist: artists.get(i).cloned().unwrap_or_default(),
                album: albums.get(i).cloned().unwrap_or_default(),
                duration_ms: durations_v[i],
                position_ms: positions_v[i],
                playing: f & MEDIA_PLAYING != 0,
                can_play: f & MEDIA_CAN_PLAY != 0,
                can_pause: f & MEDIA_CAN_PAUSE != 0,
                can_next: f & MEDIA_CAN_NEXT != 0,
                can_previous: f & MEDIA_CAN_PREVIOUS != 0,
                can_seek: f & MEDIA_CAN_SEEK != 0,
                art: art_bytes,
                ..Default::default()
            });
        }
        anyhow::Ok(players)
    })();
    match result {
        Ok(players) => core.media_players(players),
        Err(e) => core.log(format!("media players unreadable: {e:#}")),
    }
}

/// A button in the desktop's media notification: `action` is a
/// `MediaAction`, `position_ms` for seeking.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_desktopMediaCommand(
    _env: JNIEnv,
    _class: JClass,
    action: jint,
    position_ms: jlong,
) {
    if let (Ok(core), Ok(action)) = (phone_core::get(), v1::MediaAction::try_from(action)) {
        core.desktop_media_command(action, position_ms);
    }
}

/// Android is capturing the screen at `width` × `height` for the session the
/// desktop asked for. False if there's none any more: stop capturing.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_mirrorStarted(
    _env: JNIEnv,
    _class: JClass,
    width: jint,
    height: jint,
) -> jboolean {
    match phone_core::get() {
        Ok(core) if core.mirror_started(width.max(0) as u32, height.max(0) as u32) => JNI_TRUE,
        _ => JNI_FALSE,
    }
}

/// One output buffer of the screen encoder: `size` bytes at `offset` of the
/// direct `buffer`, with `MediaCodec.BufferInfo`'s time and flags, and the
/// picture's size. Returns 0 (go on), 1 (make the next frame a keyframe) or
/// 2 (the session is over: stop capturing) or 3 (fewer frames a second), plus 256 times the
/// percentage of the full bitrate to change to (0: as now).
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_mirrorFrame(
    env: JNIEnv,
    _class: JClass,
    buffer: JByteBuffer,
    offset: jint,
    size: jint,
    pts_us: jlong,
    flags: jint,
    width: jint,
    height: jint,
) -> jint {
    let Ok(core) = phone_core::get() else {
        return 2;
    };
    encoded_frame(&env, &buffer, offset, size, |data| {
        core.mirror_frame(
            data,
            pts_us,
            flags & KEY_FRAME != 0,
            flags & CODEC_CONFIG != 0,
            (width.max(0) as u32, height.max(0) as u32),
        )
    })
}

/// Whether Android should capture what's playing while it shows the screen.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_mirrorSoundWanted(
    _env: JNIEnv,
    _class: JClass,
) -> jboolean {
    match phone_core::get() {
        Ok(core) if core.mirror_sound_wanted() => JNI_TRUE,
        _ => JNI_FALSE,
    }
}

/// Whether the session's sound is coming: a `MediaSound`. With On, opens its
/// stream; false if there's no session any more: stop capturing.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_mirrorSoundState(
    _env: JNIEnv,
    _class: JClass,
    state: jint,
) -> jboolean {
    let sound = v1::MediaSound::try_from(state).unwrap_or(v1::MediaSound::Failed);
    match phone_core::get() {
        Ok(core) if core.mirror_sound_state(sound) => JNI_TRUE,
        _ => JNI_FALSE,
    }
}

/// One output buffer of the sound's encoder, as `mirrorFrame`. Returns 0 (go
/// on) or 2 (the session is over: stop capturing) or 3 (fewer frames a second), plus 256 times the
/// percentage of the full bitrate to change to (0: as now).
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_mirrorSoundFrame(
    env: JNIEnv,
    _class: JClass,
    buffer: JByteBuffer,
    offset: jint,
    size: jint,
    pts_us: jlong,
    flags: jint,
) -> jint {
    let Ok(core) = phone_core::get() else {
        return 2;
    };
    encoded_frame(&env, &buffer, offset, size, |data| {
        (
            core.mirror_sound_frame(data, pts_us, flags & CODEC_CONFIG != 0),
            0,
        )
    })
}

// MediaCodec.BUFFER_FLAG_KEY_FRAME, BUFFER_FLAG_CODEC_CONFIG.
const KEY_FRAME: jint = 1;
const CODEC_CONFIG: jint = 2;

/// Hands `size` bytes at `offset` of an encoder's direct `buffer` to `send`;
/// its answer as an int (0 if the buffer can't be read).
fn encoded_frame(
    env: &JNIEnv,
    buffer: &JByteBuffer,
    offset: jint,
    size: jint,
    send: impl FnOnce(&[u8]) -> (phone_core::FrameAnswer, u32),
) -> jint {
    let (Ok(address), Ok(capacity)) = (
        env.get_direct_buffer_address(buffer),
        env.get_direct_buffer_capacity(buffer),
    ) else {
        return 0;
    };
    let (Ok(offset), Ok(size)) = (usize::try_from(offset), usize::try_from(size)) else {
        return 0;
    };
    if address.is_null() || offset.checked_add(size).is_none_or(|end| end > capacity) {
        return 0;
    }
    // SAFETY: a direct buffer of `capacity` bytes, checked above, which the
    // encoder doesn't touch until Kotlin releases it after this returns.
    let data = unsafe { std::slice::from_raw_parts(address.add(offset), size) };
    let (answer, percent) = send(data);
    answer as jint | (percent as jint) << 8
}

/// Android's camera is sending at `width` × `height` for the session the
/// desktop asked for. False if there's none any more: stop the camera.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_cameraStarted(
    _env: JNIEnv,
    _class: JClass,
    width: jint,
    height: jint,
) -> jboolean {
    match phone_core::get() {
        Ok(core) if core.camera_started(width.max(0) as u32, height.max(0) as u32) => JNI_TRUE,
        _ => JNI_FALSE,
    }
}

/// The camera sending (1 back, 2 front), whether there's another, and the
/// degrees to turn its picture clockwise.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_cameraInfo(
    _env: JNIEnv,
    _class: JClass,
    facing: jint,
    can_switch: jboolean,
    rotation: jint,
) {
    let facing = v1::CameraFacing::try_from(facing).unwrap_or(v1::CameraFacing::Unspecified);
    if let Ok(core) = phone_core::get() {
        core.camera_info(facing, can_switch != 0, rotation.rem_euclid(360) as u32);
    }
}

/// One output buffer of the camera's encoder, as `mirrorFrame`.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_cameraFrame(
    env: JNIEnv,
    _class: JClass,
    buffer: JByteBuffer,
    offset: jint,
    size: jint,
    pts_us: jlong,
    flags: jint,
    width: jint,
    height: jint,
) -> jint {
    let Ok(core) = phone_core::get() else {
        return 2;
    };
    encoded_frame(&env, &buffer, offset, size, |data| {
        core.camera_frame(
            data,
            pts_us,
            flags & KEY_FRAME != 0,
            flags & CODEC_CONFIG != 0,
            (width.max(0) as u32, height.max(0) as u32),
        )
    })
}

/// Android stopped the camera: 1 the user stopped it, 2 they said no, 4 it failed.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_cameraStopped(
    _env: JNIEnv,
    _class: JClass,
    reason: jint,
) {
    let reason = v1::MediaStopReason::try_from(reason).unwrap_or(v1::MediaStopReason::User);
    if let Ok(core) = phone_core::get() {
        core.camera_stopped(reason);
    }
}

/// Android stopped capturing: 1 the user stopped it, 2 they said no, 4 it failed.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_mirrorStopped(
    _env: JNIEnv,
    _class: JClass,
    reason: jint,
) {
    let reason = v1::MediaStopReason::try_from(reason).unwrap_or(v1::MediaStopReason::User);
    if let Ok(core) = phone_core::get() {
        core.mirror_stopped(reason);
    }
}

/// Android's accessibility service for Tawam (screen control) started or stopped.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_controlServiceChanged(
    _env: JNIEnv,
    _class: JClass,
    running: jboolean,
) {
    phone_core::set_control_service(running != 0);
}

/// Tawam's accessibility service dimmed the backlight to its lowest, or
/// turned it back.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_controlDimmed(
    _env: JNIEnv,
    _class: JClass,
    dimmed: jboolean,
) {
    phone_core::set_dimmed(dimmed != 0);
}

/// Android didn't set Do Not Disturb to `on` as the desktop asked.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_dndNotApplied(
    _env: JNIEnv,
    _class: JClass,
    on: jboolean,
) {
    if let Ok(core) = phone_core::get() {
        core.dnd_not_applied(on != 0);
    }
}

/// A notification left the phone.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_removeNotification(
    mut env: JNIEnv,
    _class: JClass,
    key: JString,
) {
    if let (Ok(core), Ok(key)) = (phone_core::get(), string(&mut env, &key)) {
        core.remove_notification(&key);
    }
}

/// Sends shared files to the desktop. `names`, `sizes` and `fds` are
/// parallel; the fds are open, seekable files whose ownership passes to the
/// core (Kotlin detached them). Returns how many transfers that made, or -1.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_sendFiles(
    mut env: JNIEnv,
    _class: JClass,
    desktop_id: JString,
    names: JObjectArray,
    sizes: JLongArray,
    fds: JIntArray,
) -> jint {
    let result = (|| {
        let names = strings(&mut env, &names)?;
        let len = names.len();
        let mut size_buf = vec![0i64; len];
        let mut fd_buf = vec![0i32; len];
        anyhow::ensure!(
            env.get_array_length(&sizes)? as usize == len,
            "sizes don't match"
        );
        anyhow::ensure!(
            env.get_array_length(&fds)? as usize == len,
            "fds don't match"
        );
        env.get_long_array_region(&sizes, 0, &mut size_buf)?;
        env.get_int_array_region(&fds, 0, &mut fd_buf)?;
        // Ours from here on, whatever happens next.
        let owned: Vec<OwnedFd> = fd_buf
            .iter()
            .map(|&fd| unsafe { OwnedFd::from_raw_fd(fd) })
            .collect();
        let files = names
            .into_iter()
            .zip(size_buf)
            .zip(owned)
            .map(|((name, size), fd)| {
                let fd = Arc::new(fd);
                LocalFile {
                    name,
                    size: size.max(0) as u64,
                    // Each (re)send reads from the start; the clone shares the
                    // offset, and only one send of a file runs at a time.
                    open: Arc::new(move || {
                        let mut file = std::fs::File::from(fd.try_clone()?);
                        file.seek(SeekFrom::Start(0))?;
                        Ok(file)
                    }),
                    path: None,
                }
            })
            .collect();
        phone_core::get()?.send_files(&string(&mut env, &desktop_id)?, files)
    })();
    match result {
        Ok(n) => n as jint,
        Err(_) => -1,
    }
}

#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_cancelTransfer(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) {
    if let (Ok(core), Ok(id)) = (phone_core::get(), string(&mut env, &id)) {
        core.cancel_transfer(&id);
    }
}

/// A Java string, or "" for null.
fn string(env: &mut JNIEnv, s: &JString) -> anyhow::Result<String> {
    if s.is_null() {
        return Ok(String::new());
    }
    Ok(env.get_string(s)?.into())
}

/// A Java `String[]`, nulls as "".
fn strings(env: &mut JNIEnv, array: &JObjectArray) -> anyhow::Result<Vec<String>> {
    if array.is_null() {
        return Ok(Vec::new());
    }
    let len = env.get_array_length(array)?;
    (0..len)
        .map(|i| {
            let item = JString::from(env.get_object_array_element(array, i)?);
            let s = string(env, &item);
            env.delete_local_ref(item)?;
            s
        })
        .collect()
}

/// Calls `listener.onState(String[] desktops)` ([`desktop_fields`]) now and
/// whenever that changes, `listener.onClipboard(String text)` for each
/// text from a desktop and `onClipboardImage(String mime, byte[] bytes)` for
/// each image, and `listener.onNotificationCommand(int kind,
/// String key, String actionId, String text)` for what the desktop's user did
/// with a notification (kind 0 dismiss, 1 button, 2 reply; 3 sets Do Not Disturb, `text` "on" or "off"), `onLink(String
/// url, ...)` for each link from a desktop, `onTransfer` / `onFileSaved` for
/// file transfers, `onMirror` for screen mirroring and `onMirrorInput` for
/// the desktop controlling it, from a thread of its own. Replaces any earlier
/// listener; null removes it.
#[no_mangle]
pub extern "system" fn Java_app_tawam_mobile_TawamCore_setListener(
    env: JNIEnv,
    _class: JClass,
    listener: JObject,
) {
    let generation = LISTENER_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    if listener.is_null() {
        return;
    }
    let (Ok(vm), Ok(listener)) = (env.get_java_vm(), env.new_global_ref(&listener)) else {
        return;
    };
    std::thread::Builder::new()
        .name("tawam-listener".into())
        .spawn(move || notify_loop(vm, listener, generation))
        .ok();
}

/// Each listener thread runs until a newer listener (or null) is set.
static LISTENER_GENERATION: AtomicU64 = AtomicU64::new(0);

fn notify_loop(vm: JavaVM, listener: GlobalRef, generation: u64) {
    let Ok(mut env) = vm.attach_current_thread_permanently() else {
        return;
    };
    let mut states = phone_core::subscribe();
    let mut clipboard = phone_core::subscribe_clipboard();
    // Only texts that arrive from now on.
    let mut clipboard_seen = clipboard.borrow_and_update().0;
    let mut commands = phone_core::subscribe_notification_commands();
    let mut files = phone_core::subscribe_file_events();
    let mut links = phone_core::subscribe_links();
    let mut mirror = phone_core::subscribe_mirror();
    // A runtime of our own just to wait on the channel: this thread must stay
    // attached to the JVM, so it can't be one of the core's workers.
    let Ok(waiter) = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    else {
        return;
    };
    let mut last = None;
    loop {
        if LISTENER_GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        // Only what Kotlin is told: a new round trip time or attempt must not
        // wake the main thread.
        let desktops = desktop_fields(&states.borrow_and_update());
        if last.as_ref() != Some(&desktops) {
            call_on_state(&mut env, &listener, &desktops);
            last = Some(desktops);
        }
        // Wake up now and then to notice a replaced listener even when idle.
        let woke = waiter.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                tokio::select! {
                    changed = states.changed() => changed.is_ok(),
                    changed = clipboard.changed() => changed.is_ok(),
                    changed = commands.changed() => changed.is_ok(),
                    changed = files.changed() => changed.is_ok(),
                    changed = links.changed() => changed.is_ok(),
                    changed = mirror.changed() => changed.is_ok(),
                }
            })
            .await
        });
        if woke == Ok(false) {
            return;
        }
        let (n, clip) = clipboard.borrow_and_update().clone();
        if n != clipboard_seen {
            clipboard_seen = n;
            match clip {
                Some(Clip::Text(text)) => call_on_clipboard(&mut env, &listener, &text),
                Some(Clip::Image(image)) => call_on_clipboard_image(&mut env, &listener, &image),
                None => {}
            }
        }
        commands.borrow_and_update();
        for command in phone_core::take_notification_commands() {
            call_on_notification_command(&mut env, &listener, &command);
        }
        links.borrow_and_update();
        for link in phone_core::take_links() {
            call_on_link(&mut env, &listener, &link);
        }
        mirror.borrow_and_update();
        for command in phone_core::take_mirror_commands() {
            call_on_mirror(&mut env, &listener, &command);
        }
        for command in phone_core::take_camera_commands() {
            call_on_camera(&mut env, &listener, &command);
        }
        for input in phone_core::take_mirror_input() {
            call_on_mirror_input(&mut env, &listener, &input);
        }
        for command in phone_core::take_media_commands() {
            call_on_media_command(&mut env, &listener, &command);
        }
        for command in phone_core::take_control_commands() {
            call_on_phone_control(&mut env, &listener, command);
        }
        if let Some(shown) = phone_core::take_desktop_media() {
            call_on_desktop_media(&mut env, &listener, shown.as_ref());
        }
        files.borrow_and_update();
        for event in phone_core::take_file_events() {
            match event {
                FileEvent::Transfer(update) => call_on_transfer(&mut env, &listener, &update),
                FileEvent::Saved {
                    id,
                    desktop,
                    path,
                    name,
                } => {
                    let path = path.to_string_lossy();
                    call_on_file_saved(&mut env, &listener, &id, &path, &name, &desktop);
                }
            }
        }
    }
}

/// `onTransfer(String id, boolean incoming, String state, String name, int
/// files, long done, long total, String detail, String desktopId, String
/// desktopName)`.
fn call_on_transfer(env: &mut JNIEnv, listener: &GlobalRef, t: &TransferUpdate) {
    let strings = [
        t.id.as_str(),
        t.state,
        t.name.as_str(),
        t.detail.as_str(),
        t.desktop.id.as_str(),
        t.desktop.name.as_str(),
    ]
    .map(|s| env.new_string(s).map(JObject::from));
    let [Ok(id), Ok(state), Ok(name), Ok(detail), Ok(desktop_id), Ok(desktop_name)] = strings
    else {
        return;
    };
    let result = env.call_method(
        listener,
        "onTransfer",
        "(Ljava/lang/String;ZLjava/lang/String;Ljava/lang/String;IJJLjava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
        &[
            JValue::Object(&id),
            JValue::Bool(t.incoming as jboolean),
            JValue::Object(&state),
            JValue::Object(&name),
            JValue::Int(t.files.min(i32::MAX as u32) as jint),
            JValue::Long(t.done.min(i64::MAX as u64) as jlong),
            JValue::Long(t.total.min(i64::MAX as u64) as jlong),
            JValue::Object(&detail),
            JValue::Object(&desktop_id),
            JValue::Object(&desktop_name),
        ],
    );
    if result.is_err() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    for obj in [id, state, name, detail, desktop_id, desktop_name] {
        let _ = env.delete_local_ref(obj);
    }
}

/// `onFileSaved(String id, String path, String name, String desktopId,
/// String desktopName)`.
fn call_on_file_saved(
    env: &mut JNIEnv,
    listener: &GlobalRef,
    id: &str,
    path: &str,
    name: &str,
    desktop: &DesktopRef,
) {
    let strings =
        [id, path, name, &desktop.id, &desktop.name].map(|s| env.new_string(s).map(JObject::from));
    let [Ok(id), Ok(path), Ok(name), Ok(desktop_id), Ok(desktop_name)] = strings else {
        return;
    };
    let result = env.call_method(
        listener,
        "onFileSaved",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
        &[
            JValue::Object(&id),
            JValue::Object(&path),
            JValue::Object(&name),
            JValue::Object(&desktop_id),
            JValue::Object(&desktop_name),
        ],
    );
    if result.is_err() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    for obj in [id, path, name, desktop_id, desktop_name] {
        let _ = env.delete_local_ref(obj);
    }
}

fn call_on_notification_command(
    env: &mut JNIEnv,
    listener: &GlobalRef,
    command: &NotificationCommand,
) {
    let (kind, key, action_id, text) = match command {
        NotificationCommand::Dismiss { key } => (0, key.as_str(), "", ""),
        NotificationCommand::Action { key, action_id } => (1, key.as_str(), action_id.as_str(), ""),
        NotificationCommand::Reply {
            key,
            action_id,
            text,
        } => (2, key.as_str(), action_id.as_str(), text.as_str()),
        // Do Not Disturb: on if `text` is "on".
        NotificationCommand::DoNotDisturb { on } => (3, "", "", if *on { "on" } else { "off" }),
    };
    let (Ok(key), Ok(action_id), Ok(text)) = (
        env.new_string(key),
        env.new_string(action_id),
        env.new_string(text),
    ) else {
        return;
    };
    let (key, action_id, text) = (
        JObject::from(key),
        JObject::from(action_id),
        JObject::from(text),
    );
    if env
        .call_method(
            listener,
            "onNotificationCommand",
            "(ILjava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
            &[
                JValue::Int(kind),
                JValue::Object(&key),
                JValue::Object(&action_id),
                JValue::Object(&text),
            ],
        )
        .is_err()
    {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    for obj in [key, action_id, text] {
        let _ = env.delete_local_ref(obj);
    }
}

fn call_on_clipboard(env: &mut JNIEnv, listener: &GlobalRef, text: &str) {
    call_with_string(env, listener, "onClipboard", text);
}

/// `listener.onClipboardImage(String mime, byte[] bytes)`.
fn call_on_clipboard_image(env: &mut JNIEnv, listener: &GlobalRef, image: &Image) {
    let Ok(mime) = env.new_string(&image.mime) else {
        return;
    };
    let mime = JObject::from(mime);
    let Ok(bytes) = env.byte_array_from_slice(&image.bytes) else {
        let _ = env.delete_local_ref(mime);
        return;
    };
    let bytes = JObject::from(bytes);
    if env
        .call_method(
            listener,
            "onClipboardImage",
            "(Ljava/lang/String;[B)V",
            &[JValue::Object(&mime), JValue::Object(&bytes)],
        )
        .is_err()
    {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    let _ = env.delete_local_ref(mime);
    let _ = env.delete_local_ref(bytes);
}

/// `onCamera(int command, String desktopName, int maxSize, int facing, String
/// desktopId)`: 0 ask the user and start camera `facing` (0 the phone's
/// choice, 1 back, 2 front), 1 stop, 2 switch to camera `facing`.
fn call_on_camera(env: &mut JNIEnv, listener: &GlobalRef, command: &CameraCommand) {
    let (kind, desktop_id, desktop, max_size, facing) = match command {
        CameraCommand::Ask {
            desktop_id,
            desktop,
            max_size,
            facing,
        } => (
            0,
            desktop_id.as_str(),
            desktop.as_str(),
            *max_size as jint,
            *facing as jint,
        ),
        CameraCommand::Stop => (1, "", "", 0, 0),
        CameraCommand::Switch(facing) => (2, "", "", 0, *facing as jint),
    };
    let (Ok(desktop), Ok(desktop_id)) = (env.new_string(desktop), env.new_string(desktop_id))
    else {
        return;
    };
    let (desktop, desktop_id) = (JObject::from(desktop), JObject::from(desktop_id));
    if env
        .call_method(
            listener,
            "onCamera",
            "(ILjava/lang/String;IILjava/lang/String;)V",
            &[
                JValue::Int(kind),
                JValue::Object(&desktop),
                JValue::Int(max_size),
                JValue::Int(facing),
                JValue::Object(&desktop_id),
            ],
        )
        .is_err()
    {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    let _ = env.delete_local_ref(desktop);
    let _ = env.delete_local_ref(desktop_id);
}

/// `onMirror(int command, String desktopName, int maxSize, String
/// desktopId)`: 0 ask the user and start, 1 stop.
fn call_on_mirror(env: &mut JNIEnv, listener: &GlobalRef, command: &MirrorCommand) {
    let (kind, desktop_id, desktop, max_size) = match command {
        MirrorCommand::Ask {
            desktop_id,
            desktop,
            max_size,
        } => (0, desktop_id.as_str(), desktop.as_str(), *max_size as jint),
        MirrorCommand::Stop => (1, "", "", 0),
    };
    let (Ok(desktop), Ok(desktop_id)) = (env.new_string(desktop), env.new_string(desktop_id))
    else {
        return;
    };
    let (desktop, desktop_id) = (JObject::from(desktop), JObject::from(desktop_id));
    if env
        .call_method(
            listener,
            "onMirror",
            "(ILjava/lang/String;ILjava/lang/String;)V",
            &[
                JValue::Int(kind),
                JValue::Object(&desktop),
                JValue::Int(max_size),
                JValue::Object(&desktop_id),
            ],
        )
        .is_err()
    {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    let _ = env.delete_local_ref(desktop);
    let _ = env.delete_local_ref(desktop_id);
}

/// `onMirrorInput(int kind, int code, float x, float y, float dx, float dy,
/// String text)`: kind 0 a pointer (`code` the `PointerAction`: 1 down, 2
/// move, 3 up, 4 cancel), 1 scroll, 2 a button (`code` the `InputButton`), 3
/// text, 4 a key (`code` the `InputKey`), 5 dim (`code` 1) or brighten (0). x
/// and y are fractions of the screen.
fn call_on_mirror_input(env: &mut JNIEnv, listener: &GlobalRef, input: &MirrorInput) {
    let (kind, code, x, y, dx, dy, text) = match input {
        MirrorInput::Pointer { action, x, y } => (0, *action as jint, *x, *y, 0.0, 0.0, ""),
        MirrorInput::Scroll { x, y, dx, dy } => (1, 0, *x, *y, *dx, *dy, ""),
        MirrorInput::Button(b) => (2, *b as jint, 0.0, 0.0, 0.0, 0.0, ""),
        MirrorInput::Text(t) => (3, 0, 0.0, 0.0, 0.0, 0.0, t.as_str()),
        MirrorInput::Key(k) => (4, *k as jint, 0.0, 0.0, 0.0, 0.0, ""),
        MirrorInput::Dim(on) => (5, jint::from(*on), 0.0, 0.0, 0.0, 0.0, ""),
    };
    let Ok(text) = env.new_string(text) else {
        return;
    };
    let text = JObject::from(text);
    if env
        .call_method(
            listener,
            "onMirrorInput",
            "(IIFFFFLjava/lang/String;)V",
            &[
                JValue::Int(kind),
                JValue::Int(code),
                JValue::Float(x),
                JValue::Float(y),
                JValue::Float(dx),
                JValue::Float(dy),
                JValue::Object(&text),
            ],
        )
        .is_err()
    {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    let _ = env.delete_local_ref(text);
}

/// `onMediaCommand(String playerId, int action, long positionMs)`, action a
/// `MediaAction`.
fn call_on_media_command(env: &mut JNIEnv, listener: &GlobalRef, command: &MediaCommand) {
    let Ok(id) = env.new_string(&command.player_id) else {
        return;
    };
    let id = JObject::from(id);
    if env
        .call_method(
            listener,
            "onMediaCommand",
            "(Ljava/lang/String;IJ)V",
            &[
                JValue::Object(&id),
                JValue::Int(command.action as jint),
                JValue::Long(command.position_ms),
            ],
        )
        .is_err()
    {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    let _ = env.delete_local_ref(id);
}

/// `onPhoneControl(int kind, int value)`, kind a `PhoneControls.KIND_*`.
fn call_on_phone_control(env: &mut JNIEnv, listener: &GlobalRef, command: ControlCommand) {
    let (kind, value): (jint, jint) = match command {
        ControlCommand::Ring(on) => (0, on as jint),
        ControlCommand::Ringer(mode) => (1, mode as jint),
        ControlCommand::MediaVolume(percent) => (2, percent as jint),
        ControlCommand::Torch(on) => (3, on as jint),
        ControlCommand::Brightness(percent) => (4, percent as jint),
    };
    if env
        .call_method(
            listener,
            "onPhoneControl",
            "(II)V",
            &[JValue::Int(kind), JValue::Int(value)],
        )
        .is_err()
    {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

/// `onDesktopMedia(String app, String title, String artist, String album,
/// long durationMs, long positionMs, int flags, byte[] art)`: what the
/// desktop plays; `app` null (and the rest empty) when there's nothing.
fn call_on_desktop_media(env: &mut JNIEnv, listener: &GlobalRef, shown: Option<&DesktopMedia>) {
    let empty = v1::MediaPlayer::default();
    let info = shown.map_or(&empty, |m| &m.info);
    let texts = [&info.app_name, &info.title, &info.artist, &info.album]
        .map(|s| env.new_string(s).map(JObject::from));
    let [Ok(app), Ok(title), Ok(artist), Ok(album)] = texts else {
        return;
    };
    let art = match shown.and_then(|m| m.art.as_ref()) {
        Some(bytes) => env
            .byte_array_from_slice(bytes)
            .map(JObject::from)
            .unwrap_or_default(),
        None => JObject::null(),
    };
    let flags = [
        (info.playing, MEDIA_PLAYING),
        (info.can_play, MEDIA_CAN_PLAY),
        (info.can_pause, MEDIA_CAN_PAUSE),
        (info.can_next, MEDIA_CAN_NEXT),
        (info.can_previous, MEDIA_CAN_PREVIOUS),
        (info.can_seek, MEDIA_CAN_SEEK),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .fold(0, |all, (_, bit)| all | bit);
    let null = JObject::null();
    let result = env.call_method(
        listener,
        "onDesktopMedia",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;JJI[B)V",
        &[
            JValue::Object(if shown.is_some() { &app } else { &null }),
            JValue::Object(&title),
            JValue::Object(&artist),
            JValue::Object(&album),
            JValue::Long(info.duration_ms),
            JValue::Long(shown.map_or(0, |m| m.position_ms)),
            JValue::Int(flags),
            JValue::Object(&art),
        ],
    );
    if result.is_err() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    for obj in [app, title, artist, album, art] {
        let _ = env.delete_local_ref(obj);
    }
}

/// `onLink(String url, String desktopId, String desktopName)`.
fn call_on_link(env: &mut JNIEnv, listener: &GlobalRef, link: &IncomingLink) {
    let strings = [&link.url, &link.desktop.id, &link.desktop.name]
        .map(|s| env.new_string(s).map(JObject::from));
    let [Ok(url), Ok(desktop_id), Ok(desktop_name)] = strings else {
        return;
    };
    let result = env.call_method(
        listener,
        "onLink",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
        &[
            JValue::Object(&url),
            JValue::Object(&desktop_id),
            JValue::Object(&desktop_name),
        ],
    );
    if result.is_err() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    for obj in [url, desktop_id, desktop_name] {
        let _ = env.delete_local_ref(obj);
    }
}

/// `listener.method(String)`.
fn call_with_string(env: &mut JNIEnv, listener: &GlobalRef, method: &str, text: &str) {
    let Ok(text) = env.new_string(text) else {
        return;
    };
    let text = JObject::from(text);
    if env
        .call_method(
            listener,
            method,
            "(Ljava/lang/String;)V",
            &[JValue::Object(&text)],
        )
        .is_err()
    {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    let _ = env.delete_local_ref(text);
}

fn call_on_state(env: &mut JNIEnv, listener: &GlobalRef, desktops: &[String]) {
    // A frame of its own, freeing the array whatever happens: this thread
    // stays attached, so nothing else would.
    let result = env.with_local_frame(16, |env| -> anyhow::Result<()> {
        let array = string_array(env, desktops)?;
        env.call_method(
            listener,
            "onState",
            "([Ljava/lang/String;)V",
            &[JValue::Object(&array)],
        )?;
        Ok(())
    });
    if result.is_err() {
        // Don't leave a Java exception pending on this thread.
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}
