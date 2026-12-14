package app.tawam.mobile

import android.Manifest
import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.DisplayMetrics
import android.util.Log
import android.view.Display

/**
 * Screen mirroring (docs/mirroring.md). The desktop asks; a notification asks
 * the user, whose tap opens Android's own consent screen ([MirrorActivity]).
 * Then the screen goes through a virtual display into a hardware H.264
 * encoder, and each encoded buffer to the core (TawamCore.mirrorFrame), which
 * sends it on; what's playing goes the same way ([SoundCapture]). Everything
 * here runs on the main thread except the encoders' output loops.
 */
object ScreenMirror {
    private const val TAG = "ScreenMirror"
    private const val CHANNEL = "mirror"
    private const val ASK_ID = 4000

    // TawamCore.mirrorStopped reasons (MediaStopReason).
    const val STOP_USER = 1
    const val STOP_DENIED = 2
    const val STOP_FAILED = 4

    /** Frames a second, when the phone's screen shows more than [FPS]. */
    private const val FAST_FPS = 120
    private const val FPS = 60
    /**
     * Bits per second per pixel per frame: about 10 Mb/s at 1920×864, 60 fps.
     * Twice the frames change half as much each, so they get 15, not 20. It's
     * the most: the desktop's reports bring it down to what the network takes.
     */
    private const val BITS_PER_PIXEL = 0.1
    private const val FAST_BITS_PER_PIXEL = 0.075

    private val main = Handler(Looper.getMainLooper())

    // Main thread only.
    private var maxSize = 1920
    private var desktop = ""
    private var projection: MediaProjection? = null
    private var display: VirtualDisplay? = null
    private var encoder: VideoEncoder? = null
    private var sound: SoundCapture? = null
    /** The most frames a second this session: fewer once the desktop can't keep up. */
    private var mostFps = FAST_FPS
    private var displayListener: DisplayManager.DisplayListener? = null

    /** Whether the screen is being sent now (main thread). */
    val isRunning: Boolean get() = projection != null

    /** The desktop to show the screen on, while running (main thread). */
    val desktopName: String get() = desktop

    /** The desktop has sent input this session (main thread). */
    var isControlled = false
        private set

    /** Input came from the desktop (main thread): say so in the notification. */
    fun controlled() {
        if (isControlled) return
        isControlled = true
        TawamService.refresh()
    }

