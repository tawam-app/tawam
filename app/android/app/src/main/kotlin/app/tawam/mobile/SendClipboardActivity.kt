package app.tawam.mobile

import android.app.Activity
import android.content.Intent
import android.os.Bundle

/**
 * Invisible: sends text or an image to the desktop and closes. Reached from the share
 * sheet ("Send to desktop", with the shared text: a link opens on the
 * desktop, other text goes to its clipboard) and from the quick-settings
 * tile and the connection notification (with nothing: it reads the clipboard
 * once its window has focus, the only time Android allows that).
 */
class SendClipboardActivity : Activity() {
    private var done = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (intent?.action == Intent.ACTION_SEND) {
            PhoneLinks.share(this, intent.getStringExtra(Intent.EXTRA_TEXT))
            finishNow()
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus && !done) {
            PhoneClipboard.sendClipboardNow(this)
            finishNow()
        }
    }

    private fun finishNow() {
        done = true
        finish()
        @Suppress("DEPRECATION")
        overridePendingTransition(0, 0)
    }
}
