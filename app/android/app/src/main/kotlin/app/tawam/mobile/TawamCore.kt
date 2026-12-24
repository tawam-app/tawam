package app.tawam.mobile

import android.content.Context
import android.os.Build
import android.provider.Settings
import android.util.Log

/**
 * The Rust core (libtawam_bridge.so), as Kotlin sees it. It's a process-wide
 * singleton: the Flutter UI reaches the same instance through
 * flutter_rust_bridge. None of these calls block.
 */
object TawamCore {
    const val LINK_IDLE = 0
    const val LINK_SEARCHING = 1
    const val LINK_CONNECTED = 2
    /** Still paired, but the desktop didn't accept this phone (phone_core's LinkState::Refused). */
    const val LINK_REFUSED = 3

    // sendClipboard results (phone_core::ClipboardSend).
    const val CLIPBOARD_SENT = 0
    const val CLIPBOARD_QUEUED = 1
    const val CLIPBOARD_SKIPPED = 2
    const val CLIPBOARD_OFF = 3
    const val CLIPBOARD_NOT_PAIRED = 4

    /** Largest clipboard image synced (core/src/clipboard.rs). */
    const val MAX_IMAGE = 32 * 1024 * 1024
    val IMAGE_MIMES = setOf("image/png", "image/jpeg", "image/webp", "image/gif")

    // Listener.onNotificationCommand kinds.
    const val NOTIFY_DISMISS = 0
    const val NOTIFY_ACTION = 1
    const val NOTIFY_REPLY = 2
    /** Set Do Not Disturb: `text` is "on" or "off". */
    const val NOTIFY_DND = 3

    // Listener.onMirror commands.
    const val MIRROR_ASK = 0
    const val MIRROR_STOP = 1

    // mirrorSoundState (MediaSound).
    const val SOUND_OFF = 1
    const val SOUND_NOT_ALLOWED = 2
    const val SOUND_UNSUPPORTED = 3
    const val SOUND_FAILED = 4
    const val SOUND_ON = 5

    // Listener.onCamera commands.
    const val CAMERA_ASK = 0
    const val CAMERA_STOP = 1
    const val CAMERA_SWITCH = 2

    // Cameras (CameraFacing): the phone's choice, back, front.
    const val FACING_ANY = 0
    const val FACING_BACK = 1
    const val FACING_FRONT = 2

    /** A paired desktop; [id] is its full device ID. */
    class Desktop(val id: String, val name: String, val connected: Boolean)

    /** Called from a Rust thread, not on the main thread. */
    interface Listener {
        /** On every state change; speaks of the first paired desktop. */
        fun onState(link: Int, desktopName: String?)

        /** The desktop sent its clipboard; put it on the phone's. */
        fun onClipboard(text: String)

        /** The desktop copied an image ([mime] is image/png, jpeg, webp or gif). */
        fun onClipboardImage(mime: String, bytes: ByteArray)

        /**
         * The desktop's user did something with a notification: one of NOTIFY_*.
         * [actionId] is empty for a dismissal, [text] for anything but a reply.
         */
        fun onNotificationCommand(kind: Int, key: String, actionId: String, text: String)

        /**
         * A file transfer started, moved on or ended. [state] is "active", "done",
         * "cancelled", "refused" or "failed"; [detail] says why it stopped, if it did.
         */
        fun onTransfer(
            id: String,
            incoming: Boolean,
            state: String,
            name: String,
            files: Int,
            done: Long,
            total: Long,
            detail: String,
            desktopId: String,
            desktopName: String,
        )

        /**
         * A received file is in, checked, at [path] in the app's private folder:
         * move it to Downloads as [name] ("Album/1.jpg" keeps its folder).
         */
        fun onFileSaved(id: String, path: String, name: String, desktopId: String, desktopName: String)

        /** The desktop sent a link (http, https or mailto) or a number to call (tel) to show. */
        fun onLink(url: String, desktopId: String, desktopName: String)

        /**
         * Screen mirroring: [command] MIRROR_ASK (ask the user, then start, encoding
         * at most [maxSize] pixels on the longer side) or MIRROR_STOP.
         */
        fun onMirror(command: Int, desktopName: String, maxSize: Int, desktopId: String)

        /**
         * The phone as a webcam: [command] CAMERA_ASK (ask the user, then start
         * camera [facing], FACING_*, encoding at most [maxSize] pixels on the
         * longer side), CAMERA_SWITCH (to camera [facing]) or CAMERA_STOP.
         */
        fun onCamera(command: Int, desktopName: String, maxSize: Int, facing: Int, desktopId: String)

