package app.tawam.mobile

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.os.Handler
import android.os.Looper
import android.widget.Toast

/**
 * The phone's clipboard and the core. Android 10+ lets an app read the
 * clipboard only while one of its windows has focus, so reading happens in
 * MainActivity (while open) and SendClipboardActivity (share sheet, tile,
 * notification action). Writing works from the background.
 *
 * Text and images: an image on the clipboard is a content URI; one from the
 * desktop is served by ClipboardImageProvider.
 */
object PhoneClipboard {
    /** ClipDescription timestamp of the last clip read automatically, to read each one once. */
    private var lastAutoRead = 0L

    /** Text from the desktop: put it on the phone's clipboard (main thread). */
    fun set(context: Context, text: String) {
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        clipboard.setPrimaryClip(ClipData.newPlainText(context.getString(R.string.clip_label), text))
    }

    /** An image from the desktop: keep it for ClipboardImageProvider and put it on the clipboard (any thread). */
    fun setImage(context: Context, mime: String, bytes: ByteArray) {
        val uri = ClipboardImageProvider.put(context, mime, bytes) ?: return
        Handler(Looper.getMainLooper()).post {
            val clip = ClipData.newUri(context.contentResolver, context.getString(R.string.clip_label), uri)
            context.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
        }
    }

    /**
     * Tawam's window has focus: send the clipboard if it changed since the last
     * look. Skips clips marked sensitive (passwords); the user can still send
     * one on purpose from the share sheet or the tile, and clips Tawam put
     * there from the desktop. Doesn't look at all while there's nowhere to
     * send it (not paired, or sending turned off).
     */
    fun sendIfChanged(context: Context) {
        if (!TawamCore.clipboardWanted()) return
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        val description = clipboard.primaryClipDescription ?: return
        if (description.timestamp == lastAutoRead) return
        lastAutoRead = description.timestamp
        // Put there by Tawam from the desktop: sending it back would only echo it.
        if (description.label?.toString() == context.getString(R.string.clip_label)) return
        if (isSensitive(description)) return
        send(context, false)
    }

    /** The user asked to send the clipboard (focus required to read it): send it and say how it went. */
    fun sendClipboardNow(context: Context) = report(context, send(context, true))

    /** The user asked to send this text: send it and say how it went. */
    fun sendNow(context: Context, text: String?) {
        val result = if (text.isNullOrEmpty()) {
            TawamCore.CLIPBOARD_SKIPPED
        } else {
            TawamCore.sendClipboard(text, true)
        }
        report(context, result)
    }

    /** Sends the clipboard's image or text; one of TawamCore.CLIPBOARD_*. Needs focus. */
    private fun send(context: Context, explicit: Boolean): Int {
        readImage(context)?.let { (mime, bytes) ->
            return TawamCore.sendClipboardImage(mime, bytes, explicit)
        }
        val text = read(context) ?: return TawamCore.CLIPBOARD_SKIPPED
        return TawamCore.sendClipboard(text, explicit)
    }

    private fun report(context: Context, result: Int) {
        // Asked of the core: a share may have started the process just now.
        val desktops = TawamCore.pairedDesktops()
        // With several, the copy went to each; the result is the best of theirs.
        val only = desktops.singleOrNull()?.name ?: context.getString(R.string.your_desktop)
        val connected = desktops.filter { it.connected }
        val message = when (result) {
            TawamCore.CLIPBOARD_SENT -> when {
                desktops.size < 2 -> context.getString(R.string.clipboard_sent, only)
                connected.size == 1 -> context.getString(R.string.clipboard_sent, connected[0].name)
                else -> context.resources.getQuantityString(
                    R.plurals.clipboard_sent_count,
                    connected.size,
                    connected.size,
                )
            }
            TawamCore.CLIPBOARD_QUEUED -> if (desktops.size < 2) {
                context.getString(R.string.clipboard_queued, only)
            } else {
                context.getString(R.string.clipboard_queued_several)
            }
            TawamCore.CLIPBOARD_OFF -> context.getString(R.string.clipboard_off)
            TawamCore.CLIPBOARD_NOT_PAIRED -> context.getString(R.string.clipboard_not_paired)
            else -> context.getString(R.string.clipboard_nothing)
        }
        Toast.makeText(context, message, Toast.LENGTH_SHORT).show()
    }

    /** The clipboard as text, or null if empty or not text. Needs window focus. */
    private fun read(context: Context): String? {
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        val clip = clipboard.primaryClip ?: return null
        if (clip.itemCount == 0) return null
        return clip.getItemAt(0).coerceToText(context)?.toString()?.takeIf { it.isNotEmpty() }
    }

    /**
     * The clipboard's image (type and bytes), or null if it holds none of the
     * types synced or a larger one. Needs window focus.
     */
    private fun readImage(context: Context): Pair<String, ByteArray>? {
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        val clip = clipboard.primaryClip ?: return null
        if (clip.itemCount == 0) return null
        val uri = clip.getItemAt(0).uri ?: return null
        val resolver = context.contentResolver
        return try {
            val mime = resolver.getType(uri)?.lowercase() ?: return null
            if (mime !in TawamCore.IMAGE_MIMES) return null
            val bytes = resolver.openInputStream(uri)?.use { input ->
                val limit = TawamCore.MAX_IMAGE + 1
                val buffer = java.io.ByteArrayOutputStream()
                val chunk = ByteArray(64 * 1024)
                while (buffer.size() < limit) {
                    val n = input.read(chunk, 0, minOf(chunk.size, limit - buffer.size()))
                    if (n < 0) break
                    buffer.write(chunk, 0, n)
                }
                buffer.toByteArray()
            } ?: return null
            if (bytes.isEmpty() || bytes.size > TawamCore.MAX_IMAGE) null else mime to bytes
        } catch (e: Exception) {
            // Gone, or no permission to read it.
            null
        }
    }

    /**
     * Whether the source app marked the clip sensitive. Password managers set
     * this extra on every Android version, not just 13+ where the constant was
     * added, so it is read by its literal key (ClipDescription.getExtras is API 24).
     */
    private fun isSensitive(description: ClipDescription): Boolean =
        description.extras?.getBoolean("android.content.extra.IS_SENSITIVE") == true
}
