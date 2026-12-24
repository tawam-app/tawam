package app.tawam.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.os.BatteryManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.net.LinkProperties
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log

/**
 * Keeps the process, and with it the Rust core and its links to the desktops,
 * alive while a desktop is paired. It shows a quiet notification with the
 * links' state and feeds the core what only Android knows: network changes
 * and whether the screen is on.
 */
class TawamService : Service() {
    private lateinit var connectivity: ConnectivityManager
    private var multicastLock: WifiManager.MulticastLock? = null
    private var videoLock: WifiManager.WifiLock? = null

    private val networkCallback = object : ConnectivityManager.NetworkCallback() {
        // A new network (e.g. Wi-Fi after mobile data), or a new address on this one.
        override fun onAvailable(network: Network) = TawamCore.nudge()

        override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) =
            TawamCore.nudge()
    }

    private val screenReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            when (intent.action) {
                Intent.ACTION_SCREEN_ON -> TawamCore.setScreenOn(true)
                Intent.ACTION_SCREEN_OFF -> TawamCore.setScreenOn(false)
            }
        }
    }

    private val batteryReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
            val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, -1)
            if (level < 0 || scale <= 0) return
            val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
            TawamCore.batteryChanged(
                level * 100 / scale,
                status == BatteryManager.BATTERY_STATUS_CHARGING ||
                    status == BatteryManager.BATTERY_STATUS_FULL,
            )
        }
    }

    override fun onCreate() {
        super.onCreate()
        createChannel()
        // Go foreground first: Android requires it within seconds of the start.
        // Service types came in Android 10; older phones start it without one.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                NOTIFICATION_ID,
                buildNotification(),
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE,
            )
        } else {
            startForeground(NOTIFICATION_ID, buildNotification())
        }
        instance = this

        // Android drops multicast on Wi-Fi unless someone holds this; mDNS needs it.
        val wifi = applicationContext.getSystemService(WifiManager::class.java)
        multicastLock = wifi.createMulticastLock("tawam:mdns").apply {
            setReferenceCounted(false)
            acquire()
        }

        val power = getSystemService(PowerManager::class.java)
        TawamCore.setScreenOn(power.isInteractive)
        registerReceiver(
            screenReceiver,
            IntentFilter().apply {
                addAction(Intent.ACTION_SCREEN_ON)
                addAction(Intent.ACTION_SCREEN_OFF)
            },
        )
        // Sticky: registering delivers the current reading at once.
        registerReceiver(batteryReceiver, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        PhoneControls.start(this)

        connectivity = getSystemService(ConnectivityManager::class.java)
        connectivity.registerDefaultNetworkCallback(networkCallback)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Restarted by the system (null intent) after the process was killed: the
        // core restarts with the process; stop if the pairing is gone meanwhile.
        if (!TawamCore.isPaired()) stopSelf()
        return START_STICKY
    }

    override fun onDestroy() {
        instance = null
        connectivity.unregisterNetworkCallback(networkCallback)
        unregisterReceiver(screenReceiver)
        unregisterReceiver(batteryReceiver)
        PhoneControls.stop(this)
        multicastLock?.release()
        keepWifiAwake(false)
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    /**
     * While video is going out, Wi-Fi doesn't doze between frames: its power
     * saving would hold them up.
     */
    private fun keepWifiAwake(on: Boolean) {
        if (!on) {
            videoLock?.release()
            videoLock = null
        } else if (videoLock == null) {
            // Deprecated for a mode that only works with Tawam in front, which
            // it isn't while another app's screen is shown.
            @Suppress("DEPRECATION")
            videoLock = applicationContext.getSystemService(WifiManager::class.java)
                .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "tawam:video")
                .apply {
                    setReferenceCounted(false)
                    acquire()
                }
        }
    }

    private fun refreshNotification() {
        getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, buildNotification())
    }

    /** Foreground again with [type] (and the notification as it is now). */
    private fun foreground(type: Int) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(NOTIFICATION_ID, buildNotification(), type)
        } else {
            startForeground(NOTIFICATION_ID, buildNotification())
        }
    }

    private fun createChannel() {
        val channel = NotificationChannel(
            CHANNEL_ID,
            getString(R.string.connection_channel),
            NotificationManager.IMPORTANCE_MIN,
        ).apply {
            description = getString(R.string.connection_channel_description)
            setShowBadge(false)
        }
        getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
    }

    private fun buildNotification(): Notification {
        // With both running, the camera's desktop may be another one.
        val cameraLine = PhoneCamera.desktopName.takeIf { PhoneCamera.isRunning && ScreenMirror.isRunning }
            ?.let { getString(R.string.camera_running, it) }
        val text = when {
            ScreenMirror.isControlled -> getString(R.string.mirror_controlled, ScreenMirror.desktopName)
            ScreenMirror.isRunning -> getString(R.string.mirror_running, ScreenMirror.desktopName)
            PhoneCamera.isRunning -> getString(R.string.camera_running, PhoneCamera.desktopName)
            else -> linkText(LinkSummary.of(desktops))
        }
        val stopMirror = PendingIntent.getBroadcast(
            this,
            2,
            Intent(this, ScreenMirror.StopReceiver::class.java),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val stopCamera = PendingIntent.getBroadcast(
            this,
            4,
            Intent(this, PhoneCamera.StopReceiver::class.java),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val brighten = PendingIntent.getBroadcast(
            this,
            3,
            Intent(this, ControlService.BrightenReceiver::class.java),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val open = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val sendClipboard = PendingIntent.getActivity(
            this,
            1,
            SendClipboardActivity.readClipboard(this),
            PendingIntent.FLAG_IMMUTABLE,
        )
        return Notification.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_tawam)
            .setContentTitle(text)
            .setContentText(cameraLine)
            .standalone("status")
            .setContentIntent(open)
            .apply {
                if (ScreenMirror.isRunning && ControlService.isDimmed) {
                    addAction(
                        Notification.Action.Builder(null, getString(R.string.control_brighten), brighten)
                            .build(),
                    )
                }
                if (ScreenMirror.isRunning) {
                    addAction(
                        Notification.Action.Builder(null, getString(R.string.mirror_stop), stopMirror)
                            .build(),
                    )
                }
                if (PhoneCamera.isRunning) {
                    addAction(
                        Notification.Action.Builder(null, getString(R.string.camera_stop), stopCamera)
                            .build(),
                    )
                }
                if (!ScreenMirror.isRunning && !PhoneCamera.isRunning && desktops.any { it.connected }) {
                    addAction(
                        Notification.Action.Builder(
                            null,
                            getString(R.string.send_clipboard),
                            sendClipboard,
                        ).build(),
                    )
                }
            }
            .setOngoing(true)
            .setShowWhen(false)
            .setCategory(Notification.CATEGORY_SERVICE)
            .apply {
                // Android 12+; without the check, Android 10-11 crash here too.
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
                }
            }
            .build()
    }

    private fun linkText(summary: LinkSummary): String = when (summary) {
        LinkSummary.Starting -> getString(R.string.status_starting)
        is LinkSummary.Connected -> getString(R.string.status_connected, name(summary.desktop))
        is LinkSummary.SomeConnected -> resources.getQuantityString(
            R.plurals.status_connected_count,
            summary.paired,
            summary.connected,
            summary.paired,
        )
        is LinkSummary.Searching -> getString(R.string.status_searching, name(summary.desktop))
        LinkSummary.SearchingSeveral -> getString(R.string.status_searching_several)
        // Tapping opens the app, which offers to forget the desktop.
        is LinkSummary.Refused -> getString(R.string.status_refused, name(summary.desktop))
        is LinkSummary.AllRefused ->
            resources.getQuantityString(R.plurals.status_refused_count, summary.paired, summary.paired)
    }

    private fun name(desktop: Desktop): String = desktop.name.ifEmpty { getString(R.string.your_desktop) }

    companion object {
        private const val TAG = "TawamService"
        private const val CHANNEL_ID = "connection"
        private const val NOTIFICATION_ID = 1

        // Main thread only: the running service, and the core's last state.
        private var instance: TawamService? = null
        private var desktops = emptyList<Desktop>()

        fun start(context: Context) {
            try {
                context.startForegroundService(Intent(context, TawamService::class.java))
            } catch (e: IllegalStateException) {
                // Android 12+ refuses a foreground-service start from the background
                // (ForegroundServiceStartNotAllowedException). The next app launch,
                // boot or update starts it instead.
                Log.w(TAG, "can't start the service now", e)
            }
        }

        // What the service is foreground for besides the connection (main thread).
        private var mirroring = false
        private var mirrorSound = false
        private var camera = false

        /**
         * Screen mirroring is starting: the service becomes a mediaProjection one
         * too, as Android 10+ requires, and with [sound] a microphone one, which
         * Android 11+ requires of what records in the background (main thread).
         * False if it isn't running.
         */
        fun startMirroring(sound: Boolean): Boolean {
            mirrorSound = sound
            if (media(mirroring = true, camera = camera)) return true
            // The picture goes on without the sound.
            mirrorSound = false
            return sound && media(mirroring = true, camera = camera)
        }

        /**
         * The camera is starting: the service becomes a camera one too, as Android
         * 11+ requires, while Tawam is in front (main thread). False if it isn't
         * running.
         */
        fun startCamera(): Boolean = media(mirroring = mirroring, camera = true)

        /** Screen mirroring ended (main thread). */
        fun stopMirroring() {
            mirrorSound = false
            media(mirroring = false, camera = camera)
        }

        /** The camera ended (main thread). */
        fun stopCamera() {
            media(mirroring = mirroring, camera = false)
        }

        /** Foreground for the connection and what else runs. False if it can't be. */
        private fun media(mirroring: Boolean, camera: Boolean): Boolean {
            val service = instance ?: return false
            var type = 0
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                type = ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
                if (mirroring) type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
                if (mirroring && mirrorSound && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
                }
                if (camera) type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
            }
            return try {
                service.foreground(type)
                this.mirroring = mirroring
                this.camera = camera
                service.keepWifiAwake(mirroring || camera)
                true
            } catch (e: RuntimeException) {
                // SecurityException: Android didn't accept the type.
                Log.w(TAG, "can't go foreground for mirroring or the camera", e)
                false
            }
        }

        /** Shows the notification as it is now (main thread). */
        fun refresh() {
            instance?.refreshNotification()
        }

        /** Core state changed (main thread): run the service exactly while paired. */
        fun onCoreState(context: Context, desktops: List<Desktop>) {
            val changed = desktops != this.desktops
            this.desktops = desktops
            val service = instance
            when {
                desktops.isEmpty() -> service?.stopSelf()
                service == null -> start(context)
                changed -> service.refreshNotification()
            }
        }
    }
}
