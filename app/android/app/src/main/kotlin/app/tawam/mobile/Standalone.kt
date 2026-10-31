package app.tawam.mobile

import android.app.Notification

/**
 * Shows the notification on its own. Android bundles an app's ungrouped
 * notifications under one header (Huawei from the second one), which would
 * hide a number to call or a request to share the screen behind the steady
 * "Connected" notice. A group of its own, with no summary, keeps it apart:
 * [key] names one notification ("link-3001") or one kind ("mirror").
 */
fun Notification.Builder.standalone(key: String): Notification.Builder = setGroup(key)
