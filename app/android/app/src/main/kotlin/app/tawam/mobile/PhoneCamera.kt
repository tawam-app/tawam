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
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.MediaCodec
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.util.Log
import android.util.Range
import android.util.Size
import android.view.OrientationEventListener

/**
 * The phone as a webcam (docs/webcam.md). The desktop asks; a notification asks
 * the user, whose tap opens [CameraActivity] (which asks for the camera
 * permission if it must). Then a camera (Camera2) records into a hardware
 * H.264 encoder's input surface, and each encoded buffer goes to the core
 * (TawamCore.cameraFrame), as for screen mirroring. The picture is sent at the
 * sensor's angle; the desktop turns it upright by what [orientation] says.
 * State is on the main thread; the camera's callbacks come on a thread of
 * their own and post back.
 */
object PhoneCamera {
    private const val TAG = "PhoneCamera"
    private const val CHANNEL = "camera"
    private const val ASK_ID = 4100

    private const val FPS = 30
    /** About 2.8 Mb/s at 1280×720, 30 fps. */
    private const val BITS_PER_PIXEL = 0.1

    private val main = Handler(Looper.getMainLooper())

    // Main thread only.
    private var maxSize = 1280
    private var facing = TawamCore.FACING_ANY
    private var desktop = ""
    private var running = false
    private var thread: HandlerThread? = null
    private var device: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    private var encoder: VideoEncoder? = null
    private var orientation: OrientationEventListener? = null
    /** The phone's turn, clockwise degrees in steps of 90, last seen. */
    private var deviceDegrees = 0
    /** Bumped per camera opened, so callbacks from an old one are ignored. */
    private var generation = 0

    /** Whether the camera is being sent now (main thread). */
    val isRunning: Boolean get() = running

    /** The desktop the camera goes to, while running (main thread). */
    val desktopName: String get() = desktop

