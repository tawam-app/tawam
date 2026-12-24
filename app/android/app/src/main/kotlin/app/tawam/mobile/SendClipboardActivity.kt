package app.tawam.mobile

import android.app.Activity
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Bundle

/**
 * Invisible: sends text or an image to the desktops and closes. Reached from the share
 * sheet ("Send to desktop", with the shared text: a link opens on one
 * desktop, asking which if several are paired, other text goes to every
 * desktop's clipboard) and from the quick-settings
 * tile and the connection notification (with nothing: it reads the clipboard
 * once its window has focus, the only time Android allows that).
 *
 * Other apps can reach it only through the share sheet: reading the clipboard
 * needs the unexported alias [readClipboard] names, so an app can't start it to
 * send whatever is on the clipboard (a password, say) to the desktop.
 */
class SendClipboardActivity : Activity() {
    private var done = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (intent?.action == Intent.ACTION_SEND) {
            // Shared text, not the clipboard, even once the window has focus.
            done = true
            PhoneLinks.share(this, intent.getStringExtra(Intent.EXTRA_TEXT), named = null, ::finishNow)
        } else if (componentName.className != READ_CLIPBOARD) {
            finishNow()
        }
    }

    override fun onDestroy() {
        DesktopChooser.dismiss(this)
        super.onDestroy()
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

    companion object {
        private const val READ_CLIPBOARD = "app.tawam.mobile.SendClipboardNow"

        /** Opens it to send the clipboard: for the tile and the connection notification. */
        fun readClipboard(context: Context): Intent =
            Intent().setComponent(ComponentName(context, READ_CLIPBOARD))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    }
}
