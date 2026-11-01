package app.tawam.mobile

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.RemoteInput
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Log
import android.util.LruCache
import java.io.ByteArrayOutputStream

/**
 * Reads the phone's notifications (once the user allows it in Android's
 * settings) and hands them to the core, which sends them to the desktop.
 * Also carries out what the desktop's user did with them: dismiss, press a
 * button, or reply; and mirrors Do Not Disturb with the desktop's (a listener
 * may read and request it without the "Do Not Disturb access" permission).
 */
class TawamNotificationListener : NotificationListenerService() {
    override fun onListenerConnected() {
        instance = this
        TawamCore.dndChanged(isDnd(currentInterruptionFilter))
        PhoneMedia.start(this)
    }

    override fun onInterruptionFilterChanged(interruptionFilter: Int) {
        TawamCore.dndChanged(isDnd(interruptionFilter))
    }

    override fun onListenerDisconnected() {
        if (instance === this) {
            instance = null
            PhoneMedia.stop()
        }
    }

    override fun onDestroy() {
        if (instance === this) {
            instance = null
            PhoneMedia.stop()
        }
        super.onDestroy()
    }

    override fun onNotificationPosted(sbn: StatusBarNotification, rankingMap: RankingMap?) {
        PhoneMedia.notificationPosted(sbn)
        forward(sbn, importance(sbn.key, rankingMap))
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification, rankingMap: RankingMap?, reason: Int) {
        PhoneMedia.notificationRemoved(sbn)
        TawamCore.removeNotification(sbn.key)
    }

    /** What [forward] sends of a notification, besides its app; reply is null if it can't be replied to. */
    private class Forwarded(
        val title: String,
        val text: String,
        val ids: Array<String>,
        val titles: Array<String>,
        val reply: String?,
    )

    /** What goes to the core of a notification, or null if it stays on the phone. */
    private fun forwarded(sbn: StatusBarNotification, importance: Int): Forwarded? {
        val n = sbn.notification
        val skip = sbn.packageName == packageName ||
            // Ongoing ones (music, navigation, downloads, services) aren't messages.
            !sbn.isClearable ||
            n.flags and Notification.FLAG_GROUP_SUMMARY != 0 ||
            // The app asked for it to stay on this device.
            n.flags and Notification.FLAG_LOCAL_ONLY != 0 ||
            n.visibility == Notification.VISIBILITY_SECRET ||
            importance <= NotificationManager.IMPORTANCE_MIN
        if (skip) return null
        val extras = n.extras
        val title = extras.getCharSequence(Notification.EXTRA_TITLE)?.toString().orEmpty()
        val text = (
            extras.getCharSequence(Notification.EXTRA_BIG_TEXT)
                ?: extras.getCharSequence(Notification.EXTRA_TEXT)
            )?.toString().orEmpty()
        if (title.isBlank() && text.isBlank()) return null

        val ids = ArrayList<String>()
        val titles = ArrayList<String>()
        var reply: String? = null
        n.actions?.forEachIndexed { i, action ->
            val takesText = action.remoteInputs?.any { it.allowFreeFormInput } == true
            when {
                takesText && reply == null -> reply = i.toString()
                !takesText && action.actionIntent != null && !action.title.isNullOrBlank() -> {
                    ids.add(i.toString())
                    titles.add(action.title.toString())
                }
            }
        }
        return Forwarded(title, text, ids.toTypedArray(), titles.toTypedArray(), reply)
    }

    private fun forward(sbn: StatusBarNotification, importance: Int) {
        val shown = forwarded(sbn, importance) ?: return
        val app = appInfo(sbn)
        val appName = app?.loadLabel(packageManager)?.toString() ?: sbn.packageName
        TawamCore.postNotification(
            sbn.key,
            sbn.packageName,
            appName,
            shown.title,
            shown.text,
            sbn.postTime,
            shown.ids,
            shown.titles,
            shown.reply,
            importance < NotificationManager.IMPORTANCE_DEFAULT,
            app?.let { icon(sbn.packageName, it) },
        )
    }

    /** How much it interrupts, as Android ranks it; the default if it doesn't say. */
    private fun importance(key: String, rankingMap: RankingMap?): Int {
        val ranking = Ranking()
        return if (rankingMap?.getRanking(key, ranking) == true) {
            ranking.importance
        } else {
            NotificationManager.IMPORTANCE_DEFAULT
        }
    }