    /** The desktop asks for the camera (TawamCore.Listener.onCamera). */
    fun onAsk(context: Context, desktopName: String, maxSize: Int, facing: Int) {
        this.maxSize = maxSize
        this.facing = facing
        this.desktop = desktopName.ifEmpty { context.getString(R.string.your_desktop) }
        if (running) {
            // Already sending: the new session takes over.
            open(context)
            return
        }
        makeChannel(context)
        val consent = PendingIntent.getActivity(
            context, ASK_ID,
            Intent(context, CameraActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val decline = PendingIntent.getBroadcast(
            context, ASK_ID,
            Intent(context, DeclineReceiver::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = Notification.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_tawam)
            .setContentTitle(context.getString(R.string.camera_ask, desktop))
            .setContentText(context.getString(R.string.camera_ask_text))
            .setContentIntent(consent)
            .addAction(Notification.Action.Builder(null, context.getString(R.string.camera_start), consent).build())
            .addAction(Notification.Action.Builder(null, context.getString(R.string.camera_decline), decline).build())
            .setDeleteIntent(decline)
            .setAutoCancel(true)
            .setCategory(Notification.CATEGORY_CALL)
            .standalone("camera")
            .build()
        context.getSystemService(NotificationManager::class.java).notify(ASK_ID, notification)
    }

    /** The core says stop (the desktop stopped, or the connection dropped). */
    fun onStop(context: Context) {
        cancelAsk(context)
        stop(context, null)
    }

    /** The desktop wants the other camera. */
    fun switchTo(context: Context, facing: Int) {
        if (!running || facing == this.facing) return
        this.facing = facing
        open(context)
    }

    /**
     * The user allowed it, with the camera permission granted; called from
     * [CameraActivity] while it's in front, as Android 11+ wants for a
     * foreground service that uses the camera.
     */
    fun begin(context: Context) {
        cancelAsk(context)
        if (!TawamService.startCamera()) {
            Log.w(TAG, "the service isn't running")
            TawamCore.cameraStopped(ScreenMirror.STOP_FAILED)
            return
        }
        running = true
        thread = HandlerThread("tawam-camera").apply { start() }
        watchOrientation(context)
        open(context)
        // "Your camera is on", with Stop camera.
        TawamService.refresh()
    }

    /** The user declined, or didn't give the camera permission. */
    fun declined(context: Context) {
        cancelAsk(context)
        TawamCore.cameraStopped(ScreenMirror.STOP_DENIED)
    }

    /**
     * Stops the camera. [reason] (ScreenMirror.STOP_*) tells the core it stopped
     * here; null when the core asked for it.
     */
    fun stop(context: Context, reason: Int?) {
        if (!running) return
        running = false
        close()
        orientation?.disable()
        orientation = null
        thread?.quitSafely()
        thread = null
        TawamService.stopCamera()
        if (reason != null) TawamCore.cameraStopped(reason)
    }

    private fun close() {
        generation++
        try {
            session?.close()
        } catch (_: RuntimeException) {
        }
        session = null
        device?.close()
        device = null
        encoder?.release()
        encoder = null
    }

    /** Opens camera [facing] (closing one that's open) and starts sending it. */
    private fun open(context: Context) {
        close()
        val handler = Handler(thread?.looper ?: return)
        val manager = context.getSystemService(CameraManager::class.java)
        val ids = try {
            manager.cameraIdList.toList()
        } catch (e: Exception) {
            Log.w(TAG, "no cameras", e)
            emptyList()
        }
        val wanted = if (facing == TawamCore.FACING_FRONT) {
            CameraCharacteristics.LENS_FACING_FRONT
        } else {
            CameraCharacteristics.LENS_FACING_BACK
        }
        val lens = { id: String ->
            manager.getCameraCharacteristics(id).get(CameraCharacteristics.LENS_FACING)
        }
        val id = ids.firstOrNull { lens(it) == wanted } ?: ids.firstOrNull()
        if (id == null) {
            stop(context, ScreenMirror.STOP_FAILED)
            return
        }
        val characteristics = manager.getCameraCharacteristics(id)
        val front = characteristics.get(CameraCharacteristics.LENS_FACING) ==
            CameraCharacteristics.LENS_FACING_FRONT
        facing = if (front) TawamCore.FACING_FRONT else TawamCore.FACING_BACK
        val otherLens = if (front) {
            CameraCharacteristics.LENS_FACING_BACK
        } else {
            CameraCharacteristics.LENS_FACING_FRONT
        }
        val canSwitch = ids.any { lens(it) == otherLens }
        val sensor = characteristics.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0
        val map = characteristics.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
        val size = map?.getOutputSizes(MediaCodec::class.java)?.let { pickSize(it, maxSize) }
        if (size == null) {
            stop(context, ScreenMirror.STOP_FAILED)
            return
        }
        val fps = characteristics.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
            ?.filter { it.upper == FPS }
            ?.maxByOrNull { it.lower }
        val new = try {
            VideoEncoder(size.width, size.height, FPS, BITS_PER_PIXEL, "tawam-camera", send = TawamCore::cameraFrame)
        } catch (e: Exception) {
            Log.w(TAG, "no encoder for $size", e)
            stop(context, ScreenMirror.STOP_FAILED)
            return
        }
        encoder = new
        val mine = ++generation
        val failed: () -> Unit = {
            main.post { if (mine == generation) stop(context, ScreenMirror.STOP_FAILED) }
        }
        if (context.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            stop(context, ScreenMirror.STOP_DENIED)
            return
        }
        try {
            manager.openCamera(id, object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    main.post {
                        if (mine != generation) {
                            camera.close()
                            return@post
                        }
                        device = camera
                        sensorDegrees = sensor
                        sensorFront = front
                        cameraCanSwitch = canSwitch
                        startSession(context, camera, new, fps, handler, mine, failed)
                    }
                }

                override fun onDisconnected(camera: CameraDevice) {
                    // Another app took it.
                    camera.close()
                    failed()
                }

                override fun onError(camera: CameraDevice, error: Int) {
                    Log.w(TAG, "camera error $error")
                    camera.close()
                    failed()
                }
            }, handler)
        } catch (e: Exception) {
            Log.w(TAG, "can't open camera $id", e)
            stop(context, ScreenMirror.STOP_FAILED)
        }
    }

    // The open camera, for working out the picture's turn (main thread).
    private var sensorDegrees = 0
    private var sensorFront = false
    private var cameraCanSwitch = false

    @Suppress("DEPRECATION")
    private fun startSession(
        context: Context,
        camera: CameraDevice,
        encoder: VideoEncoder,
        fps: Range<Int>?,
        handler: Handler,
        mine: Int,
        failed: () -> Unit,
    ) {
        try {
            camera.createCaptureSession(listOf(encoder.surface), object : CameraCaptureSession.StateCallback() {
                override fun onConfigured(capture: CameraCaptureSession) {
                    main.post {
                        if (mine != generation) return@post
                        session = capture
                        try {
                            val request = camera.createCaptureRequest(CameraDevice.TEMPLATE_RECORD).apply {
                                addTarget(encoder.surface)
                                if (fps != null) set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, fps)
                            }
                            capture.setRepeatingRequest(request.build(), null, handler)
                        } catch (e: Exception) {
                            Log.w(TAG, "can't start recording", e)
                            failed()
                            return@post
                        }
                        if (!TawamCore.cameraStarted(encoder.width, encoder.height)) {
                            // The session ended meanwhile.
                            stop(context, null)
                            return@post
                        }
                        encoder.start(main) { stop(context, null) }
                        TawamCore.cameraInfo(facing, cameraCanSwitch, rotation(sensorDegrees, sensorFront))
                    }
                }

                override fun onConfigureFailed(capture: CameraCaptureSession) {
                    Log.w(TAG, "camera session not configured")
                    failed()
                }
            }, handler)
        } catch (e: Exception) {
            Log.w(TAG, "no camera session", e)
            failed()
        }
    }

