package app.tawam.mobile

import android.Manifest
import android.app.DownloadManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.SystemClock
import android.provider.MediaStore
import android.util.Log
import android.webkit.MimeTypeMap
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/**
 * File drop on the phone: moves what the desktop sent into Download/Tawam
 * (MediaStore on Android 10+, so no storage permission; on 8–9 straight into
 * the folder, which needs it), and shows transfers as notifications: progress
 * with Cancel, then "Received from …" with Open.
 *
 * Everything runs in order on one background thread, so a transfer's "done"
 * comes after its files are in Downloads.
 */
object PhoneFiles {
    data class Transfer(
        val id: String,
        val incoming: Boolean,
        val state: String,
        val name: String,
        val files: Int,
        val done: Long,
        val total: Long,
        val detail: String,
        /** The desktop's name. */
        val desktop: String,
    )

    private const val TAG = "PhoneFiles"
    /** A file still coming (core/src/files.rs). */
    private const val PART_SUFFIX = ".tawam-part"
    private const val PROGRESS_CHANNEL = "transfers"
    private const val DONE_CHANNEL = "files"
    private const val ACTION_CANCEL = "app.tawam.mobile.CANCEL_TRANSFER"
    private const val EXTRA_ID = "id"

    /** Each desktop's files come into a folder named by its device ID. */
    private val DESKTOP_FOLDER = Regex("^[0-9a-f]{64}/")

    /** Progress notifications at most this often per transfer. */
    private const val PROGRESS_EVERY_MS = 500L

    private val worker = Executors.newSingleThreadExecutor { Thread(it, "tawam-files") }

    // Worker thread only.
    private var channelsMade = false
    private val lastProgress = HashMap<String, Long>()
    /** Where each incoming transfer's files went, with their types. */
    private val saved = HashMap<String, MutableList<Pair<Uri, String>>>()
    private val saveFailed = HashSet<String>()
    /** Transfers with files kept in Tawam's own folder (Android 8–9, no permission). */
    private val savedInAppFolder = HashSet<String>()

    fun onTransfer(context: Context, t: Transfer) = worker.execute {
        val app = context.applicationContext
        makeChannels(app)
        val manager = app.getSystemService(NotificationManager::class.java)
        val id = notificationId(t.id)
        if (t.state == "active") {
            val now = SystemClock.elapsedRealtime()
            val last = lastProgress[t.id]
            if (last != null && now - last < PROGRESS_EVERY_MS) return@execute
            lastProgress[t.id] = now
            manager.notify(id, progress(app, t))
            return@execute
        }
        lastProgress.remove(t.id)
        val uris = saved.remove(t.id).orEmpty()
        val failed = saveFailed.remove(t.id)
        val inAppFolder = savedInAppFolder.remove(t.id)
        manager.cancel(id)
        manager.notify(id, finished(app, t, uris, failed, inAppFolder))
    }

    fun onFileSaved(context: Context, id: String, path: String, name: String) = worker.execute {
        val stored = store(context.applicationContext, File(path), name)
        if (stored == null) {
            saveFailed.add(id)
            return@execute
        }
        if (stored.inAppFolder) savedInAppFolder.add(id)
        stored.uri?.let { saved.getOrPut(id) { mutableListOf() }.add(it to mimeType(name)) }
    }

    /**
     * Files fully received but never moved into Downloads (the app died first, or
     * the copy failed) would sit in the private folder for good, and take their
     * names there. Moves them now: call before the core starts, so none is still
     * being written.
     */
    fun moveLeftovers(context: Context) {
        val app = context.applicationContext
        val incoming = File(app.filesDir, "tawam/incoming")
        val leftovers = incoming.walkTopDown()
            .filter { it.isFile && !it.name.endsWith(PART_SUFFIX) }
            .toList()
        if (leftovers.isEmpty()) return
        worker.execute {
            val moved = leftovers.count { store(app, it, savedName(it.relativeTo(incoming).invariantSeparatorsPath)) != null }
            Log.i(TAG, "moved $moved of ${leftovers.size} leftover received file(s) into Downloads")
            // The folders they were in, deepest first; delete() leaves one that
            // isn't empty (holding a part, say).
            leftovers.flatMap { generateSequence(it.parentFile) { d -> d.parentFile }.takeWhile { d -> d != incoming } }
                .distinct()
                .sortedByDescending { it.path.length }
                .forEach { it.delete() }
        }
    }

    /** What a leftover at [path] under the incoming folder is called: without its desktop's folder. */
    private fun savedName(path: String): String = path.replaceFirst(DESKTOP_FOLDER, "")

