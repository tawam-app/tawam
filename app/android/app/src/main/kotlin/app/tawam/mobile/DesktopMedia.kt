package app.tawam.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Build
import android.os.SystemClock
import android.view.View
import android.widget.RemoteViews

/**
 * What the desktop is playing, as a media notification on the phone
 * (docs/media.md): its buttons, the lock screen's and a watch's go back to
 * the desktop's player. A media session of its own carries it, which
 * [PhoneMedia] leaves out of what it sends. Main thread only.
 */
object DesktopMedia {
    private const val CHANNEL = "desktop_media"
    private const val NOTIFICATION_ID = 5000
    private const val EXTRA_ACTION = "action"

    private var session: MediaSession? = null

    /** The desktop's player now (TawamCore.Listener.onDesktopMedia); [app] null hides it. */
    fun show(
        context: Context,
        app: String?,
        title: String,
        artist: String,
        album: String,
        durationMs: Long,
        positionMs: Long,
        flags: Int,
        art: ByteArray?,
    ) {
        if (app == null) return hide(context)
        val playing = flags and PhoneMedia.PLAYING != 0
        val session = session ?: MediaSession(context, "Tawam desktop").also {
            it.setCallback(object : MediaSession.Callback() {
                override fun onPlay() = TawamCore.desktopMediaCommand(PhoneMedia.ACTION_PLAY, 0)
                override fun onPause() = TawamCore.desktopMediaCommand(PhoneMedia.ACTION_PAUSE, 0)
                override fun onSkipToNext() = TawamCore.desktopMediaCommand(PhoneMedia.ACTION_NEXT, 0)
                override fun onSkipToPrevious() = TawamCore.desktopMediaCommand(PhoneMedia.ACTION_PREVIOUS, 0)
                override fun onSeekTo(pos: Long) = TawamCore.desktopMediaCommand(PhoneMedia.ACTION_SEEK, pos)
                override fun onStop() = TawamCore.desktopMediaCommand(PhoneMedia.ACTION_PAUSE, 0)
            })
            it.isActive = true
            session = it
        }
        val cover = art?.let { BitmapFactory.decodeByteArray(it, 0, it.size) }
        session.setMetadata(
            MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, title.ifEmpty { app })
                .putString(MediaMetadata.METADATA_KEY_ARTIST, artist)
                .putString(MediaMetadata.METADATA_KEY_ALBUM, album)
                .putLong(MediaMetadata.METADATA_KEY_DURATION, durationMs)
                .apply { if (cover != null) putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, cover) }
                .build(),
        )
        var actions = PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PAUSE or PlaybackState.ACTION_PLAY_PAUSE
        if (flags and PhoneMedia.CAN_NEXT != 0) actions = actions or PlaybackState.ACTION_SKIP_TO_NEXT
        if (flags and PhoneMedia.CAN_PREVIOUS != 0) actions = actions or PlaybackState.ACTION_SKIP_TO_PREVIOUS
        if (flags and PhoneMedia.CAN_SEEK != 0) actions = actions or PlaybackState.ACTION_SEEK_TO
        session.setPlaybackState(
            PlaybackState.Builder()
                .setActions(actions)
                .setState(
                    if (playing) PlaybackState.STATE_PLAYING else PlaybackState.STATE_PAUSED,
                    positionMs,
                    if (playing) 1f else 0f,
                    SystemClock.elapsedRealtime(),
                )
                .build(),
        )

        makeChannel(context)
        val buttons = ArrayList<Notification.Action>()
        fun intent(action: Int) = PendingIntent.getBroadcast(
            context, action,
            Intent(context, ActionReceiver::class.java).putExtra(EXTRA_ACTION, action),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        fun button(icon: Int, label: Int, action: Int) = buttons.add(
            Notification.Action.Builder(
                android.graphics.drawable.Icon.createWithResource(context, icon),
                context.getString(label),
                intent(action),
            ).build(),
        )
        // Android's own media icons: EMUI draws an app's vector icons on
        // media buttons stretched or wrong.
        val compact = ArrayList<Int>()
        if (flags and PhoneMedia.CAN_PREVIOUS != 0) {
            compact += buttons.size
            button(android.R.drawable.ic_media_previous, R.string.media_previous, PhoneMedia.ACTION_PREVIOUS)
        }
        compact += buttons.size
        if (playing) {
            button(android.R.drawable.ic_media_pause, R.string.media_pause, PhoneMedia.ACTION_PAUSE)
        } else {
            button(android.R.drawable.ic_media_play, R.string.media_play, PhoneMedia.ACTION_PLAY)
        }
        if (flags and PhoneMedia.CAN_NEXT != 0) {
            compact += buttons.size
            button(android.R.drawable.ic_media_next, R.string.media_next, PhoneMedia.ACTION_NEXT)
        }
        val open = context.packageManager.getLaunchIntentForPackage(context.packageName)?.let {
            PendingIntent.getActivity(context, NOTIFICATION_ID, it, PendingIntent.FLAG_IMMUTABLE)
        }
        val notification = Notification.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_tawam)
            .setContentTitle(title.ifEmpty { app })
            .setContentText(artist)
            .setSubText(context.getString(R.string.desktop_media_from, app))
            .setLargeIcon(cover?.let { scaled(it, 256) })
            .apply {
                // Before Android 11 the collapsed one is ours: the standard
                // one lets the cover run under the last button on some phones
                // (EMUI). From 11 on, media shows in quick settings instead.
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
                    setCustomContentView(small(context, app, title, artist, flags, cover, ::intent))
                }
            }
            .setContentIntent(open)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .setCategory(Notification.CATEGORY_TRANSPORT)
            .standalone(CHANNEL)
            .setStyle(
                Notification.MediaStyle()
                    .setMediaSession(session.sessionToken)
                    .setShowActionsInCompactView(*compact.toIntArray()),
            )
            .apply { buttons.forEach { addAction(it) } }
            .build()
        context.getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, notification)
    }

    /** The collapsed notification: texts, the three buttons, the cover. */
    private fun small(
        context: Context,
        app: String,
        title: String,
        artist: String,
        flags: Int,
        cover: Bitmap?,
        intent: (Int) -> PendingIntent,
    ): RemoteViews {
        val playing = flags and PhoneMedia.PLAYING != 0
        val night = context.resources.configuration.uiMode and
            Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
        val primary = if (night) 0xDEFFFFFF.toInt() else 0xDE000000.toInt()
        val secondary = if (night) 0x99FFFFFF.toInt() else 0x8A000000.toInt()
        val icons = if (night) 0xFFE8EAED.toInt() else 0xFF5F6368.toInt()
        return RemoteViews(context.packageName, R.layout.desktop_media_small).apply {
            setTextViewText(R.id.media_from, context.getString(R.string.desktop_media_from, app))
            setTextViewText(R.id.media_title, title.ifEmpty { app })
            setTextViewText(R.id.media_artist, artist)
            setTextColor(R.id.media_from, secondary)
            setTextColor(R.id.media_title, primary)
            setTextColor(R.id.media_artist, secondary)
            setViewVisibility(R.id.media_artist, if (artist.isEmpty()) View.GONE else View.VISIBLE)
            setImageViewResource(
                R.id.media_play_pause,
                if (playing) android.R.drawable.ic_media_pause else android.R.drawable.ic_media_play,
            )
            setContentDescription(
                R.id.media_play_pause,
                context.getString(if (playing) R.string.media_pause else R.string.media_play),
            )
            setOnClickPendingIntent(
                R.id.media_play_pause,
                intent(if (playing) PhoneMedia.ACTION_PAUSE else PhoneMedia.ACTION_PLAY),
            )
            for ((id, can, action) in listOf(
                Triple(R.id.media_previous, PhoneMedia.CAN_PREVIOUS, PhoneMedia.ACTION_PREVIOUS),
                Triple(R.id.media_next, PhoneMedia.CAN_NEXT, PhoneMedia.ACTION_NEXT),
            )) {
                setViewVisibility(id, if (flags and can != 0) View.VISIBLE else View.INVISIBLE)
                setOnClickPendingIntent(id, intent(action))
            }
            for (id in listOf(R.id.media_previous, R.id.media_play_pause, R.id.media_next)) {
                setInt(id, "setColorFilter", icons)
            }
            if (cover != null) {
                setImageViewBitmap(R.id.media_cover, scaled(cover, 128))
            } else {
                setViewVisibility(R.id.media_cover, View.GONE)
            }
        }
    }

    /** At most [size] pixels on the longer side: a notification travels in one binder call. */
    private fun scaled(bitmap: Bitmap, size: Int): Bitmap {
        val longer = maxOf(bitmap.width, bitmap.height)
        if (longer <= size) return bitmap
        return Bitmap.createScaledBitmap(
            bitmap,
            (bitmap.width * size / longer).coerceAtLeast(1),
            (bitmap.height * size / longer).coerceAtLeast(1),
            true,
        )
    }

    fun hide(context: Context) {
        context.getSystemService(NotificationManager::class.java).cancel(NOTIFICATION_ID)
        session?.release()
        session = null
    }

    private fun makeChannel(context: Context) {
        context.getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(
                CHANNEL,
                context.getString(R.string.desktop_media_channel),
                NotificationManager.IMPORTANCE_LOW,
            ).apply {
                description = context.getString(R.string.desktop_media_channel_description)
                setShowBadge(false)
            },
        )
    }

    /** A button on the notification. */
    class ActionReceiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val action = intent.getIntExtra(EXTRA_ACTION, 0)
            if (action != 0) TawamCore.desktopMediaCommand(action, 0)
        }
    }
}