    /** The posting app: Android puts it in the extras, which needs no package visibility. */
    private fun appInfo(sbn: StatusBarNotification): ApplicationInfo? {
        val extras = sbn.notification.extras
        val fromExtras = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            extras.getParcelable(EXTRA_APP_INFO, ApplicationInfo::class.java)
        } else {
            @Suppress("DEPRECATION")
            extras.getParcelable(EXTRA_APP_INFO)
        }
        return fromExtras ?: try {
            packageManager.getApplicationInfo(sbn.packageName, 0)
        } catch (e: PackageManager.NameNotFoundException) {
            null
        }
    }

    /** The app's icon as a small PNG, made once per app. */
    private fun icon(pkg: String, app: ApplicationInfo): ByteArray? {
        icons.get(pkg)?.let { return it }
        return try {
            val drawable = app.loadIcon(packageManager)
            val bitmap = Bitmap.createBitmap(ICON_SIZE, ICON_SIZE, Bitmap.Config.ARGB_8888)
            drawable.setBounds(0, 0, ICON_SIZE, ICON_SIZE)
            drawable.draw(Canvas(bitmap))
            val png = ByteArrayOutputStream().also {
                bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)
            }.toByteArray()
            bitmap.recycle()
            icons.put(pkg, png)
            png
        } catch (e: RuntimeException) {
            null
        }
    }

    private fun perform(kind: Int, key: String, actionId: String, text: String) {
        if (kind == TawamCore.NOTIFY_DND) {
            setDnd(text == "on")
            return
        }
        val sbn = try {
            getActiveNotifications(arrayOf(key))?.firstOrNull { it.key == key }
        } catch (e: RuntimeException) {
            null
        } ?: return // Gone on the phone meanwhile.
        // Only on a notification the phone sends as it is now, and only through
        // a button or reply it's sent with: never one kept on the phone (Tawam's
        // own, local-only, secret, ongoing) or hidden for a code.
        val ranking = try {
            currentRanking
        } catch (e: RuntimeException) {
            null
        }
        val shown = forwarded(sbn, importance(key, ranking))
        val allowed = shown != null && TawamCore.notificationCommandAllowed(
            kind,
            actionId,
            key,
            sbn.packageName,
            shown.title,
            shown.text,
            shown.ids,
            shown.titles,
            shown.reply,
        )
        if (!allowed) {
            Log.w(TAG, "refused a command for a notification the desktop wasn't sent")
            return
        }
        if (kind == TawamCore.NOTIFY_DISMISS) {
            cancelNotification(key)
            return
        }
        val action = actionId.toIntOrNull()?.let { sbn.notification.actions?.getOrNull(it) } ?: return
        try {
            if (kind == TawamCore.NOTIFY_REPLY) reply(action, text) else action.actionIntent?.send()
        } catch (e: PendingIntent.CanceledException) {
            Log.w(TAG, "the app no longer takes that action")
        }
    }

    /**
     * Turns Do Not Disturb on (the user's priority-only mode, so their
     * exceptions still ring) or off. Android may say no; then the core hears
     * so rather than waiting for the change.
     */
    private fun setDnd(on: Boolean) {
        try {
            requestInterruptionFilter(
                if (on) INTERRUPTION_FILTER_PRIORITY else INTERRUPTION_FILTER_ALL,
            )
        } catch (e: SecurityException) {
            Log.w(TAG, "can't set Do Not Disturb", e)
        }
        Handler(Looper.getMainLooper()).postDelayed({
            if (isDnd(currentInterruptionFilter) != on) TawamCore.dndNotApplied(on)
        }, 1000)
    }

    private fun reply(action: Notification.Action, text: String) {
        val inputs = action.remoteInputs ?: return
        val results = Bundle()
        for (input in inputs) {
            if (input.allowFreeFormInput) results.putCharSequence(input.resultKey, text)
        }
        val intent = Intent().addFlags(Intent.FLAG_RECEIVER_FOREGROUND)
        RemoteInput.addResultsToIntent(inputs, intent, results)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            RemoteInput.setResultsSource(intent, RemoteInput.SOURCE_FREE_FORM_INPUT)
        }
        action.actionIntent?.send(this, 0, intent)
    }

    companion object {
        private const val TAG = "TawamNotifications"
        private const val ICON_SIZE = 64

        /** Notification.EXTRA_BUILDER_APPLICATION_INFO, hidden in the SDK. */
        private const val EXTRA_APP_INFO = "android.appInfo"

        private val icons = LruCache<String, ByteArray>(32)

        // Main thread only.
        private var instance: TawamNotificationListener? = null

        /** What the desktop's user did (main thread); dropped if access was taken away. */
        fun onCommand(kind: Int, key: String, actionId: String, text: String) {
            val listener = instance
            if (listener == null && kind == TawamCore.NOTIFY_DND) {
                TawamCore.dndNotApplied(text == "on")
            }
            listener?.perform(kind, key, actionId, text)
        }

        /** An app's name, from one of its notifications, for its media session (main thread). */
        fun appLabel(pkg: String): String? {
            val listener = instance ?: return null
            val sbn = try {
                listener.activeNotifications?.firstOrNull { it.packageName == pkg }
            } catch (e: RuntimeException) {
                null
            }
            val app = if (sbn != null) {
                listener.appInfo(sbn)
            } else {
                try {
                    listener.packageManager.getApplicationInfo(pkg, 0)
                } catch (e: PackageManager.NameNotFoundException) {
                    null
                }
            }
            return app?.loadLabel(listener.packageManager)?.toString()
        }

        /** Anything but "all" (priority only, alarms only, total silence) is DND. */
        private fun isDnd(filter: Int): Boolean =
            filter != INTERRUPTION_FILTER_ALL && filter != INTERRUPTION_FILTER_UNKNOWN

        /** Whether the user allowed Tawam to read notifications. */
        fun hasAccess(context: Context): Boolean {
            val enabled = Settings.Secure.getString(
                context.contentResolver,
                "enabled_notification_listeners",
            ) ?: return false
            return enabled.split(':').any {
                ComponentName.unflattenFromString(it)?.packageName == context.packageName
            }
        }

        /** Android's page for allowing it: Tawam's own entry where there is one. */
        fun accessSettings(context: Context): List<Intent> {
            val component = ComponentName(context, TawamNotificationListener::class.java)
            val list = Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return listOf(list)
            val detail = Intent(Settings.ACTION_NOTIFICATION_LISTENER_DETAIL_SETTINGS)
                .putExtra(Settings.EXTRA_NOTIFICATION_LISTENER_COMPONENT_NAME, component.flattenToString())
            return listOf(detail, list)
        }
    }
}
