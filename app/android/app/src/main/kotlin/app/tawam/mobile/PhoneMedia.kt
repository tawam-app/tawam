package app.tawam.mobile

import android.app.Notification
import android.content.ComponentName
import android.content.Context
import android.graphics.Bitmap
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.session.MediaController
import android.media.session.MediaSessionManager
import android.media.session.PlaybackState
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.service.notification.StatusBarNotification
import android.util.Log
import java.io.ByteArrayOutputStream

/**
 * Media control, Android's side (docs/media.md): tells the core when a call
 * rings or goes on, so the desktop can pause its music, and sends the phone's
 * media sessions so the desktop can show and control them. Both work through
 * the notification listener: it's what lets Tawam read media sessions, and it
 * sees call notifications. No permission of its own. Main thread only.
 */
object PhoneMedia {
    private const val TAG = "PhoneMedia"

    // TawamCore.callState phases (CallPhase).
    private const val IDLE = 0
    private const val RINGING = 1
    private const val IN_CALL = 2

    // TawamCore.mediaPlayers flags.
    const val PLAYING = 1
    const val CAN_PLAY = 2
    const val CAN_PAUSE = 4
    const val CAN_NEXT = 8
    const val CAN_PREVIOUS = 16
    const val CAN_SEEK = 32

    // MediaAction values in commands.
    const val ACTION_PLAY = 1
    const val ACTION_PAUSE = 2
    const val ACTION_PLAY_PAUSE = 3
    const val ACTION_NEXT = 4
    const val ACTION_PREVIOUS = 5
    const val ACTION_SEEK = 6

    private const val MAX_PLAYERS = 8
    private const val ART_SIZE = 320
    private const val MAX_ART = 200 * 1024
    /** How often the audio mode is read during a call where Android can't report it. */
    private const val POLL_MS = 2000L
    /** Media sessions change in bursts (metadata, then state): send once they settle. */
    private const val SETTLE_MS = 300L

    private val main = Handler(Looper.getMainLooper())

    private var context: Context? = null
    private var sessions: MediaSessionManager? = null
    private var component: ComponentName? = null

    /** Call notifications: key → RINGING or IN_CALL. */
    private val callNotes = HashMap<String, Int>()
    private var phase = IDLE
    private var modeListener: Any? = null

    private val controllers = LinkedHashMap<String, Pair<MediaController, MediaController.Callback>>()
    /** The last cover made for each player, and the bitmap it came from. */
    private val covers = HashMap<String, Pair<Bitmap, ByteArray>>()
    private val labels = HashMap<String, String>()

    private val sessionsChanged = MediaSessionManager.OnActiveSessionsChangedListener { list ->
        watch(list.orEmpty())
    }
    private val poll = Runnable { updateCall() }
    private val send = Runnable { sendPlayers() }

    /** The notification listener connected: start watching calls and media. */
    fun start(listener: TawamNotificationListener) {
        stop()
        context = listener.applicationContext
        val audio = listener.getSystemService(AudioManager::class.java)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val l = AudioManager.OnModeChangedListener { updateCall() }
            audio.addOnModeChangedListener(listener.mainExecutor, l)
            modeListener = l
        }
        try {
            listener.activeNotifications?.forEach { notificationPosted(it) }
        } catch (e: RuntimeException) {
            Log.w(TAG, "can't read notifications", e)
        }
        updateCall()

