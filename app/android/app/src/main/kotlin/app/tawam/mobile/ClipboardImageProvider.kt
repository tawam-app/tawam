package app.tawam.mobile

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import java.io.File
import java.io.FileNotFoundException

/**
 * Serves the last image the desktop copied, so it can sit on the phone's
 * clipboard (a clip holds a content URI, not the bytes). One image at a time,
 * kept in the app's cache. Not exported: an app that pastes it gets read
 * access through the clipboard.
 */
class ClipboardImageProvider : ContentProvider() {
    override fun onCreate() = true

    override fun getType(uri: Uri): String? = uri.lastPathSegment?.let(::mimeOf)

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        if (mode != "r") throw SecurityException("read only")
        val file = fileOf(uri) ?: throw FileNotFoundException(uri.toString())
        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor? {
        val file = fileOf(uri) ?: return null
        val columns = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        return MatrixCursor(columns).apply {
            addRow(
                columns.map {
                    when (it) {
                        OpenableColumns.DISPLAY_NAME -> file.name
                        OpenableColumns.SIZE -> file.length()
                        else -> null
                    }
                },
            )
        }
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null

    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?) = 0

    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?,
    ) = 0

    private fun fileOf(uri: Uri): File? {
        val name = uri.lastPathSegment ?: return null
        if (name.startsWith(".") || name.contains('/')) return null
        return File(folder(context ?: return null), name).takeIf { it.isFile }
    }

    companion object {
        private val extensions = mapOf(
            "image/png" to "png",
            "image/jpeg" to "jpg",
            "image/webp" to "webp",
            "image/gif" to "gif",
        )

        /** Keeps [bytes] as the one image served, replacing the last; returns its URI. */
        fun put(context: Context, mime: String, bytes: ByteArray): Uri? {
            val extension = extensions[mime] ?: return null
            val dir = folder(context)
            dir.deleteRecursively()
            if (!dir.mkdirs()) return null
            // A new name each time, so an app that cached the last one reads this one.
            val name = "image-${System.currentTimeMillis()}.$extension"
            File(dir, name).writeBytes(bytes)
            return Uri.Builder()
                .scheme("content")
                .authority("${context.packageName}.clipboard")
                .appendPath(name)
                .build()
        }

        private fun folder(context: Context) = File(context.cacheDir, "clipboard")

        private fun mimeOf(name: String): String? =
            extensions.entries.firstOrNull { name.endsWith(".${it.value}") }?.key
    }
}