    /** The desktop asks to show the screen (TawamCore.Listener.onMirror). */
    fun onAsk(context: Context, desktopName: String, maxSize: Int) {
        this.maxSize = maxSize
        this.desktop = desktopName.ifEmpty { context.getString(R.string.your_desktop) }
        mostFps = FAST_FPS
        if (projection != null) {
            // Already sending: the new session takes over the same capture.
            if (restartEncoder(context, percent = 100)) restartSound(context)
            return
        }
        makeChannel(context)
        val consent = PendingIntent.getActivity(
            context, ASK_ID,
            Intent(context, MirrorActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val decline = PendingIntent.getBroadcast(
            context, ASK_ID,
            Intent(context, DeclineReceiver::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = Notification.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_tawam)
            .setContentTitle(context.getString(R.string.mirror_ask, desktop))
            .setContentText(context.getString(R.string.mirror_ask_text))
            .setContentIntent(consent)
            .addAction(Notification.Action.Builder(null, context.getString(R.string.mirror_start), consent).build())
            .addAction(Notification.Action.Builder(null, context.getString(R.string.mirror_decline), decline).build())
            .setDeleteIntent(decline)
            .setAutoCancel(true)
            .setCategory(Notification.CATEGORY_CALL)
            .standalone("mirror")
            .build()
        context.getSystemService(NotificationManager::class.java).notify(ASK_ID, notification)
    }

    /** The core says stop (the desktop stopped, or the connection dropped). */
    fun onStop(context: Context) {
        cancelAsk(context)
        stop(context, null)
    }

    /** The user allowed it: [resultCode] and [data] from the consent screen. */
    fun begin(context: Context, resultCode: Int, data: Intent) {
        cancelAsk(context)
        // Android 10+ wants a foreground service of type mediaProjection running
        // before the projection is made (Android 14 enforces it). Capturing
        // sound in the background also takes the microphone type.
        if (!TawamService.startMirroring(sound = soundAllowed(context))) {
            Log.w(TAG, "the service isn't running")
            TawamCore.mirrorStopped(STOP_FAILED)
            return
        }
        val manager = context.getSystemService(MediaProjectionManager::class.java)
        val projection = try {
            manager.getMediaProjection(resultCode, data)
        } catch (e: RuntimeException) {
            Log.w(TAG, "no projection", e)
            null
        }
        if (projection == null) {
            TawamService.stopMirroring()
            TawamCore.mirrorStopped(STOP_FAILED)
            return
        }
        this.projection = projection
        // Android 14 requires a callback before the virtual display.
        projection.registerCallback(object : MediaProjection.Callback() {
            // The user stopped it from Android's own UI (status bar chip, lock).
            override fun onStop() {
                if (this@ScreenMirror.projection === projection) stop(context, STOP_USER)
            }
        }, main)
        if (!restartEncoder(context)) return
        restartSound(context)
        watchRotation(context)
        // "Showing your screen", with Stop.
        TawamService.refresh()
    }

    /** The user declined, or the consent screen failed. */
    fun declined(context: Context) {
        cancelAsk(context)
        TawamCore.mirrorStopped(STOP_DENIED)
    }

    /**
     * Stops capturing. [reason] (one of STOP_*) tells the core it stopped here;
     * null when the core asked for it.
     */
    fun stop(context: Context, reason: Int?) {
        val projection = projection ?: return
        this.projection = null
        displayListener?.let {
            context.getSystemService(DisplayManager::class.java).unregisterDisplayListener(it)
        }
        displayListener = null
        releaseSound()
        encoder?.release()
        encoder = null
        display?.release()
        display = null
        projection.stop()
        isControlled = false
        ControlService.onMirrorStopped()
        TawamService.stopMirroring()
        if (reason != null) TawamCore.mirrorStopped(reason)
    }

    /** The frames a second to send a picture of this size at. */
    private fun fps(context: Context, width: Int, height: Int): Int {
        val screen = context.getSystemService(DisplayManager::class.java)
            .getDisplay(Display.DEFAULT_DISPLAY).supportedModes.maxOf { it.refreshRate }
        val most = minOf(Math.round(screen), mostFps)
        return if (most > FPS && VideoEncoder.canEncode(width, height, most)) most else FPS
    }

    /**
     * A new encoder at the screen's current size, feeding the virtual display,
     * at [percent] of the full bitrate (as the one before, if not said).
     */
    private fun restartEncoder(context: Context, percent: Int = encoder?.percent ?: 100): Boolean {
        val projection = projection ?: return false
        val metrics = screenMetrics(context)
        val (width, height) = fit(metrics.widthPixels, metrics.heightPixels, maxSize)
        // Many phones have one hardware encoder: the old one goes before the
        // new one is made (the virtual display keeps going without a surface).
        display?.surface = null
        encoder?.release()
        encoder = null
        val new = try {
            encoderAt(fps(context, width, height), width, height, percent)
        } catch (e: Exception) {
            Log.w(TAG, "no encoder for ${width}x$height", e)
            stop(context, STOP_FAILED)
            return false
        }
        val display = display
        if (display == null) {
            this.display = projection.createVirtualDisplay(
                "Tawam", width, height, metrics.densityDpi,
                DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, new.surface, null, null,
            )
        } else {
            display.resize(width, height, metrics.densityDpi)
            display.surface = new.surface
        }
        encoder = new
        if (!TawamCore.mirrorStarted(width, height)) {
            // The session ended meanwhile.
            stop(context, null)
            return false
        }
        val slower = {
            if (encoder === new && new.fps > FPS) {
                mostFps = FPS
                restartEncoder(context)
            }
        }
        new.start(main, slower) { stop(context, null) }
        return true
    }

    private fun encoderAt(fps: Int, width: Int, height: Int, percent: Int): VideoEncoder {
        val bits = if (fps > FPS) FAST_BITS_PER_PIXEL else BITS_PER_PIXEL
        return try {
            VideoEncoder(width, height, fps, bits, "tawam-mirror", percent, TawamCore::mirrorFrame)
        } catch (e: Exception) {
            if (fps <= FPS) throw e
            // It said it could.
            Log.w(TAG, "no encoder at $fps frames a second", e)
            encoderAt(FPS, width, height, percent)
        }
    }

    /** Whether Android lets Tawam capture sound, and the user wants it sent. */
    private fun soundAllowed(context: Context): Boolean =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && TawamCore.mirrorSoundWanted() &&
            context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
            PackageManager.PERMISSION_GRANTED

    /** Captures what's playing for the session, or tells the desktop why not. */
    private fun restartSound(context: Context) {
        val projection = projection ?: return
        releaseSound()
        if (!TawamCore.mirrorSoundWanted()) {
            TawamCore.mirrorSoundState(TawamCore.SOUND_OFF)
            return
        }
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            TawamCore.mirrorSoundState(TawamCore.SOUND_UNSUPPORTED)
            return
        }
        if (!soundAllowed(context)) {
            TawamCore.mirrorSoundState(TawamCore.SOUND_NOT_ALLOWED)
            return
        }
        val new = try {
            SoundCapture(projection)
        } catch (e: Exception) {
            Log.w(TAG, "no sound", e)
            TawamCore.mirrorSoundState(TawamCore.SOUND_FAILED)
            return
        }
        if (TawamCore.mirrorSoundState(TawamCore.SOUND_ON)) {
            new.start()
            sound = new
        } else {
            new.release()
        }
    }

    private fun releaseSound() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) sound?.release()
        sound = null
    }

