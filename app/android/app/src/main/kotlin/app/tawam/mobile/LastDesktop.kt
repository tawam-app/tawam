package app.tawam.mobile

import android.content.Context
import androidx.core.content.pm.ShortcutManagerCompat

/** The desktop files or a link last went to, offered first next time. */
object LastDesktop {
    private const val PREFS = "desktops"
    private const val KEY = "last"

    /** Its ID, or null if none yet or it isn't paired any more. */
    fun get(context: Context): String? {
        val id = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY, null)
        return id?.takeIf { last -> TawamCore.pairedDesktops().any { it.id == last } }
    }

    fun set(context: Context, id: String) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(KEY, id).apply()
        // Lets the share sheet rank it.
        ShortcutManagerCompat.reportShortcutUsed(context, id)
    }
}
