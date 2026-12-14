package app.tawam.mobile

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings

/**
 * Where each runtime permission Tawam asks for stands, and the explanation
 * shown before Android's own dialog (docs/onboarding.md, "ask at the moment
 * of use").
 *
 * Android can't say whether it will still show its dialog: after a second
 * "Deny" (or "Don't ask again" on Android 8–10) it answers no at once. So
 * Tawam notes each time it asked, and a permission that was asked for, is
 * still denied, and gets no rationale from Android is [BLOCKED]: only App
 * info can allow it then.
 */
object Permissions {
    const val GRANTED = "granted"
    const val ASK = "ask"
    const val BLOCKED = "blocked"

    private const val PREFS = "permissions"

    /** Flutter's names (lib/src/system.dart) for the permissions it asks about. */
    fun named(name: String): String? = when (name) {
        "camera" -> Manifest.permission.CAMERA
        "sound" -> Manifest.permission.RECORD_AUDIO
        else -> null
    }

    fun state(activity: Activity, permission: String): String {
        // Sound needs playback capture, Android 10+: nothing to allow before.
        if (permission == Manifest.permission.RECORD_AUDIO && Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            return GRANTED
        }
        if (activity.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED) return GRANTED
        val asked = activity.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(permission, false)
        return if (asked && !activity.shouldShowRequestPermissionRationale(permission)) BLOCKED else ASK
    }

    /** Before each request, so a later refusal can be told apart from "never asked". */
    fun markAsked(context: Context, permission: String) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putBoolean(permission, true).apply()
    }

    /**
     * Tawam's own notifications: blocked when they're turned off for the app
     * (any Android), or denied for good on Android 13+.
     */
    fun notificationState(activity: Activity): String {
        val enabled = activity.getSystemService(NotificationManager::class.java).areNotificationsEnabled()
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return if (enabled) GRANTED else BLOCKED
        val permission = Manifest.permission.POST_NOTIFICATIONS
        return when {
            activity.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED ->
                if (enabled) GRANTED else BLOCKED
            else -> state(activity, permission)
        }
    }

    fun appInfo(context: Context): Intent =
        Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${context.packageName}"))
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

    /** Android's page for Tawam's notifications. */
    fun notificationSettings(context: Context): Intent =
        Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
            .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

    /**
     * Tawam's explanation, then [onGo] if the user goes ahead or [onNo] if not
     * (Not now, Back, or a tap outside). [go] is the affirmative button.
     */
    fun explain(
        activity: Activity,
        title: String,
        message: String,
        go: String,
        onGo: () -> Unit,
        onNo: () -> Unit,
    ) {
        var answered = false
        AlertDialog.Builder(activity, android.R.style.Theme_DeviceDefault_Dialog_Alert)
            .setTitle(title)
            .setMessage(message)
            .setPositiveButton(go) { _, _ ->
                answered = true
                onGo()
            }
            .setNegativeButton(R.string.not_now) { _, _ -> }
            .setOnDismissListener { if (!answered) onNo() }
            .show()
    }
}
