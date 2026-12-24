package app.tawam.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.widget.Toast

/**
 * Links both ways ("Continue on desktop"). A link shared to "Send to desktop"
 * opens there; other text goes to the desktop's clipboard. A link from the
 * desktop shows as a notification to tap: Android doesn't let a background
 * app open the browser, and asking first is right anyway. A number to call
 * (`tel:`) shows the same way, with Call filling in the dialer: the user
 * still presses call there, so Tawam needs no calling permission.
 */
object PhoneLinks {
    private const val CHANNEL = "links"

    // TawamCore.sendLink results (phone_core::LinkSend).
    private const val SENT = 0
    private const val QUEUED = 1
    private const val NOT_A_LINK = 2
    private const val NOT_PAIRED = 3

    private var channelMade = false
    private var nextId = 0

    /** The user shared [text] to the desktop: open it there if it's a link, else send it as text. */
    fun share(context: Context, text: String?) {
        if (text.isNullOrBlank()) {
            PhoneClipboard.sendNow(context, text)
            return
        }
        val first = TawamCore.pairedDesktops().firstOrNull()
        val desktop = first?.name ?: context.getString(R.string.your_desktop)
        // With none paired the core answers so, having looked for a link first.
        val message = when (TawamCore.sendLink(first?.id.orEmpty(), text)) {
            NOT_A_LINK -> return PhoneClipboard.sendNow(context, text)
            SENT -> context.getString(R.string.link_sent, desktop)
            QUEUED -> context.getString(R.string.link_queued, desktop)
            NOT_PAIRED -> context.getString(R.string.clipboard_not_paired)
            else -> context.getString(R.string.link_failed)
        }
        Toast.makeText(context, message, Toast.LENGTH_SHORT).show()
    }

    /** [desktop] sent [url] (already checked: http, https, mailto, tel or geo). */
    fun onLink(context: Context, url: String, desktop: String) {
        makeChannel(context)
        val uri = Uri.parse(url)
        val call = uri.scheme == "tel"
        val action = if (call) Intent.ACTION_DIAL else Intent.ACTION_VIEW
        val open = Intent(action, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        val id = 3000 + (nextId++ and 0xff)
        val pending = PendingIntent.getActivity(
            context, id, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val shown = if (call) uri.schemeSpecificPart else url
        val notification = Notification.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_tawam)
            .setContentTitle(context.getString(if (call) R.string.number_from else R.string.link_from, desktop))
            .setContentText(shown)
            .setStyle(Notification.BigTextStyle().bigText(shown))
            .setContentIntent(pending)
            .addAction(
                Notification.Action.Builder(
                    null,
                    context.getString(if (call) R.string.call else R.string.open),
                    pending,
                ).build(),
            )
            .setAutoCancel(true)
            .standalone("link-$id")
            .build()
        context.getSystemService(NotificationManager::class.java).notify(id, notification)
    }

    private fun makeChannel(context: Context) {
        if (channelMade) return
        context.getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(
                CHANNEL,
                context.getString(R.string.links_channel),
                NotificationManager.IMPORTANCE_HIGH,
            ).apply { description = context.getString(R.string.links_channel_description) },
        )
        channelMade = true
    }
}
