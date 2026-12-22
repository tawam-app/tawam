package app.tawam.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.database.ContentObserver
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.media.AudioAttributes
import android.media.AudioManager
import android.media.MediaPlayer
import android.media.RingtoneManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.VibrationEffect
import android.os.Vibrator
import android.provider.Settings
import android.util.Log

/**
 * The phone's controls, from the desktop: ring it to find it, its ringer,
 * media volume, flashlight and brightness. Reads them and tells the core when
 * they change while the service runs. Main thread only.
 */
object PhoneControls {
    private const val TAG = "TawamControls"
    private const val CHANNEL = "find_phone"
    private const val NOTIFICATION_ID = 5100
    private const val RING_FOR_MS = 60_000L
    private const val BRIGHTNESS_MAX = 255

    // The alarm volume from before ringing, kept on disk until it's put back,
    // so the app being killed while ringing doesn't leave it at full.
    private const val PREFS = "phone_controls"
    private const val PREF_ALARM_BEFORE = "alarm_volume_before"

    // Listener.onPhoneControl kinds.
    private const val KIND_RING = 0
    private const val KIND_RINGER = 1
    private const val KIND_MEDIA_VOLUME = 2
    private const val KIND_TORCH = 3
    private const val KIND_BRIGHTNESS = 4

    // RingerMode in the protocol.
    private const val RINGER_NORMAL = 1
    private const val RINGER_VIBRATE = 2
    private const val RINGER_SILENT = 3

    private val main = Handler(Looper.getMainLooper())
    private var app: Context? = null

    private var torchCamera: String? = null
    private var torchAvailable = false
    private var torchOn = false

    private var player: MediaPlayer? = null
    private var alarmVolumeBefore: Int? = null

