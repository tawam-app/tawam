package app.tawam.mobile

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.PixelFormat
import android.graphics.Path
import android.graphics.PointF
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.os.SystemClock
import android.provider.Settings
import android.util.DisplayMetrics
import android.util.Log
import android.view.Display
import android.view.View
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo

/**
 * Control from the desktop's mirror window (docs/mirroring.md, "Control"):
 * Android's accessibility service for Tawam, which the user turns on in
 * Android's settings. It turns the desktop's input into gestures
 * (dispatchGesture), the Back / Home / Recents buttons (performGlobalAction)
 * and typing into the focused field. Input only comes while the screen is
 * being shown and the user turned control on in Tawam; the core checks both.
 * Main thread only.
 */
class ControlService : AccessibilityService() {
    private val finger = Finger()
    private var scrolling = false
    private var scrollBacklog = PointF(0f, 0f)

    /** The password field typed into, and what was typed: Android hides its text. */
    private var passwordField: AccessibilityNodeInfo? = null
    private var passwordText = ""

    private var wakeLock: PowerManager.WakeLock? = null

    /** The invisible window that holds the backlight at its lowest, while dimmed. */
    private var dimmer: View? = null

    override fun onServiceConnected() {
        instance = this
        TawamCore.controlServiceChanged(true)
    }

    override fun onUnbind(intent: Intent?): Boolean {
        disconnected()
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        disconnected()
        super.onDestroy()
    }

