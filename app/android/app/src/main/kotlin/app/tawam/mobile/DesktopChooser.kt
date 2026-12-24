package app.tawam.mobile

import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.view.View
import android.view.ViewGroup
import android.widget.ArrayAdapter
import android.widget.TextView
import android.widget.Toast
import java.util.WeakHashMap

/** Which desktop something shared goes to, asking if several are paired. Main thread only. */
object DesktopChooser {
    private val showing = WeakHashMap<Activity, AlertDialog>()

    /**
     * Calls [send] with the desktop [named], the only one, or the one the user
     * picks in a dialog over [activity]. Without one ([nonePaired], a named one
     * that's gone, or the dialog dismissed) calls [cancel] instead.
     */
    fun pick(
        activity: Activity,
        named: String?,
        nonePaired: Int,
        cancel: () -> Unit,
        send: (Desktop) -> Unit,
    ) {
        when (val to = Destination.of(TawamCore.pairedDesktops(), named, LastDesktop.get(activity))) {
            is Destination.One -> send(to.desktop)
            is Destination.Ask -> ask(activity, to.desktops, cancel, send)
            Destination.Gone -> {
                toast(activity, R.string.desktop_gone)
                cancel()
            }
            Destination.NonePaired -> {
                toast(activity, nonePaired)
                cancel()
            }
        }
    }

    /** Closes the dialog of an activity going away. */
    fun dismiss(activity: Activity) {
        showing.remove(activity)?.dismiss()
    }

    fun toast(context: Context, message: Int) =
        Toast.makeText(context, message, Toast.LENGTH_SHORT).show()

    private fun ask(
        activity: Activity,
        desktops: List<Desktop>,
        cancel: () -> Unit,
        send: (Desktop) -> Unit,
    ) {
        // The activity is invisible: the dialog brings its own look.
        val dialog = AlertDialog.Builder(activity, android.R.style.Theme_DeviceDefault_Dialog_Alert)
        val adapter = object : ArrayAdapter<Desktop>(
            dialog.context,
            android.R.layout.simple_list_item_2,
            android.R.id.text1,
            desktops,
        ) {
            override fun getView(position: Int, convertView: View?, parent: ViewGroup): View {
                val row = super.getView(position, convertView, parent)
                val desktop = desktops[position]
                row.findViewById<TextView>(android.R.id.text1).text = desktop.name
                row.findViewById<TextView>(android.R.id.text2).apply {
                    setText(R.string.choose_desktop_away)
                    visibility = if (desktop.connected) View.GONE else View.VISIBLE
                }
                return row
            }
        }
        showing[activity] = dialog
            .setTitle(R.string.choose_desktop)
            .setAdapter(adapter) { _, which -> send(desktops[which]) }
            .setOnCancelListener { cancel() }
            .show()
    }
}