    private val stopRinging = Runnable { app?.let { stopRing(it) } }

    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = report(context)
    }

    private val brightnessObserver = object : ContentObserver(main) {
        override fun onChange(selfChange: Boolean) {
            app?.let { report(it) }
        }
    }

    private val torchCallback = object : CameraManager.TorchCallback() {
        override fun onTorchModeChanged(cameraId: String, enabled: Boolean) {
            if (cameraId != torchCamera) return
            torchAvailable = true
            torchOn = enabled
            app?.let { report(it) }
        }

        override fun onTorchModeUnavailable(cameraId: String) {
            if (cameraId != torchCamera) return
            torchAvailable = false
            torchOn = false
            app?.let { report(it) }
        }
    }

    /** The service started: watch the controls until [stop]. */
    fun start(context: Context) {
        val app = context.applicationContext
        this.app = app
        val filter = IntentFilter().apply {
            addAction(AudioManager.RINGER_MODE_CHANGED_ACTION)
            // Not in the SDK, but it's the only word of a volume change.
            addAction("android.media.VOLUME_CHANGED_ACTION")
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            app.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            app.registerReceiver(receiver, filter)
        }
        app.contentResolver.registerContentObserver(
            Settings.System.getUriFor(Settings.System.SCREEN_BRIGHTNESS),
            false,
            brightnessObserver,
        )
        val cameras = app.getSystemService(CameraManager::class.java)
        torchCamera = try {
            cameras.cameraIdList.firstOrNull {
                cameras.getCameraCharacteristics(it)
                    .get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
            }
        } catch (e: Exception) {
            Log.w(TAG, "can't list cameras", e)
            null
        }
        if (torchCamera != null) cameras.registerTorchCallback(torchCallback, main)
        putBackAlarmVolume(app)
        report(app)
    }

    /**
     * The app was killed while ringing, so [stopRing] never ran: the alarm
     * volume goes back to what it was, unless the user has changed it since,
     * and the ringing notification goes.
     */
    private fun putBackAlarmVolume(context: Context) {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        if (player != null || !prefs.contains(PREF_ALARM_BEFORE)) return
        val before = prefs.getInt(PREF_ALARM_BEFORE, 0)
        val audio = context.getSystemService(AudioManager::class.java)
        val max = audio.getStreamMaxVolume(AudioManager.STREAM_ALARM)
        if (audio.getStreamVolume(AudioManager.STREAM_ALARM) == max) {
            try {
                audio.setStreamVolume(AudioManager.STREAM_ALARM, before, 0)
                Log.i(TAG, "put the alarm volume back after ringing was cut off")
            } catch (e: SecurityException) {
                Log.w(TAG, "can't put the alarm volume back", e)
            }
        }
        prefs.edit().remove(PREF_ALARM_BEFORE).commit()
        context.getSystemService(NotificationManager::class.java).cancel(NOTIFICATION_ID)
    }

    fun stop(context: Context) {
        val app = context.applicationContext
        stopRing(app)
        app.unregisterReceiver(receiver)
        app.contentResolver.unregisterContentObserver(brightnessObserver)
        if (torchCamera != null) {
            app.getSystemService(CameraManager::class.java).unregisterTorchCallback(torchCallback)
        }
        this.app = null
    }

    fun onCommand(context: Context, kind: Int, value: Int) {
        try {
            when (kind) {
                KIND_RING -> if (value != 0) startRing(context) else stopRing(context)
                KIND_RINGER -> setRinger(context, value)
                KIND_MEDIA_VOLUME -> setMediaVolume(context, value)
                KIND_TORCH -> setTorch(context, value != 0)
                KIND_BRIGHTNESS -> setBrightness(context, value)
            }
        } catch (e: Exception) {
            // Android turning one down (Do Not Disturb access, say) is no crash.
            Log.w(TAG, "control $kind not applied", e)
        }
        report(context)
    }

    /** Tells the core how things are now. */
    fun report(context: Context) {
        val audio = context.getSystemService(AudioManager::class.java)
        val ringer = when (audio.ringerMode) {
            AudioManager.RINGER_MODE_SILENT -> RINGER_SILENT
            AudioManager.RINGER_MODE_VIBRATE -> RINGER_VIBRATE
            else -> RINGER_NORMAL
        }
        val max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
        TawamCore.phoneControlsChanged(
            ringer,
            audio.getStreamVolume(AudioManager.STREAM_MUSIC) * 100 / max,
            torchAvailable,
            torchOn,
            brightness(context),
            player != null,
        )
    }

    /** Brightness in percent, or -1 while Tawam may not set it. */
    private fun brightness(context: Context): Int {
        if (!Settings.System.canWrite(context)) return -1
        val raw = Settings.System.getInt(
            context.contentResolver,
            Settings.System.SCREEN_BRIGHTNESS,
            BRIGHTNESS_MAX,
        )
        return (raw * 100 / BRIGHTNESS_MAX).coerceIn(0, 100)
    }

    private fun setRinger(context: Context, value: Int) {
        context.getSystemService(AudioManager::class.java).ringerMode = when (value) {
            RINGER_SILENT -> AudioManager.RINGER_MODE_SILENT
            RINGER_VIBRATE -> AudioManager.RINGER_MODE_VIBRATE
            else -> AudioManager.RINGER_MODE_NORMAL
        }
    }

    private fun setMediaVolume(context: Context, percent: Int) {
        val audio = context.getSystemService(AudioManager::class.java)
        val max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
        audio.setStreamVolume(AudioManager.STREAM_MUSIC, (percent * max + 50) / 100, 0)
    }

    private fun setTorch(context: Context, on: Boolean) {
        val camera = torchCamera ?: return
        context.getSystemService(CameraManager::class.java).setTorchMode(camera, on)
    }

    private fun setBrightness(context: Context, percent: Int) {
        if (!Settings.System.canWrite(context)) return
        val resolver = context.contentResolver
        // On automatic, Android would put it straight back.
        Settings.System.putInt(
            resolver,
            Settings.System.SCREEN_BRIGHTNESS_MODE,
            Settings.System.SCREEN_BRIGHTNESS_MODE_MANUAL,
        )
        Settings.System.putInt(
            resolver,
            Settings.System.SCREEN_BRIGHTNESS,
            (percent * BRIGHTNESS_MAX / 100).coerceAtLeast(1),
        )
    }

    /**
     * Rings with the phone's ringtone at full alarm volume, which silent mode
     * and most Do Not Disturb settings let through, until stopped or
     * [RING_FOR_MS] is up.
     */
    private fun startRing(context: Context) {
        if (player != null) return
        val app = context.applicationContext
        val audio = app.getSystemService(AudioManager::class.java)
        // Before the volume goes up: with nothing to play, it stays as it is.
        val ringing = ringPlayer(app) ?: return
        try {
            val before = audio.getStreamVolume(AudioManager.STREAM_ALARM)
            // On disk before it's raised: if the app dies now, the next
            // start puts it back.
            app.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putInt(PREF_ALARM_BEFORE, before).commit()
            audio.setStreamVolume(
                AudioManager.STREAM_ALARM,
                audio.getStreamMaxVolume(AudioManager.STREAM_ALARM),
                0,
            )
            alarmVolumeBefore = before
        } catch (e: SecurityException) {
            Log.w(TAG, "can't raise the alarm volume", e)
        }
        player = ringing
        ringing.start()
        app.getSystemService(Vibrator::class.java)?.vibrate(
            VibrationEffect.createWaveform(longArrayOf(0, 800, 800), 0),
        )
        showNotification(app)
        main.postDelayed(stopRinging, RING_FOR_MS)
    }

    /**
     * Ready to loop the ringtone the user chose for calls, or if that can't
     * be played (it's set to "None", say) the alarm sound, then the
     * notification one: finding the phone needs something to hear.
     */
    private fun ringPlayer(app: Context): MediaPlayer? {
        val types = intArrayOf(
            RingtoneManager.TYPE_RINGTONE,
            RingtoneManager.TYPE_ALARM,
            RingtoneManager.TYPE_NOTIFICATION,
        )
        for (type in types) {
            val tone = RingtoneManager.getDefaultUri(type) ?: continue
            val ready = MediaPlayer()
            try {
                ready.setAudioAttributes(
                    AudioAttributes.Builder()
                        // Not USAGE_NOTIFICATION_RINGTONE: silent mode mutes that.
                        .setUsage(AudioAttributes.USAGE_ALARM)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                        .build(),
                )
                ready.setDataSource(app, tone)
                ready.isLooping = true
                ready.setOnErrorListener { _, _, _ ->
                    stopRing(app)
                    true
                }
                ready.prepare()
                return ready
            } catch (e: Exception) {
                Log.w(TAG, "can't play the default sound of type $type", e)
                ready.release()
            }
        }
        return null
    }

    private fun stopRing(context: Context) {
        val app = context.applicationContext
        main.removeCallbacks(stopRinging)
        val ringing = player ?: return
        player = null
        ringing.release()
        app.getSystemService(Vibrator::class.java)?.cancel()
        alarmVolumeBefore?.let {
            try {
                app.getSystemService(AudioManager::class.java)
                    .setStreamVolume(AudioManager.STREAM_ALARM, it, 0)
            } catch (e: SecurityException) {
                Log.w(TAG, "can't put the alarm volume back", e)
            }
        }
        alarmVolumeBefore = null
        app.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .remove(PREF_ALARM_BEFORE).commit()
        app.getSystemService(NotificationManager::class.java).cancel(NOTIFICATION_ID)
        report(app)
    }

    private fun showNotification(context: Context) {
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(
                CHANNEL,
                context.getString(R.string.find_phone_channel),
                NotificationManager.IMPORTANCE_HIGH,
            ).apply {
                description = context.getString(R.string.find_phone_channel_description)
                setSound(null, null)
                enableVibration(false)
            },
        )
        val stop = PendingIntent.getBroadcast(
            context,
            NOTIFICATION_ID,
            Intent(context, StopReceiver::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        manager.notify(
            NOTIFICATION_ID,
            Notification.Builder(context, CHANNEL)
                .setSmallIcon(R.drawable.ic_stat_tawam)
                .setContentTitle(context.getString(R.string.find_phone_title))
                .setContentText(context.getString(R.string.find_phone_text))
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setCategory(Notification.CATEGORY_ALARM)
                .setOngoing(true)
                // Stopping it from the shade or the lock screen, without unlocking.
                .setContentIntent(stop)
                .standalone(CHANNEL)
                .addAction(
                    Notification.Action.Builder(
                        android.graphics.drawable.Icon.createWithResource(
                            context,
                            R.drawable.ic_stat_tawam,
                        ),
                        context.getString(R.string.find_phone_stop),
                        stop,
                    ).build(),
                )
                .build(),
        )
    }

    /** The Stop button on the notification. */
    class StopReceiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = stopRing(context)
    }
}