    private fun disconnected() {
        if (instance !== this) return
        instance = null
        sessionEnded()
        TawamCore.controlServiceChanged(false)
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {}

    override fun onInterrupt() {}

    private fun input(kind: Int, code: Int, x: Float, y: Float, dx: Float, dy: Float, text: String) {
        keepAwake()
        when (kind) {
            KIND_POINTER -> finger.on(code, point(x, y))
            KIND_SCROLL -> scroll(point(x, y), dx, dy)
            KIND_BUTTON -> button(code)
            KIND_TEXT -> type(text)
            KIND_KEY -> key(code)
            KIND_DIM -> dim(code == 1)
        }
    }

    /** The screen's mirroring stopped: let go of everything. */
    private fun sessionEnded() {
        finger.cancel()
        passwordField = null
        passwordText = ""
        dim(false)
        wakeLock?.let { if (it.isHeld) it.release() }
        wakeLock = null
    }

    /**
     * Keeps the screen on (and turns it on) while the desktop is in control, so
     * it doesn't time out and lock under the user: for a while after each input.
     */
    @Suppress("DEPRECATION")
    private fun keepAwake() {
        val lock = wakeLock ?: getSystemService(PowerManager::class.java)
            .newWakeLock(
                PowerManager.SCREEN_BRIGHT_WAKE_LOCK or PowerManager.ACQUIRE_CAUSES_WAKEUP,
                "tawam:control",
            )
            .apply { setReferenceCounted(false) }
            .also { wakeLock = it }
        lock.acquire(AWAKE_MS)
    }

    /**
     * The backlight at its lowest ([on]), or back. A one-pixel transparent
     * overlay that ignores touches asks the window manager for brightness 0
     * (the lowest the phone allows, not off: an app can't turn the panel off
     * and keep capturing). The picture captured doesn't change, and the phone
     * stays usable; its user can tap Brighten in the notification.
     */
    private fun dim(on: Boolean) {
        if (on == (dimmer != null)) return
        val windows = getSystemService(WindowManager::class.java)
        if (on) {
            val view = View(this)
            val params = WindowManager.LayoutParams(
                1, 1,
                WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
                PixelFormat.TRANSLUCENT,
            ).apply { screenBrightness = 0f }
            try {
                windows.addView(view, params)
            } catch (e: RuntimeException) {
                Log.w(TAG, "can't dim", e)
                return
            }
            dimmer = view
        } else {
            dimmer?.let { windows.removeView(it) }
            dimmer = null
        }
        TawamCore.controlDimmed(on)
        TawamService.refresh()
    }

    /** A point given as fractions of the screen, in pixels of the screen as it's turned now. */
    @Suppress("DEPRECATION")
    private fun point(x: Float, y: Float): PointF {
        val metrics = DisplayMetrics()
        getSystemService(DisplayManager::class.java)
            .getDisplay(Display.DEFAULT_DISPLAY)
            .getRealMetrics(metrics)
        val w = metrics.widthPixels - 1f
        val h = metrics.heightPixels - 1f
        return PointF((x * w).coerceIn(0f, w), (y * h).coerceIn(0f, h))
    }

    private fun dispatch(stroke: GestureDescription.StrokeDescription, done: (Boolean) -> Unit): Boolean {
        val gesture = GestureDescription.Builder().addStroke(stroke).build()
        return dispatchGesture(gesture, object : GestureResultCallback() {
            override fun onCompleted(description: GestureDescription?) = done(true)
            override fun onCancelled(description: GestureDescription?) = done(false)
        }, null)
    }

    /**
     * One finger, from the desktop's mouse. dispatchGesture takes whole strokes,
     * so a touch is sent as a stroke that's continued (willContinue) as the
     * pointer moves: each piece once the last has played, with what came
     * meanwhile, and the finger stays down in between.
     */
    private inner class Finger {
        private var stroke: GestureDescription.StrokeDescription? = null
        private var at = PointF()
        private var sentAt = 0L
        private var playing = false
        private var lifted = false
        private val pending = ArrayList<PointF>()

        fun on(action: Int, p: PointF) {
            when (action) {
                POINTER_DOWN -> down(p)
                POINTER_MOVE -> if (stroke != null && !lifted) {
                    pending.add(p)
                    if (!playing) next()
                }
                POINTER_UP -> if (stroke != null && !lifted) {
                    pending.add(p)
                    lifted = true
                    if (!playing) next()
                }
                POINTER_CANCEL -> cancel()
            }
        }

        private fun down(p: PointF) {
            reset()
            val first = GestureDescription.StrokeDescription(line(p, listOf(p)), 0, 1, true)
            stroke = first
            at = p
            send(first)
        }

        /** Plays what came since the last piece. */
        private fun next() {
            val last = stroke ?: return
            if (pending.isEmpty()) return
            val end = pending.last()
            val elapsed = SystemClock.uptimeMillis() - sentAt
            // Moves keep their speed; a finger held still doesn't add its wait again.
            val duration = elapsed.coerceIn(1, MAX_PIECE_MS)
            val piece = try {
                last.continueStroke(line(at, pending), 0, duration, !lifted)
            } catch (e: IllegalStateException) {
                Log.w(TAG, "can't continue the stroke", e)
                reset()
                return
            }
            pending.clear()
            stroke = piece
            at = end
            send(piece)
        }

        private fun send(piece: GestureDescription.StrokeDescription) {
            playing = true
            sentAt = SystemClock.uptimeMillis()
            val sent = dispatch(piece) { completed ->
                if (stroke !== piece) return@dispatch
                playing = false
                when {
                    !completed -> reset()
                    pending.isNotEmpty() -> next()
                    lifted -> reset()
                }
            }
            if (!sent) reset()
        }

        fun cancel() {
            // Ends a finger left down: a short stroke that doesn't continue.
            val last = stroke
            if (last != null && !lifted) {
                try {
                    dispatch(last.continueStroke(line(at, listOf(at)), 0, 1, false)) {}
                } catch (_: IllegalStateException) {
                }
            }
            reset()
        }

        private fun reset() {
            stroke = null
            playing = false
            lifted = false
            pending.clear()
        }

        val isDown: Boolean get() = stroke != null
    }

    /**
     * The mouse wheel: a short swipe, held still at its end so it doesn't
     * fling. Notches that come while one plays are added up for the next.
     */
    private fun scroll(at: PointF, dx: Float, dy: Float) {
        if (finger.isDown) return
        scrollBacklog.x += dx
        scrollBacklog.y += dy
        if (!scrolling) scrollNext(at)
    }

    private fun scrollNext(at: PointF) {
        val dx = scrollBacklog.x
        val dy = scrollBacklog.y
        if (dx == 0f && dy == 0f) return
        scrollBacklog = PointF(0f, 0f)
        val size = point(1f, 1f)
        val step = minOf(size.x, size.y) * SCROLL_STEP
        // Wheel down shows what's below: the finger moves up.
        val end = PointF(
            (at.x - dx * step).coerceIn(0f, size.x),
            (at.y - dy * step).coerceIn(0f, size.y),
        )
        val swipe = GestureDescription.StrokeDescription(line(at, listOf(end)), 0, SCROLL_MS, true)
        val hold = swipe.continueStroke(line(end, listOf(end)), 0, SCROLL_HOLD_MS, false)
        scrolling = true
        val sent = dispatch(swipe) { completed ->
            if (!completed) {
                scrolling = false
                return@dispatch
            }
            dispatch(hold) {
                scrolling = false
                scrollNext(at)
            }
        }
        if (!sent) scrolling = false
    }

    private fun button(code: Int) {
        val action = when (code) {
            BUTTON_BACK -> GLOBAL_ACTION_BACK
            BUTTON_HOME -> GLOBAL_ACTION_HOME
            BUTTON_RECENTS -> GLOBAL_ACTION_RECENTS
            BUTTON_NOTIFICATIONS -> GLOBAL_ACTION_NOTIFICATIONS
            BUTTON_QUICK_SETTINGS -> GLOBAL_ACTION_QUICK_SETTINGS
            else -> return
        }
        performGlobalAction(action)
    }

    /** The text field that has the keyboard's focus, if any. */
    private fun focused(): AccessibilityNodeInfo? =
        rootInActiveWindow?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)?.takeIf { it.isEditable }

