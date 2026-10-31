package app.tawam.mobile

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Brings the link back after a reboot or an app update. Receiving the
 * broadcast starts the process (and so the core, in [TawamApp]); this starts
 * the service while the broadcast still allows a foreground-service start.
 */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED ->
                if (TawamCore.isPaired()) TawamService.start(context)
        }
    }
}