    /** The phone turned: encode at the new shape. */
    private fun watchRotation(context: Context) {
        val displays = context.getSystemService(DisplayManager::class.java)
        var last = screenMetrics(context).let { it.widthPixels > it.heightPixels }
        val listener = object : DisplayManager.DisplayListener {
            override fun onDisplayChanged(displayId: Int) {
                if (displayId != Display.DEFAULT_DISPLAY || projection == null) return
                val landscape = screenMetrics(context).let { it.widthPixels > it.heightPixels }
                if (landscape != last) {
                    last = landscape
                    restartEncoder(context)
                }
            }

            override fun onDisplayAdded(displayId: Int) {}
            override fun onDisplayRemoved(displayId: Int) {}
        }
        displays.registerDisplayListener(listener, main)
        displayListener = listener
    }

    /** The screen's real size (rotated as it is now) and density. */
    @Suppress("DEPRECATION")
    private fun screenMetrics(context: Context): DisplayMetrics {
        val metrics = DisplayMetrics()
        context.getSystemService(DisplayManager::class.java)
            .getDisplay(Display.DEFAULT_DISPLAY)
            .getRealMetrics(metrics)
        return metrics
    }

    /** As core/src/media.rs `fit`: longer side at most [maxSize], multiples of 8. */
    private fun fit(width: Int, height: Int, maxSize: Int): Pair<Int, Int> {
        val longer = maxOf(width, height)
        val scale = if (maxSize in 1 until longer) maxSize.toDouble() / longer else 1.0
        val w = Math.round(width * scale).toInt() / 8 * 8
        val h = Math.round(height * scale).toInt() / 8 * 8
        return Pair(maxOf(w, 8), maxOf(h, 8))
    }

    private fun cancelAsk(context: Context) =
        context.getSystemService(NotificationManager::class.java).cancel(ASK_ID)

    private fun makeChannel(context: Context) {
        context.getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(
                CHANNEL,
                context.getString(R.string.mirror_channel),
                NotificationManager.IMPORTANCE_HIGH,
            ).apply { description = context.getString(R.string.mirror_channel_description) },
        )
    }

    /** "Not now" on the notification, or swiping it away. */
    class DeclineReceiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = declined(context)
    }

    /** "Stop" on the service's notification while mirroring. */
    class StopReceiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = stop(context, STOP_USER)
    }
}

/**
 * Android's "Start recording or casting?" screen, opened from the
 * notification; invisible itself.
 */
class MirrorActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (savedInstanceState != null) return
        val prefs = getSharedPreferences(PREFS, MODE_PRIVATE)
        val askSound = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && TawamCore.mirrorSoundWanted() &&
            Permissions.state(this, Manifest.permission.RECORD_AUDIO) == Permissions.ASK
        // The first time, and whenever Android is about to ask for sound:
        // what the desktop will see (and hear), before Android's screens.
        if (prefs.getBoolean(PREF_EXPLAINED, false) && !askSound) {
            askToCapture()
            return
        }
        val desktop = ScreenMirror.desktopName.ifEmpty { getString(R.string.your_desktop) }
        val text = buildString {
            append(getString(R.string.mirror_explain_text, desktop))
            if (askSound) append("\n\n").append(getString(R.string.mirror_explain_sound))
            append("\n\n").append(getString(R.string.mirror_explain_then))
        }
        Permissions.explain(
            this,
            getString(R.string.mirror_ask, desktop),
            text,
            getString(R.string.mirror_explain_go),
            onGo = {
                prefs.edit().putBoolean(PREF_EXPLAINED, true).apply()
                if (askSound) {
                    // Saying no only leaves the sound out.
                    Permissions.markAsked(this, Manifest.permission.RECORD_AUDIO)
                    requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), REQUEST_SOUND)
                } else {
                    askToCapture()
                }
            },
            onNo = {
                ScreenMirror.declined(this)
                finish()
            },
        )
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ) {
        if (requestCode == REQUEST_SOUND) askToCapture()
    }

    private fun askToCapture() {
        val manager = getSystemService(MediaProjectionManager::class.java)
        try {
            @Suppress("DEPRECATION")
            startActivityForResult(manager.createScreenCaptureIntent(), REQUEST)
        } catch (e: RuntimeException) {
            ScreenMirror.declined(this)
            finish()
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQUEST) {
            if (resultCode == RESULT_OK && data != null) {
                ScreenMirror.begin(applicationContext, resultCode, data)
            } else {
                ScreenMirror.declined(this)
            }
        }
        finish()
    }

    private companion object {
        const val REQUEST = 1
        const val REQUEST_SOUND = 2
        const val PREFS = "mirror"
        const val PREF_EXPLAINED = "explained"
    }
}
