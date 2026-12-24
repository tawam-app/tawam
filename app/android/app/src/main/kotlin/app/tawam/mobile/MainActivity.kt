package app.tawam.mobile

import android.Manifest
import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import androidx.core.content.pm.ShortcutManagerCompat
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

/** Hosts the Flutter UI and answers its Android-only requests (lib/src/system.dart). */
class MainActivity : FlutterActivity() {
    private companion object {
        const val PICK_FILES = 7
        const val ASK_PERMISSION = 8
        const val SEND_TO = "tawam.sendTo"
    }

    /** Waiting on Android's answer to "requestPermission". */
    private var asking: MethodChannel.Result? = null
    private var askingFor: String? = null

    private var multicastLock: WifiManager.MulticastLock? = null

    /** The desktop the files being picked go to, kept if the activity is recreated. */
    private var sendTo: String? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        sendTo = savedInstanceState?.getString(SEND_TO)
        super.onCreate(savedInstanceState)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putString(SEND_TO, sendTo)
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "app.tawam/system")
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    // Without it (Android 13+) the service still runs, but its
                    // status notification is hidden.
                    "requestNotificationPermission" -> {
                        requestNotificationPermission()
                        result.success(null)
                    }
                    "hasNotificationPermission" -> result.success(
                        Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
                            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
                            PackageManager.PERMISSION_GRANTED,
                    )
                    // "granted", "ask" or "blocked" (Permissions.kt).
                    "notificationState" -> result.success(Permissions.notificationState(this))
                    "openNotificationSettings" -> {
                        open(Permissions.notificationSettings(this))
                        result.success(null)
                    }
                    // "camera" or "sound": "granted", "ask" or "blocked".
                    "permissionState" -> {
                        val permission = Permissions.named(call.arguments as String)
                        if (permission == null) {
                            result.notImplemented()
                        } else {
                            result.success(Permissions.state(this, permission))
                        }
                    }
                    // Android's dialog, after Tawam's explanation; answers with
                    // the state after it.
                    "requestPermission" -> {
                        val permission = Permissions.named(call.arguments as String)
                        when {
                            permission == null -> result.notImplemented()
                            Permissions.state(this, permission) != Permissions.ASK || asking != null ->
                                result.success(Permissions.state(this, permission))
                            else -> {
                                asking = result
                                askingFor = permission
                                Permissions.markAsked(this, permission)
                                requestPermissions(arrayOf(permission), ASK_PERMISSION)
                            }
                        }
                    }
                    "holdMulticast" -> {
                        holdMulticast(call.arguments as Boolean)
                        result.success(null)
                    }
                    "isBatteryUnrestricted" -> result.success(
                        getSystemService(PowerManager::class.java)
                            .isIgnoringBatteryOptimizations(packageName),
                    )
                    "requestBatteryExemption" -> {
                        requestBatteryExemption()
                        result.success(null)
                    }
                    "hasNotificationAccess" -> result.success(TawamNotificationListener.hasAccess(this))
                    "requestNotificationAccess" -> {
                        TawamNotificationListener.accessSettings(this).firstOrNull { open(it) }
                        result.success(null)
                    }
                    // Android 13+ greys out notification access for apps installed
                    // from a file until "Allow restricted settings" here.
                    "openAppInfo" -> {
                        open(
                            Intent(
                                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                                Uri.parse("package:$packageName"),
                            ),
                        )
                        result.success(null)
                    }
                    // Android 8–9: saving received files into Download.
                    "canWriteDownloads" -> result.success(PhoneFiles.canWriteDownloads(this))
                    "requestWriteDownloads" -> {
                        if (!PhoneFiles.canWriteDownloads(this)) {
                            requestPermissions(arrayOf(Manifest.permission.WRITE_EXTERNAL_STORAGE), 1)
                        }
                        result.success(null)
                    }
                    "isControlServiceOn" -> result.success(ControlService.isEnabled(this))
                    "openAccessibilitySettings" -> {
                        open(ControlService.settingsIntent())
                        result.success(null)
                    }
                    // Also tells the desktop, on coming back from Android's screen.
                    "canSetBrightness" -> {
                        PhoneControls.report(this)
                        result.success(Settings.System.canWrite(this))
                    }
                    "openBrightnessSettings" -> {
                        open(
                            Intent(
                                Settings.ACTION_MANAGE_WRITE_SETTINGS,
                                Uri.parse("package:$packageName"),
                            ),
                        )
                        result.success(null)
                    }
                    "mayRestrictSettings" -> result.success(mayRestrictSettings())
                    "hasMakerSettings" -> result.success(PhoneMaker.screen(this) != null)
                    "openMakerSettings" -> result.success(PhoneMaker.screen(this)?.let { open(it) } ?: false)
                    "manufacturer" -> result.success(Build.MANUFACTURER.lowercase())
                    "networkInfo" -> result.success(networkInfo())
                    "openUrl" -> {
                        open(Intent(Intent.ACTION_VIEW, Uri.parse(call.arguments as String)))
                        result.success(null)
                    }
                    "shareText" -> {
                        val send = Intent(Intent.ACTION_SEND)
                            .setType("text/plain")
                            .putExtra(Intent.EXTRA_TEXT, call.argument<String>("text"))
                            .putExtra(Intent.EXTRA_SUBJECT, call.argument<String>("subject"))
                        open(Intent.createChooser(send, null))
                        result.success(null)
                    }
                    // Where the app keeps its own small files (appearance).
                    "filesDir" -> result.success(filesDir.absolutePath)
                    // Why the core didn't start, for the home screen; null if it did.
                    "startError" -> result.success(TawamCore.startError)
                    // The home screen's buttons: the window has focus, so the
                    // clipboard can be read.
                    "sendClipboard" -> {
                        PhoneClipboard.sendClipboardNow(this)
                        result.success(null)
                    }
                    "pickAndSendFiles" -> {
                        sendTo = call.argument<String>("desktop")
                        if (Destination.of(TawamCore.pairedDesktops(), sendTo, null) == Destination.Gone) {
                            DesktopChooser.toast(this, R.string.desktop_gone)
                            result.success(null)
                            return@setMethodCallHandler
                        }
                        val pick = Intent(Intent.ACTION_OPEN_DOCUMENT)
                            .addCategory(Intent.CATEGORY_OPENABLE)
                            .setType("*/*")
                            .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                        try {
                            @Suppress("DEPRECATION")
                            startActivityForResult(pick, PICK_FILES)
                        } catch (_: ActivityNotFoundException) {
                        }
                        result.success(null)
                    }
                    // A LinkSend (phone_core), as the iPhone answers.
                    "sendLink" -> {
                        val id = call.argument<String>("desktop")
                        val text = call.argument<String>("text").orEmpty()
                        val desktop = TawamCore.pairedDesktops().find { it.id == id }
                        if (desktop != null) {
                            result.success(PhoneLinks.sendLink(this, desktop, text))
                        } else {
                            DesktopChooser.toast(this, R.string.desktop_gone)
                            result.success(PhoneLinks.NOT_PAIRED)
                        }
                    }
                    "lastDesktop" -> result.success(LastDesktop.get(this))
                    else -> result.notImplemented()
                }
            }
    }

    // While Tawam is open, its clipboard goes to the desktop (Android only lets
    // the focused app read it).
    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) PhoneClipboard.sendIfChanged(this)
    }

    /** Files picked from the home screen go the way shared ones do (SendFilesActivity). */
    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != PICK_FILES || resultCode != RESULT_OK || data == null) return
        val uris = ArrayList<Uri>()
        val clip = data.clipData
        if (clip != null) {
            for (i in 0 until clip.itemCount) clip.getItemAt(i).uri?.let { uris.add(it) }
        } else {
            data.data?.let { uris.add(it) }
        }
        if (uris.isEmpty()) return
        // Without a named desktop, SendFilesActivity asks if there are several.
        startActivity(
            Intent(this, SendFilesActivity::class.java)
                .putExtra(ShortcutManagerCompat.EXTRA_SHORTCUT_ID, sendTo)
                .setAction(Intent.ACTION_SEND_MULTIPLE)
                .setType("*/*")
                .putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION),
        )
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode != ASK_PERMISSION) return
        val result = asking ?: return
        val permission = askingFor ?: return
        asking = null
        askingFor = null
        result.success(Permissions.state(this, permission))
    }

    override fun onDestroy() {
        holdMulticast(false)
        super.onDestroy()
    }

    private fun requestNotificationPermission() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val permission = Manifest.permission.POST_NOTIFICATIONS
        if (checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED) {
            Permissions.markAsked(this, permission)
            requestPermissions(arrayOf(permission), 0)
        }
    }

    /** While the pairing screen looks for desktops (mDNS); the service has its own lock. */
    private fun holdMulticast(hold: Boolean) {
        if (hold && multicastLock == null) {
            val wifi = applicationContext.getSystemService(WifiManager::class.java)
            multicastLock = wifi.createMulticastLock("tawam:pairing").apply {
                setReferenceCounted(false)
                acquire()
            }
        } else if (!hold) {
            multicastLock?.release()
            multicastLock = null
        }
    }

    // Tawam's core job is keeping a link open in the background, which is what
    // this request is for (Play policy: "connected device" companion apps).
    @SuppressLint("BatteryLife")
    private fun requestBatteryExemption() {
        val ask = Intent(
            Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
            Uri.parse("package:$packageName"),
        )
        if (!open(ask)) open(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
    }

    /**
     * For "Why isn't it connecting?": whether the phone is on Wi-Fi or Ethernet,
     * whether a VPN is on, and the local networks as `address/prefix`.
     */
    @Suppress("DEPRECATION") // allNetworks: there's no other way to list them all.
    /**
     * Whether Android may grey out notification access and accessibility for
     * Tawam ("restricted settings", Android 13+): installs that didn't come
     * from Play. Erring towards true only shows a hint that isn't needed.
     */
    private fun mayRestrictSettings(): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return false
        val installer = try {
            packageManager.getInstallSourceInfo(packageName).installingPackageName
        } catch (_: PackageManager.NameNotFoundException) {
            null
        }
        return installer != "com.android.vending"
    }

    private fun networkInfo(): Map<String, Any> {
        val connectivity = getSystemService(ConnectivityManager::class.java)
        var lan = false
        var vpn = false
        val subnets = mutableListOf<String>()
        for (network in connectivity.allNetworks) {
            val caps = connectivity.getNetworkCapabilities(network) ?: continue
            if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) {
                vpn = true
                continue
            }
            if (!caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) &&
                !caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)
            ) continue
            lan = true
            connectivity.getLinkProperties(network)?.linkAddresses?.forEach {
                val host = it.address.hostAddress?.substringBefore('%') ?: return@forEach
                subnets.add("$host/${it.prefixLength}")
            }
        }
        return mapOf("lan" to lan, "vpn" to vpn, "subnets" to subnets)
    }

    private fun open(intent: Intent): Boolean = try {
        startActivity(intent)
        true
    } catch (e: ActivityNotFoundException) {
        false
    }
}
