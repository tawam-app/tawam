package app.tawam.mobile

import android.content.Context
import android.content.Intent
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat

/**
 * With several desktops paired, each is a direct target in the share sheet
 * (res/xml/shortcuts.xml): a sharing shortcut whose ID is the desktop's. With
 * one, "Send to desktop" is enough. Main thread only.
 */
object DesktopShortcuts {
    private const val CATEGORY = "app.tawam.mobile.category.DESKTOP"

    /** ID and name of each desktop, as last published. */
    private var published: List<Pair<String, String>>? = null

    /** Keeps the targets in step with pairing, unpairing and renames. */
    fun update(context: Context, paired: List<Desktop>) {
        val desktops = paired.map { it.id to it.name }
        if (desktops == published) return
        published = desktops
        // The share sheet keeps targets it has shown; drop those of forgotten desktops.
        val all = ShortcutManagerCompat.FLAG_MATCH_DYNAMIC or
            ShortcutManagerCompat.FLAG_MATCH_CACHED or
            ShortcutManagerCompat.FLAG_MATCH_PINNED
        val offered = if (desktops.size > 1) desktops else emptyList()
        val stale = ShortcutManagerCompat.getShortcuts(context, all)
            .map { it.id }
            .filter { id -> offered.none { it.first == id } }
        if (stale.isNotEmpty()) ShortcutManagerCompat.removeLongLivedShortcuts(context, stale)
        ShortcutManagerCompat.setDynamicShortcuts(
            context,
            offered.take(ShortcutManagerCompat.getMaxShortcutCountPerActivity(context))
                .map { (id, name) -> shortcut(context, id, name) },
        )
    }

    private fun shortcut(context: Context, id: String, name: String): ShortcutInfoCompat {
        val label = name.ifEmpty { context.getString(R.string.your_desktop) }
        return ShortcutInfoCompat.Builder(context, id)
            .setShortLabel(label)
            .setIcon(IconCompat.createWithResource(context, R.mipmap.ic_launcher))
            // Where the launcher's menu goes; a share goes to the share target instead.
            .setIntent(Intent(context, MainActivity::class.java).setAction(Intent.ACTION_VIEW))
            .setCategories(setOf(CATEGORY))
            .setLongLived(true)
            .build()
    }
}