        /**
         * Input from the desktop's mirror window (ControlService.KIND_*): a pointer
         * ([code] down 1, move 2, up 3, cancel 4) at ([x], [y]), fractions of the
         * screen; a scroll by ([dx], [dy]) wheel notches; a button or key ([code]);
         * [text] to type; or dim ([code] 1) or brighten (0) the backlight.
         */
        fun onMirrorInput(kind: Int, code: Int, x: Float, y: Float, dx: Float, dy: Float, text: String)

        /** The desktop's user pressed a button on one of the phone's players (PhoneMedia.ACTION_*). */
        fun onMediaCommand(playerId: String, action: Int, positionMs: Long)

        /** The desktop's user set one of the phone's controls (PhoneControls.KIND_*). */
        fun onPhoneControl(kind: Int, value: Int)

        /**
         * What the desktop plays, for its media notification; [app] null when
         * there's nothing. [flags] are PhoneMedia's; [art] a JPEG or PNG, or null.
         */
        fun onDesktopMedia(
            app: String?,
            title: String,
            artist: String,
            album: String,
            durationMs: Long,
            positionMs: Long,
            flags: Int,
            art: ByteArray?,
        )
    }

    init {
        System.loadLibrary("tawam_bridge")
    }

    /** Why the core didn't start (say the Android Keystore failed), or null. Shown on the home screen. */
    @Volatile
    var startError: String? = null
        private set

    /** Starts the core, or does nothing if it's running. False if it couldn't start. */
    fun start(context: Context): Boolean {
        val error = nativeStart(context.filesDir.absolutePath, deviceName(context), DeviceKey())
        if (error != null) Log.e(TAG, "core didn't start: $error")
        startError = error
        return error == null
    }

    @JvmStatic external fun isPaired(): Boolean

    /** Clipboard sending is on and a desktop is paired: worth reading the clipboard on focus. */
    @JvmStatic external fun clipboardWanted(): Boolean

    /** The network changed: retry now rather than after the backoff. */
    @JvmStatic external fun nudge()

    /** Screen on: fast heartbeat. Off: slow, battery-friendly one. */
    @JvmStatic external fun setScreenOn(on: Boolean)

    /**
     * The phone's clipboard holds [text]: send it to the desktop. [explicit] when
     * the user asked (share sheet, tile), which sends even a repeat. One of CLIPBOARD_*.
     */
    @JvmStatic external fun sendClipboard(text: String, explicit: Boolean): Int

    /** Like [sendClipboard], for an image (image/png, jpeg, webp or gif, at most [MAX_IMAGE] bytes). */
    @JvmStatic external fun sendClipboardImage(mime: String, bytes: ByteArray, explicit: Boolean): Int

    /**
     * The user shared [text]: if it's a web link the desktop opens it. 0 sent,
     * 1 queued, 2 not a link (send it as text), 3 not paired, 4 failed.
     */
    @JvmStatic external fun sendLink(desktopId: String, text: String): Int

    /**
     * A notification was posted or updated. [actionIds] and [actionTitles] are
     * the buttons (besides the reply); [replyActionId] is null if it can't be
     * replied to; [icon] is the app's icon as PNG.
     */
    @JvmStatic external fun postNotification(
        key: String,
        packageName: String,
        appName: String,
        title: String,
        text: String,
        postedAtMs: Long,
        actionIds: Array<String>,
        actionTitles: Array<String>,
        replyActionId: String?,
        silent: Boolean,
        icon: ByteArray?,
    )

    /**
     * Whether the desktop's command ([kind] one of NOTIFY_DISMISS, NOTIFY_ACTION,
     * NOTIFY_REPLY, through [actionId]) may be carried out on a notification on
     * the phone now, given as [postNotification] would get it: only if it would
     * be sent (and not hidden for a code), through a button or reply it would
     * be sent with.
     */
    @JvmStatic external fun notificationCommandAllowed(
        kind: Int,
        actionId: String,
        key: String,
        packageName: String,
        title: String,
        text: String,
        actionIds: Array<String>,
        actionTitles: Array<String>,
        replyActionId: String?,
    ): Boolean

    /** A notification left the phone. */
    @JvmStatic external fun removeNotification(key: String)

    /** Do Not Disturb as read now (listener connected, or it changed). */
    @JvmStatic external fun dndChanged(on: Boolean)

    /** Android didn't set Do Not Disturb to [on] as the desktop asked. */
    @JvmStatic external fun dndNotApplied(on: Boolean)

    /** The battery as read now (service start, and each change). */
    @JvmStatic external fun batteryChanged(percent: Int, charging: Boolean)

    /** The controls as read now; [brightness] -1 while Tawam can't set it. */
    @JvmStatic external fun phoneControlsChanged(
        ringer: Int,
        mediaVolume: Int,
        torchAvailable: Boolean,
        torch: Boolean,
        brightness: Int,
        ringing: Boolean,
    )