        val manager = listener.getSystemService(MediaSessionManager::class.java)
        val component = ComponentName(listener, TawamNotificationListener::class.java)
        try {
            manager.addOnActiveSessionsChangedListener(sessionsChanged, component, main)
            sessions = manager
            this.component = component
            watch(manager.getActiveSessions(component))
        } catch (e: SecurityException) {
            Log.w(TAG, "can't read media sessions", e)
        }
    }

    /** The notification listener went away (access taken back). */
    fun stop() {
        val context = context ?: return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            (modeListener as? AudioManager.OnModeChangedListener)?.let {
                context.getSystemService(AudioManager::class.java).removeOnModeChangedListener(it)
            }
        }
        modeListener = null
        sessions?.removeOnActiveSessionsChangedListener(sessionsChanged)
        sessions = null
        watch(emptyList())
        callNotes.clear()
        updateCall()
        main.removeCallbacks(poll)
        this.context = null
    }

    // Calls.

    /**
     * A notification was posted: an incoming call (full-screen) or a call going
     * on (ongoing) has category "call", from the dialer and from VoIP apps alike.
     * Missed-call notifications have it too, and are neither.
     */
    fun notificationPosted(sbn: StatusBarNotification) {
        val n = sbn.notification
        val context = context ?: return
        if (sbn.packageName == context.packageName) return
        val kind = when {
            n.category != Notification.CATEGORY_CALL -> IDLE
            n.fullScreenIntent != null -> RINGING
            n.flags and Notification.FLAG_ONGOING_EVENT != 0 -> IN_CALL
            else -> IDLE
        }
        val changed = if (kind == IDLE) callNotes.remove(sbn.key) != null else callNotes.put(sbn.key, kind) != kind
        if (changed) updateCall()
    }

    fun notificationRemoved(sbn: StatusBarNotification) {
        if (callNotes.remove(sbn.key) != null) updateCall()
    }

    /**
     * Ringing or in a call, by the call notifications or by the audio mode
     * (Android sets it for phone calls and for VoIP apps that use its call
     * system). Android 12+ hides ongoing notifications from listeners by
     * default, so there the audio mode, which it reports, does the work.
     */
    private fun updateCall() {
        val context = context
        val mode = context?.getSystemService(AudioManager::class.java)?.mode ?: AudioManager.MODE_NORMAL
        val byMode = when (mode) {
            AudioManager.MODE_RINGTONE -> RINGING
            AudioManager.MODE_IN_CALL, AudioManager.MODE_IN_COMMUNICATION -> IN_CALL
            else -> IDLE
        }
        val now = maxOf(byMode, callNotes.values.maxOrNull() ?: IDLE)
        if (now != phase) {
            phase = now
            Log.i(TAG, "call phase $now")
            TawamCore.callState(now)
        }
        // Before Android 12 the mode can't be watched: read it now and then
        // while there's a call, so the end of one is noticed.
        main.removeCallbacks(poll)
        if (context != null && modeListener == null && (now != IDLE || callNotes.isNotEmpty())) {
            main.postDelayed(poll, POLL_MS)
        }
    }

    // The phone's media sessions.

    private fun watch(list: List<MediaController>) {
        val context = context
        val seen = HashSet<String>()
        for (controller in list) {
            if (context != null && controller.packageName == context.packageName) continue
            val id = idOf(controller)
            seen += id
            if (id in controllers) continue
            val callback = object : MediaController.Callback() {
                override fun onPlaybackStateChanged(state: PlaybackState?) = changed()
                override fun onMetadataChanged(metadata: MediaMetadata?) = changed()
                override fun onSessionDestroyed() {
                    controllers.remove(id)?.let { (c, cb) -> c.unregisterCallback(cb) }
                    covers.remove(id)
                    changed()
                }
            }
            controller.registerCallback(callback, main)
            controllers[id] = controller to callback
        }
        for (id in controllers.keys - seen) {
            controllers.remove(id)?.let { (c, cb) -> c.unregisterCallback(cb) }
            covers.remove(id)
        }
        changed()
    }

    private fun changed() {
        main.removeCallbacks(send)
        main.postDelayed(send, SETTLE_MS)
    }

    private fun idOf(controller: MediaController) =
        "${controller.packageName}/${Integer.toHexString(controller.sessionToken.hashCode())}"

    private fun sendPlayers() {
        val players = controllers.entries.mapNotNull { (id, pair) -> read(id, pair.first) }
            .sortedByDescending { it.flags and PLAYING }
            .take(MAX_PLAYERS)
        TawamCore.mediaPlayers(
            players.map { it.id }.toTypedArray(),
            players.map { it.app }.toTypedArray(),
            players.map { it.title }.toTypedArray(),
            players.map { it.artist }.toTypedArray(),
            players.map { it.album }.toTypedArray(),
            players.map { it.duration }.toLongArray(),
            players.map { it.position }.toLongArray(),
            players.map { it.flags }.toIntArray(),
            players.map { it.art }.toTypedArray(),
        )
    }

    private class Player(
        val id: String,
        val app: String,
        val title: String,
        val artist: String,
        val album: String,
        val duration: Long,
        val position: Long,
        val flags: Int,
        val art: ByteArray?,
    )

    private fun read(id: String, c: MediaController): Player? {
        val state = c.playbackState
        val meta = c.metadata
        val code = state?.state ?: PlaybackState.STATE_NONE
        // Nothing worth showing: no track, or a session that never played.
        val title = meta?.getString(MediaMetadata.METADATA_KEY_TITLE)
            ?: meta?.getString(MediaMetadata.METADATA_KEY_DISPLAY_TITLE)
        if (title.isNullOrBlank() || code == PlaybackState.STATE_NONE) return null
        val playing = code == PlaybackState.STATE_PLAYING ||
            code == PlaybackState.STATE_BUFFERING ||
            code == PlaybackState.STATE_FAST_FORWARDING ||
            code == PlaybackState.STATE_REWINDING
        val actions = state?.actions ?: 0L
        // Some apps don't list their actions; then offer the usual ones.
        fun can(vararg wanted: Long) = actions == 0L || wanted.any { actions and it != 0L }
        var flags = 0
        if (playing) flags = flags or PLAYING
        if (can(PlaybackState.ACTION_PLAY, PlaybackState.ACTION_PLAY_PAUSE)) flags = flags or CAN_PLAY
        if (can(PlaybackState.ACTION_PAUSE, PlaybackState.ACTION_PLAY_PAUSE)) flags = flags or CAN_PAUSE
        if (actions and PlaybackState.ACTION_SKIP_TO_NEXT != 0L) flags = flags or CAN_NEXT
        if (actions and PlaybackState.ACTION_SKIP_TO_PREVIOUS != 0L) flags = flags or CAN_PREVIOUS
        if (actions and PlaybackState.ACTION_SEEK_TO != 0L) flags = flags or CAN_SEEK
        var position = state?.position ?: 0L
        if (playing && state != null && state.lastPositionUpdateTime > 0) {
            val since = SystemClock.elapsedRealtime() - state.lastPositionUpdateTime
            position += (since * state.playbackSpeed).toLong()
        }
        return Player(
            id = id,
            app = label(c.packageName),
            title = title,
            artist = meta?.getString(MediaMetadata.METADATA_KEY_ARTIST)
                ?: meta?.getString(MediaMetadata.METADATA_KEY_ALBUM_ARTIST)
                ?: meta?.getString(MediaMetadata.METADATA_KEY_DISPLAY_SUBTITLE)
                ?: "",
            album = meta?.getString(MediaMetadata.METADATA_KEY_ALBUM) ?: "",
            duration = meta?.getLong(MediaMetadata.METADATA_KEY_DURATION)?.coerceAtLeast(0) ?: 0,
            position = position.coerceAtLeast(0),
            flags = flags,
            art = cover(id, meta),
        )
    }

    /** The app's name, from its notification (no package visibility needed). */
    private fun label(pkg: String): String =
        labels[pkg] ?: (TawamNotificationListener.appLabel(pkg) ?: pkg.substringAfterLast('.'))
            .also { labels[pkg] = it }

    /** The track's cover as a small JPEG, made again only when the picture changes. */
    private fun cover(id: String, meta: MediaMetadata?): ByteArray? {
        val bitmap = meta?.getBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART)
            ?: meta?.getBitmap(MediaMetadata.METADATA_KEY_ART)
            ?: meta?.getBitmap(MediaMetadata.METADATA_KEY_DISPLAY_ICON)
            ?: return null.also { covers.remove(id) }
        covers[id]?.let { (from, jpeg) -> if (from === bitmap) return jpeg }
        return try {
            val scale = minOf(1f, ART_SIZE.toFloat() / maxOf(bitmap.width, bitmap.height))
            val small = if (scale < 1f) {
                Bitmap.createScaledBitmap(
                    bitmap,
                    (bitmap.width * scale).toInt().coerceAtLeast(1),
                    (bitmap.height * scale).toInt().coerceAtLeast(1),
                    true,
                )
            } else {
                bitmap
            }
            var quality = 85
            var jpeg: ByteArray
            do {
                jpeg = ByteArrayOutputStream().also { small.compress(Bitmap.CompressFormat.JPEG, quality, it) }
                    .toByteArray()
                quality -= 20
            } while (jpeg.size > MAX_ART && quality > 20)
            if (small !== bitmap) small.recycle()
            if (jpeg.size > MAX_ART) null else jpeg.also { covers[id] = bitmap to it }
        } catch (e: RuntimeException) {
            null
        }
    }

    /** The desktop's user pressed a button on one of the phone's players. */
    fun onCommand(playerId: String, action: Int, positionMs: Long) {
        val controller = controllers[playerId]?.first ?: return
        val controls = controller.transportControls
        when (action) {
            ACTION_PLAY -> controls.play()
            ACTION_PAUSE -> controls.pause()
            ACTION_PLAY_PAUSE -> {
                if (controller.playbackState?.state == PlaybackState.STATE_PLAYING) controls.pause() else controls.play()
            }
            ACTION_NEXT -> controls.skipToNext()
            ACTION_PREVIOUS -> controls.skipToPrevious()
            ACTION_SEEK -> controls.seekTo(positionMs)
        }
    }
}
