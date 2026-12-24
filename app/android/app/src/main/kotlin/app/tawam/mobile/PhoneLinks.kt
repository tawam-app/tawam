package app.tawam.mobile

import android.app.Activity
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
 * opens there; other text goes to every desktop's clipboard. A link from a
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
    const val NOT_A_LINK = 2
    const val NOT_PAIRED = 3

    private var channelMade = false
    private var nextId = 0

    /**
     * The user shared [text]: a link opens on one desktop ([named] by the share
     * sheet, the only one, or the one picked), anything else goes to every
     * desktop's clipboard. [done] once nothing more is asked of [activity].
     */
    fun share(activity: Activity, text: String?, named: String?, done: () -> Unit) {
        val desktops = TawamCore.pairedDesktops()
        // An empty ID sends nothing, and the core looks for a link first.
        val link = !text.isNullOrBlank() && TawamCore.sendLink("", text) != NOT_A_LINK
        if (link) {
            DesktopChooser.pick(activity, named, R.string.clipboard_not_paired, done) { desktop ->
                sendLink(activity, desktop, text.orEmpty())
                done()
            }
            return
        }
        // An old share target of a forgotten desktop: nothing goes elsewhere.
        if (Destination.of(desktops, named, null) == Destination.Gone) {
            DesktopChooser.toast(activity, R.string.desktop_gone)
        } else {
            PhoneClipboard.sendNow(activity, text)
        }
        done()
    }

    /** Sends the link in [text] to [desktop] and says how it went; one of SENT, QUEUED… */
    fun sendLink(context: Context, desktop: Desktop, text: String): Int {
        val result = TawamCore.sendLink(desktop.id, text)
        if (result == SENT || result == QUEUED) LastDesktop.set(context, desktop.id)
        val message = when (result) {
            SENT -> context.getString(R.string.link_sent, desktop.name)
            QUEUED -> context.getString(R.string.link_queued, desktop.name)
            // Forgotten since it was picked.
            NOT_PAIRED -> context.getString(R.string.desktop_gone)
            else -> context.getString(R.string.link_failed)
        }
        Toast.makeText(context, message, Toast.LENGTH_SHORT).show()
        return result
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