    /**
     * Sends files to the desktop: [names], [sizes] and [fds] are parallel, and the
     * fds (open, seekable, detached) now belong to the core. Returns how many
     * transfers that made, or -1 (not paired, bad input).
     */
    @JvmStatic external fun sendFiles(desktopId: String, names: Array<String>, sizes: LongArray, fds: IntArray): Int

    @JvmStatic external fun cancelTransfer(id: String)

    /**
     * Screen capture started at [width] × [height] for the session the desktop
     * asked for. False if it's over already: stop capturing.
     */
    @JvmStatic external fun mirrorStarted(width: Int, height: Int): Boolean

    /**
     * One output buffer of the screen encoder ([buffer] is direct), with its
     * MediaCodec.BufferInfo values. 0 go on, 1 request a keyframe, 2 stop, 3
     * fewer frames a second; plus 256 times a percentage of the full bitrate to
     * change to, or 0.
     */
    @JvmStatic external fun mirrorFrame(
        buffer: java.nio.ByteBuffer,
        offset: Int,
        size: Int,
        ptsUs: Long,
        flags: Int,
        width: Int,
        height: Int,
    ): Int

    /** Capture stopped on the phone: ScreenMirror.STOP_*. */
    @JvmStatic external fun mirrorStopped(reason: Int)

    /** Whether to capture what's playing along with the screen (the setting). */
    @JvmStatic external fun mirrorSoundWanted(): Boolean

    /**
     * Whether the sound is coming (SOUND_*); the desktop is told. With SOUND_ON,
     * opens its stream. False if the session is over: stop capturing.
     */
    @JvmStatic external fun mirrorSoundState(state: Int): Boolean

    /**
     * One output buffer of the sound's encoder ([buffer] is direct), with its
     * MediaCodec.BufferInfo values. 0 go on, 2 stop.
     */
    @JvmStatic external fun mirrorSoundFrame(
        buffer: java.nio.ByteBuffer,
        offset: Int,
        size: Int,
        ptsUs: Long,
        flags: Int,
    ): Int

    /**
     * The camera sends at [width] × [height] for the session the desktop asked
     * for. False if it's over already: stop the camera.
     */
    @JvmStatic external fun cameraStarted(width: Int, height: Int): Boolean

    /**
     * The camera sending ([facing], FACING_*), whether there's another, and the
     * degrees to turn its picture clockwise so it's upright.
     */
    @JvmStatic external fun cameraInfo(facing: Int, canSwitch: Boolean, rotation: Int)

    /** One output buffer of the camera's encoder, as [mirrorFrame]. */
    @JvmStatic external fun cameraFrame(
        buffer: java.nio.ByteBuffer,
        offset: Int,
        size: Int,
        ptsUs: Long,
        flags: Int,
        width: Int,
        height: Int,
    ): Int

    /** The camera stopped on the phone: ScreenMirror.STOP_*. */
    @JvmStatic external fun cameraStopped(reason: Int)

    /** Ringing (1), in a call (2) or neither (0): the desktop pauses its music. */
    @JvmStatic external fun callState(phase: Int)

    /**
     * The phone's media sessions now, as parallel arrays: PhoneMedia's [flags],
     * and each cover as a JPEG or null.
     */
    @JvmStatic external fun mediaPlayers(
        ids: Array<String>,
        apps: Array<String>,
        titles: Array<String>,
        artists: Array<String>,
        albums: Array<String>,
        durations: LongArray,
        positions: LongArray,
        flags: IntArray,
        arts: Array<ByteArray?>,
    )

    /** A button on the desktop's media notification: PhoneMedia.ACTION_*. */
    @JvmStatic external fun desktopMediaCommand(action: Int, positionMs: Long)

    /** Tawam's accessibility service (screen control) started or stopped. */
    @JvmStatic external fun controlServiceChanged(running: Boolean)

    /** The backlight is at its lowest for the desktop ([dimmed]), or back. */
    @JvmStatic external fun controlDimmed(dimmed: Boolean)

    /** The paired desktops, in the order they were paired. */
    fun pairedDesktops(): List<Desktop> =
        desktops().toList().chunked(3) { (id, name, connected) -> Desktop(id, name, connected == "1") }

    /** ID, name and "1" if connected, for each paired desktop in turn. */
    @JvmStatic private external fun desktops(): Array<String>

    /** Replaces the listener; it's called with the current state right away. Null removes it. */
    @JvmStatic external fun setListener(listener: Listener?)

    @JvmStatic private external fun nativeStart(dataDir: String, deviceName: String, deviceKey: DeviceKey): String?

    private fun deviceName(context: Context): String =
        Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)
            ?.takeIf { it.isNotBlank() }
            ?: Build.MODEL

    private const val TAG = "TawamCore"
}
