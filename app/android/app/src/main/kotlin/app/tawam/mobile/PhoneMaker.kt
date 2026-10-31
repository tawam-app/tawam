package app.tawam.mobile

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager

/**
 * Phone makers' own background limits, on top of Android's battery
 * optimization: EMUI's "App launch", MIUI's "Autostart", Samsung's sleeping
 * apps and the like. They pause or freeze Tawam even when Android lets it run,
 * and no app can check or change them, so Tawam can only open the screen and
 * say what to turn on. Screens from dontkillmyapp.com; each is offered only if
 * it exists on this phone (packages listed in the manifest's <queries>).
 */
object PhoneMaker {
    private val screens = listOf(
        // Huawei, Honor: Battery → App launch (EMUI 8+), older "Protected apps".
        "com.huawei.systemmanager" to "com.huawei.systemmanager.startupmgr.ui.StartupNormalAppListActivity",
        "com.huawei.systemmanager" to "com.huawei.systemmanager.appcontrol.activity.StartupAppControlActivity",
        "com.huawei.systemmanager" to "com.huawei.systemmanager.optimize.process.ProtectActivity",
        "com.hihonor.systemmanager" to "com.hihonor.systemmanager.startupmgr.ui.StartupNormalAppListActivity",
        // Xiaomi, Redmi, POCO: Autostart.
        "com.miui.securitycenter" to "com.miui.permcenter.autostart.AutoStartManagementActivity",
        // Oppo, Realme, OnePlus (ColorOS): startup manager.
        "com.coloros.safecenter" to "com.coloros.safecenter.permission.startup.StartupAppListActivity",
        "com.coloros.safecenter" to "com.coloros.safecenter.startupapp.StartupAppListActivity",
        "com.oppo.safe" to "com.oppo.safe.permission.startup.StartupAppListActivity",
        "com.oneplus.security" to "com.oneplus.security.chainlaunch.view.ChainLaunchAppListActivity",
        // Vivo: background start-up.
        "com.vivo.permissionmanager" to "com.vivo.permissionmanager.activity.BgStartUpManagerActivity",
        "com.iqoo.secure" to "com.iqoo.secure.ui.phoneoptimize.AddWhiteListActivity",
        // Samsung: battery, where "Never sleeping apps" is.
        "com.samsung.android.lool" to "com.samsung.android.sm.battery.ui.BatteryActivity",
        "com.samsung.android.sm" to "com.samsung.android.sm.ui.battery.BatteryActivity",
        // Asus: auto-start manager.
        "com.asus.mobilemanager" to "com.asus.mobilemanager.autostart.AutoStartActivity",
    )

    /** The first of the maker's screens this phone has, if any. */
    fun screen(context: Context): Intent? = screens.asSequence()
        .map { (pkg, cls) ->
            Intent().setComponent(ComponentName(pkg, cls)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        .firstOrNull { intent ->
            context.packageManager.resolveActivity(intent, PackageManager.MATCH_DEFAULT_ONLY) != null
        }
}