    /** The field's text and selection (the cursor at the end if it has none). */
    private fun content(field: AccessibilityNodeInfo): Triple<String, Int, Int> {
        if (field.isPassword) {
            if (field != passwordField) {
                passwordField = field
                passwordText = ""
            }
            return Triple(passwordText, passwordText.length, passwordText.length)
        }
        val text = if (field.isShowingHintText) "" else field.text?.toString().orEmpty()
        var start = field.textSelectionStart
        var end = field.textSelectionEnd
        if (start < 0 || end < 0 || start > text.length || end > text.length) {
            start = text.length
            end = text.length
        }
        return Triple(text, minOf(start, end), maxOf(start, end))
    }

    private fun setContent(field: AccessibilityNodeInfo, text: String, cursor: Int) {
        val set = field.performAction(
            AccessibilityNodeInfo.ACTION_SET_TEXT,
            Bundle().apply {
                putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text)
            },
        )
        if (!set) return
        if (field.isPassword) passwordText = text
        select(field, cursor)
    }

    private fun select(field: AccessibilityNodeInfo, cursor: Int) {
        field.performAction(
            AccessibilityNodeInfo.ACTION_SET_SELECTION,
            Bundle().apply {
                putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, cursor)
                putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, cursor)
            },
        )
    }

    private fun type(typed: String) {
        val field = focused() ?: return
        val (text, start, end) = content(field)
        setContent(field, text.substring(0, start) + typed + text.substring(end), start + typed.length)
    }

    private fun key(code: Int) {
        val field = focused() ?: return
        val (text, start, end) = content(field)
        when (code) {
            KEY_ENTER -> when {
                field.isMultiLine -> type("\n")
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.R ->
                    field.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
            }
            KEY_BACKSPACE -> when {
                start != end -> setContent(field, text.removeRange(start, end), start)
                start > 0 -> {
                    val from = text.offsetByCodePoints(start, -1)
                    setContent(field, text.removeRange(from, start), from)
                }
            }
            KEY_DELETE -> when {
                start != end -> setContent(field, text.removeRange(start, end), start)
                end < text.length -> setContent(field, text.removeRange(start, text.offsetByCodePoints(end, 1)), start)
            }
            KEY_LEFT -> if (field.isPassword) Unit else when {
                start != end -> select(field, start)
                start > 0 -> select(field, text.offsetByCodePoints(start, -1))
            }
            KEY_RIGHT -> if (field.isPassword) Unit else when {
                start != end -> select(field, end)
                end < text.length -> select(field, text.offsetByCodePoints(end, 1))
            }
        }
    }

    companion object {
        private const val TAG = "ControlService"

        // TawamCore.Listener.onMirrorInput kinds and codes (proto PointerAction,
        // InputButton, InputKey).
        const val KIND_POINTER = 0
        const val KIND_SCROLL = 1
        const val KIND_BUTTON = 2
        const val KIND_TEXT = 3
        const val KIND_KEY = 4
        const val KIND_DIM = 5
        private const val POINTER_DOWN = 1
        private const val POINTER_MOVE = 2
        private const val POINTER_UP = 3
        private const val POINTER_CANCEL = 4
        private const val BUTTON_BACK = 1
        private const val BUTTON_HOME = 2
        private const val BUTTON_RECENTS = 3
        private const val BUTTON_NOTIFICATIONS = 4
        private const val BUTTON_QUICK_SETTINGS = 5
        private const val KEY_ENTER = 1
        private const val KEY_BACKSPACE = 2
        private const val KEY_DELETE = 3
        private const val KEY_LEFT = 4
        private const val KEY_RIGHT = 5

        /** The longest piece of a continued stroke. */
        private const val MAX_PIECE_MS = 100L
        /** One wheel notch moves this much of the screen's shorter side. */
        private const val SCROLL_STEP = 0.15f
        private const val SCROLL_MS = 120L
        private const val SCROLL_HOLD_MS = 60L
        /** The screen stays on this long after the desktop's last input. */
        private const val AWAKE_MS = 5 * 60 * 1000L

        /** The running service, if the user turned it on (main thread). */
        private var instance: ControlService? = null

        /** Whether the service is running (main thread). */
        val isRunning: Boolean get() = instance != null

        /** Input from the desktop (TawamCore.Listener.onMirrorInput), on the main thread. */
        fun onInput(kind: Int, code: Int, x: Float, y: Float, dx: Float, dy: Float, text: String) {
            val service = instance ?: return
            if (!ScreenMirror.isRunning) return
            ScreenMirror.controlled()
            service.input(kind, code, x, y, dx, dy, text)
        }

        /** Whether the backlight is held at its lowest (main thread). */
        val isDimmed: Boolean get() = instance?.dimmer != null

        /** Screen mirroring stopped (main thread). */
        fun onMirrorStopped() {
            instance?.sessionEnded()
        }

        /** Whether the user turned the service on in Android's settings. */
        fun isEnabled(context: Context): Boolean {
            val ours = ComponentName(context, ControlService::class.java)
            val enabled = Settings.Secure.getString(
                context.contentResolver,
                Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
            ) ?: return false
            return enabled.split(':').any { ComponentName.unflattenFromString(it) == ours }
        }

        /** Android's accessibility settings, where the service is turned on. */
        fun settingsIntent(): Intent = Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)
    }

    /** "Brighten" on the service's notification while dimmed. */
    class BrightenReceiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            instance?.dim(false)
        }
    }
}

/** A path from [from] through [points]; a single point is a path of no length. */
private fun line(from: PointF, points: List<PointF>): Path = Path().apply {
    moveTo(from.x, from.y)
    for (p in points) lineTo(p.x, p.y)
}
