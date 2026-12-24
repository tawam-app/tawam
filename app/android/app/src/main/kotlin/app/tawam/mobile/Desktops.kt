package app.tawam.mobile

// What Tawam decides about several paired desktops, kept free of Android so it
// can be tested on the JVM.

/** A paired desktop; [id] is its full device ID, [link] a TawamCore.LINK_*. */
data class Desktop(val id: String, val name: String, val link: Int) {
    val connected: Boolean get() = link == TawamCore.LINK_CONNECTED

    companion object {
        /** From the core's ID, name and link of each desktop in turn. */
        fun fromFields(fields: Array<String>): List<Desktop> =
            fields.toList().chunked(3) { (id, name, link) -> Desktop(id, name, link.toInt()) }
    }
}

/** Where to send something that goes to one desktop. */
sealed class Destination {
    object NonePaired : Destination()

    /** The desktop asked for isn't paired (any more): never another instead. */
    object Gone : Destination()

    data class One(val desktop: Desktop) : Destination()

    /** Ask the user, offering [desktops] in this order. */
    data class Ask(val desktops: List<Desktop>) : Destination()

    companion object {
        /**
         * [named] is the desktop already chosen, if one was; [last] the one last
         * sent to. Connected desktops are offered first, the last used on top of
         * those, and of the others.
         */
        fun of(paired: List<Desktop>, named: String?, last: String?): Destination = when {
            named != null -> paired.find { it.id == named }?.let { One(it) } ?: Gone
            paired.isEmpty() -> NonePaired
            paired.size == 1 -> One(paired[0])
            else -> Ask(paired.sortedWith(compareBy({ !it.connected }, { it.id != last })))
        }
    }
}

/** What the ongoing notification says about the links. */
sealed class LinkSummary {
    object Starting : LinkSummary()
    data class Connected(val desktop: Desktop) : LinkSummary()
    data class SomeConnected(val connected: Int, val paired: Int) : LinkSummary()
    data class Searching(val desktop: Desktop) : LinkSummary()
    object SearchingSeveral : LinkSummary()
    data class Refused(val desktop: Desktop) : LinkSummary()
    data class AllRefused(val paired: Int) : LinkSummary()

    companion object {
        fun of(desktops: List<Desktop>): LinkSummary {
            val connected = desktops.filter { it.connected }
            val only = desktops.singleOrNull()
            return when {
                connected.size == 1 -> Connected(connected[0])
                connected.size > 1 -> SomeConnected(connected.size, desktops.size)
                desktops.any { it.link == TawamCore.LINK_SEARCHING } ->
                    only?.let { Searching(it) } ?: SearchingSeveral
                desktops.any { it.link == TawamCore.LINK_REFUSED } ->
                    only?.let { Refused(it) } ?: AllRefused(desktops.size)
                else -> Starting
            }
        }
    }
}
