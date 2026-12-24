package app.tawam.mobile

import android.app.Activity
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.util.Log
import android.widget.Toast
import androidx.core.content.pm.ShortcutManagerCompat
import java.io.File
import java.io.FileOutputStream

/**
 * Invisible share-sheet target ("Send to desktop" for files): opens what was
 * shared, hands the open files to the core, and closes. The files are opened
 * here, while Android's grant to read them lasts; the core keeps them open
 * until they're sent, so a dropped connection resumes, but not after Android
 * kills the app.
 *
 * With several desktops paired, it's also what a desktop's share target opens
 * (DesktopShortcuts), links and text included; else it asks which desktop.
 */
class SendFilesActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // The desktop the share sheet or the home screen chose, if one did. Any
        // app can set it, so it only counts if it names a paired desktop.
        val named = intent.getStringExtra(ShortcutManagerCompat.EXTRA_SHORTCUT_ID)
        val uris = sharedUris(intent).filter { allowed(it) }
        if (uris.isEmpty()) {
            // Text shared without a file: a link opens on a desktop, the rest
            // goes to their clipboards.
            val text = intent.getStringExtra(Intent.EXTRA_TEXT)
            if (text == null) finishNow() else PhoneLinks.share(this, text, named, ::finishNow)
            return
        }
        DesktopChooser.pick(this, named, R.string.files_not_paired, ::finishNow) { send(uris, it) }
    }

    override fun onDestroy() {
        DesktopChooser.dismiss(this)
        super.onDestroy()
    }

    private fun send(uris: List<Uri>, desktop: Desktop) {
        // Opened only now: Android's grant lasts as long as this activity.
        val opened = uris.mapNotNull { open(it) }
        val app = applicationContext
        finishNow()
        // Copying a stream that can't seek may take a while: not on the main thread.
        Thread {
            val files = opened.mapNotNull { seekable(app, it) }
            val sent = if (files.isEmpty()) {
                0
            } else {
                TawamCore.sendFiles(
                    desktop.id,
                    files.map { it.name }.toTypedArray(),
                    files.map { it.size }.toLongArray(),
                    files.map { it.fd.detachFd() }.toIntArray(),
                )
            }
            // As it is now: copying may have taken a while.
            val now = TawamCore.pairedDesktops().find { it.id == desktop.id }
            val message = when {
                files.isEmpty() -> app.getString(R.string.files_unreadable)
                now == null -> app.getString(R.string.desktop_gone)
                sent < 0 -> app.getString(R.string.files_failed)
                now.connected -> app.getString(R.string.files_sending, now.name)
                else -> app.getString(R.string.files_queued, now.name)
            }
            if (sent > 0) LastDesktop.set(app, desktop.id)
            Handler(Looper.getMainLooper()).post {
                Toast.makeText(app, message, Toast.LENGTH_SHORT).show()
            }
        }.start()
    }

    private class Shared(val name: String, val size: Long, val fd: ParcelFileDescriptor)

    @Suppress("DEPRECATION")
    private fun sharedUris(intent: Intent?): List<Uri> = when (intent?.action) {
        Intent.ACTION_SEND -> listOfNotNull(intent.getParcelableExtra(Intent.EXTRA_STREAM))
        Intent.ACTION_SEND_MULTIPLE ->
            intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM).orEmpty()
        else -> emptyList()
    }

    /**
     * Only content another app shares: never a file path, nor one of Tawam's own
     * providers. Either would be read with Tawam's permissions, so any app could
     * send Tawam's private files (its key among them) to the desktop.
     */
    private fun allowed(uri: Uri): Boolean {
        val owner = uri.authority?.let { packageManager.resolveContentProvider(it, 0) }?.packageName
        val ok = uri.scheme == ContentResolver.SCHEME_CONTENT && owner != packageName
        if (!ok) Log.w(TAG, "refused a shared ${uri.scheme} URI")
        return ok
    }

    private fun open(uri: Uri): Shared? = try {
        var name: String? = null
        var size = -1L
        contentResolver.query(uri, null, null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                val n = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                val s = c.getColumnIndex(OpenableColumns.SIZE)
                if (n >= 0) name = c.getString(n)
                if (s >= 0 && !c.isNull(s)) size = c.getLong(s)
            }
        }
        val fd = contentResolver.openFileDescriptor(uri, "r") ?: return null
        Shared(name ?: uri.lastPathSegment ?: "file", fd.statSize.takeIf { it >= 0 } ?: size, fd)
    } catch (e: Exception) {
        Log.w(TAG, "can't open a shared file", e)
        null
    }

    private fun finishNow() {
        finish()
        @Suppress("DEPRECATION")
        overridePendingTransition(0, 0)
    }

    companion object {
        private const val TAG = "SendFilesActivity"

        /**
         * The file as a seekable fd of known size: as it is if it's a real file,
         * else copied into the cache first (pipes from some apps). The copy is
         * deleted at once; the open fd keeps it readable until it's sent.
         */
        private fun seekable(context: Context, shared: Shared): Shared? {
            if (shared.fd.statSize >= 0) return shared
            return try {
                val dir = File(context.cacheDir, "outgoing").apply { mkdirs() }
                val copy = File.createTempFile("share", null, dir)
                ParcelFileDescriptor.AutoCloseInputStream(shared.fd).use { input ->
                    FileOutputStream(copy).use { input.copyTo(it, 256 * 1024) }
                }
                val fd = ParcelFileDescriptor.open(copy, ParcelFileDescriptor.MODE_READ_ONLY)
                val size = copy.length()
                copy.delete()
                Shared(shared.name, size, fd)
            } catch (e: Exception) {
                Log.w(TAG, "can't copy a shared stream", e)
                null
            }
        }
    }
}