    /**
     * Degrees to turn the picture clockwise so it's upright, as for a JPEG's
     * orientation: the sensor's angle, plus (back) or less (front) the phone's
     * own turn, which [OrientationEventListener] counts clockwise (a Display's
     * rotation goes the other way).
     */
    private fun rotation(sensor: Int, front: Boolean): Int =
        if (front) (sensor - deviceDegrees + 360) % 360 else (sensor + deviceDegrees) % 360

    /**
     * Follows how the phone is held, from its accelerometer (so even with
     * auto-rotate off), and tells the desktop when the picture's turn changes.
     */
    private fun watchOrientation(context: Context) {
        val listener = object : OrientationEventListener(context) {
            override fun onOrientationChanged(degrees: Int) {
                if (degrees == ORIENTATION_UNKNOWN) return
                // Snap to the nearest quarter, with some slack so it doesn't flicker.
                val snapped = ((degrees + 45) / 90 % 4) * 90
                val off = Math.abs(((degrees - deviceDegrees + 540) % 360) - 180)
                if (snapped == deviceDegrees || off < 60) return
                deviceDegrees = snapped
                if (device != null) {
                    TawamCore.cameraInfo(facing, cameraCanSwitch, rotation(sensorDegrees, sensorFront))
                }
            }
        }
        if (listener.canDetectOrientation()) listener.enable()
        orientation = listener
    }

    /**
     * The camera's size to send: the largest that fits in [maxSize] on the
     * longer side, 16:9 if it has one, else the smallest it has.
     */
    private fun pickSize(sizes: Array<Size>, maxSize: Int): Size? {
        val fits = sizes.filter { maxOf(it.width, it.height) <= maxSize }
        val wide = fits.filter { it.width * 9 == it.height * 16 || it.height * 9 == it.width * 16 }
        return (wide.ifEmpty { fits }).maxByOrNull { it.width * it.height }
            ?: sizes.minByOrNull { it.width * it.height }
    }

    private fun cancelAsk(context: Context) =
        context.getSystemService(NotificationManager::class.java).cancel(ASK_ID)

    private fun makeChannel(context: Context) {
        context.getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(
                CHANNEL,
                context.getString(R.string.camera_channel),
                NotificationManager.IMPORTANCE_HIGH,
            ).apply { description = context.getString(R.string.camera_channel_description) },
        )
    }

    /** "Not now" on the notification, or swiping it away. */
    class DeclineReceiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = declined(context)
    }

    /** "Stop camera" on the service's notification. */
    class StopReceiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = stop(context, ScreenMirror.STOP_USER)
    }
}

/**
 * Opened from the notification: starts the camera while it's in front. The
 * first time, Tawam says what the camera is for before Android asks for it;
 * once Android won't ask again, it points to App info. Invisible itself but
 * for those dialogs.
 */
class CameraActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (savedInstanceState != null) return
        val desktop = PhoneCamera.desktopName.ifEmpty { getString(R.string.your_desktop) }
        when (Permissions.state(this, Manifest.permission.CAMERA)) {
            Permissions.GRANTED -> {
                PhoneCamera.begin(applicationContext)
                finish()
            }
            Permissions.BLOCKED -> Permissions.explain(
                this,
                getString(R.string.camera_explain_title, desktop),
                getString(R.string.camera_blocked_text),
                getString(R.string.app_info),
                onGo = {
                    PhoneCamera.declined(this)
                    startActivity(Permissions.appInfo(this))
                    finish()
                },
                onNo = { decline() },
            )
            else -> Permissions.explain(
                this,
                getString(R.string.camera_explain_title, desktop),
                getString(R.string.camera_explain_text, desktop),
                getString(R.string.allow),
                onGo = {
                    Permissions.markAsked(this, Manifest.permission.CAMERA)
                    requestPermissions(arrayOf(Manifest.permission.CAMERA), REQUEST)
                },
                onNo = { decline() },
            )
        }
    }

    private fun decline() {
        PhoneCamera.declined(this)
        finish()
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQUEST) {
            if (grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED) {
                PhoneCamera.begin(applicationContext)
            } else {
                PhoneCamera.declined(this)
            }
        }
        finish()
    }

    private companion object {
        const val REQUEST = 1
    }
}