    private class Stored(val uri: Uri?, val inAppFolder: Boolean)

    /**
     * Moves [file] into Download/Tawam as [name] ("Album/1.jpg" keeps its folder).
     * Null if it couldn't; [Stored.uri] is the content:// link Open needs, if any.
     */
    private fun store(context: Context, file: File, name: String): Stored? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            return moveToDownloads(context, file, name)?.let { Stored(it, inAppFolder = false) }
        }
        val inDownloads = canWriteDownloads(context)
        val target = moveToFolder(context, file, name, inDownloads) ?: return null
        // A file:// link would crash Open on Android 7+.
        return Stored(scan(context, target, mimeType(name)), inAppFolder = !inDownloads)
    }

    /** Android 8–9: whether Tawam may write to Download (asked for in Settings → Files). */
    fun canWriteDownloads(context: Context): Boolean =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q ||
            context.checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) ==
            PackageManager.PERMISSION_GRANTED

    /**
     * Copies [file] into Download/Tawam (keeping [name]'s folders), then deletes
     * it. MediaStore picks "name (1).ext" if the name is taken.
     */
    @android.annotation.TargetApi(Build.VERSION_CODES.Q)
    private fun moveToDownloads(context: Context, file: File, name: String): Uri? {
        val parts = name.split('/').filter { it.isNotEmpty() }
        val displayName = parts.lastOrNull() ?: file.name
        val folder = (listOf(Environment.DIRECTORY_DOWNLOADS, "Tawam") + parts.dropLast(1))
            .joinToString("/")
        val resolver = context.contentResolver
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, displayName)
            put(MediaStore.MediaColumns.MIME_TYPE, mimeType(displayName))
            put(MediaStore.MediaColumns.RELATIVE_PATH, folder)
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val uri = try {
            resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
        } catch (e: Exception) {
            Log.w(TAG, "can't make a Downloads entry", e)
            null
        } ?: return null
        return try {
            resolver.openOutputStream(uri)!!.use { out ->
                file.inputStream().use { it.copyTo(out, 256 * 1024) }
            }
            resolver.update(
                uri,
                ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) },
                null,
                null,
            )
            file.delete()
            uri
        } catch (e: Exception) {
            Log.w(TAG, "can't copy into Downloads", e)
            resolver.delete(uri, null, null)
            null
        }
    }

    /**
     * Android 8–9, where MediaStore can't place files: copies [file] into
     * Download/Tawam (or, without the storage permission, Tawam's own folder,
     * Android/data/app.tawam.mobile/files/Download/Tawam), keeping [name]'s
     * folders and never overwriting: "name (1).ext" if it's taken. Then deletes it.
     */
    @Suppress("DEPRECATION") // getExternalStoragePublicDirectory: the way on Android 9 and older.
    private fun moveToFolder(context: Context, file: File, name: String, inDownloads: Boolean): File? {
        val parts = name.split('/').filter { it.isNotEmpty() && it != "." && it != ".." }
        val root = if (inDownloads) {
            Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
        } else {
            context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS) ?: return null
        }
        val dir = parts.dropLast(1).fold(File(root, "Tawam")) { parent, part -> File(parent, part) }
        if (!dir.isDirectory && !dir.mkdirs()) {
            Log.w(TAG, "can't make the folder to save into")
            return null
        }
        val target = unusedName(dir, parts.lastOrNull() ?: file.name)
        return try {
            target.outputStream().use { out -> file.inputStream().use { it.copyTo(out, 256 * 1024) } }
            file.delete()
            target
        } catch (e: Exception) {
            Log.w(TAG, "can't copy into the folder", e)
            target.delete()
            null
        }
    }

    /** "photo.jpg", else "photo (1).jpg", "photo (2).jpg"… in [dir]. */
    private fun unusedName(dir: File, name: String): File {
        val first = File(dir, name)
        if (!first.exists()) return first
        val dot = name.lastIndexOf('.').takeIf { it > 0 } ?: name.length
        val (stem, ext) = name.substring(0, dot) to name.substring(dot)
        return generateSequence(1) { it + 1 }
            .map { File(dir, "$stem ($it)$ext") }
            .first { !it.exists() }
    }

    /** Has the media scanner list [file], so other apps see it; its content:// link, or null. */
    private fun scan(context: Context, file: File, mimeType: String): Uri? {
        var uri: Uri? = null
        val scanned = CountDownLatch(1)
        MediaScannerConnection.scanFile(context, arrayOf(file.path), arrayOf(mimeType)) { _, found ->
            uri = found
            scanned.countDown()
        }
        scanned.await(10, TimeUnit.SECONDS)
        return uri
    }

    private fun progress(context: Context, t: Transfer): Notification {
        val title = context.getString(
            if (t.incoming) R.string.receiving_from else R.string.sending_to,
            t.desktop,
        )
        val cancel = PendingIntent.getBroadcast(
            context,
            notificationId(t.id),
            Intent(context, CancelReceiver::class.java)
                .setAction(ACTION_CANCEL)
                .putExtra(EXTRA_ID, t.id),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val permille = if (t.total > 0) (t.done * 1000 / t.total).toInt() else 0
        return Notification.Builder(context, PROGRESS_CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_tawam)
            .setContentTitle(title)
            .setContentText(what(context, t))
            .setProgress(1000, permille, t.total <= 0)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .setCategory(Notification.CATEGORY_PROGRESS)
            .standalone("transfer-${t.id}")
            .addAction(
                Notification.Action.Builder(null, context.getString(R.string.cancel), cancel).build(),
            )
            .build()
    }

    private fun finished(
        context: Context,
        t: Transfer,
        uris: List<Pair<Uri, String>>,
        saveFailed: Boolean,
        inAppFolder: Boolean,
    ): Notification {
        val done = t.state == "done"
        val title = context.getString(
            when {
                !done -> R.string.transfer_stopped
                t.incoming -> R.string.received_from
                else -> R.string.sent_to
            },
            t.desktop,
        )
        val lines = listOfNotNull(
            what(context, t),
            t.detail.takeIf { it.isNotEmpty() },
            context.getString(R.string.save_failed).takeIf { saveFailed },
            context.getString(R.string.saved_in_app_folder).takeIf { inAppFolder },
        )
        val builder = Notification.Builder(context, if (done && t.incoming) DONE_CHANNEL else PROGRESS_CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_tawam)
            .setContentTitle(title)
            .setContentText(lines.joinToString(" · "))
            .setStyle(Notification.BigTextStyle().bigText(lines.joinToString("\n")))
            .setAutoCancel(true)
            .standalone("transfer-${t.id}")
        if (done && t.incoming && uris.isNotEmpty()) {
            val downloads = Intent(DownloadManager.ACTION_VIEW_DOWNLOADS)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            val open = if (uris.size == 1) {
                Intent(Intent.ACTION_VIEW)
                    .setDataAndType(uris[0].first, uris[0].second)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
            } else {
                downloads
            }
            val code = notificationId(t.id)
            val openPending = PendingIntent.getActivity(
                context, code, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            val downloadsPending = PendingIntent.getActivity(
                context, code + 1, downloads, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            builder.setContentIntent(openPending)
                .addAction(Notification.Action.Builder(null, context.getString(R.string.open), openPending).build())
                .addAction(
                    Notification.Action.Builder(
                        null, context.getString(R.string.show_downloads), downloadsPending,
                    ).build(),
                )
        } else if (done && !t.incoming) {
            // "Sent" is news for a moment, not something to keep.
            builder.setTimeoutAfter(5_000)
        }
        return builder.build()
    }

    /** "photo.jpg", or "photo.jpg and 2 more". */
    private fun what(context: Context, t: Transfer): String =
        if (t.files > 1) context.getString(R.string.and_more, t.name, t.files - 1) else t.name

    private fun mimeType(name: String): String {
        val ext = name.substringAfterLast('.', "").lowercase()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "application/octet-stream"
    }

    /** Stable per transfer, clear of the connection notification's ID. */
    private fun notificationId(transferId: String): Int = 1000 + (transferId.hashCode() and 0xffff) * 2

    private fun makeChannels(context: Context) {
        if (channelsMade) return
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(
                PROGRESS_CHANNEL,
                context.getString(R.string.transfers_channel),
                NotificationManager.IMPORTANCE_LOW,
            ).apply { description = context.getString(R.string.transfers_channel_description) },
        )
        manager.createNotificationChannel(
            NotificationChannel(
                DONE_CHANNEL,
                context.getString(R.string.files_channel),
                NotificationManager.IMPORTANCE_DEFAULT,
            ).apply { description = context.getString(R.string.files_channel_description) },
        )
        channelsMade = true
    }

    /** The Cancel button on a progress notification. */
    class CancelReceiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (intent.action != ACTION_CANCEL) return
            intent.getStringExtra(EXTRA_ID)?.let { TawamCore.cancelTransfer(it) }
        }
    }
}
