package app.tawam.mobile

import org.junit.Assert.assertEquals
import org.junit.Test

class DesktopsTest {
    private fun desktop(id: String, link: Int = TawamCore.LINK_SEARCHING) = Desktop(id, id.uppercase(), link)

    private fun connected(id: String) = desktop(id, TawamCore.LINK_CONNECTED)

    private fun refused(id: String) = desktop(id, TawamCore.LINK_REFUSED)

    @Test
    fun readsTheCoresFields() {
        val fields = arrayOf("a", "Desk", "2", "b", "Laptop", "1")
        assertEquals(
            listOf(Desktop("a", "Desk", TawamCore.LINK_CONNECTED), Desktop("b", "Laptop", TawamCore.LINK_SEARCHING)),
            Desktop.fromFields(fields),
        )
    }

    @Test
    fun aNamedDesktopThatIsNotPairedIsNeverReplaced() {
        assertEquals(Destination.Gone, Destination.of(listOf(connected("a")), "b", null))
        assertEquals(Destination.Gone, Destination.of(emptyList(), "b", null))
        assertEquals(Destination.Gone, Destination.of(listOf(connected("a")), "", null))
    }

    @Test
    fun asksOnlyWithSeveralAndNoneNamed() {
        val a = desktop("a")
        val b = desktop("b")
        assertEquals(Destination.NonePaired, Destination.of(emptyList(), null, null))
        assertEquals(Destination.One(a), Destination.of(listOf(a), null, null))
        assertEquals(Destination.One(b), Destination.of(listOf(a, b), "b", "a"))
    }

    @Test
    fun offersConnectedFirstAndTheLastUsedOnTop() {
        val away = desktop("away")
        val first = connected("first")
        val alsoAway = desktop("also-away")
        val second = connected("second")
        val paired = listOf(away, first, alsoAway, second)
        assertEquals(
            Destination.Ask(listOf(second, first, away, alsoAway)),
            Destination.of(paired, null, "second"),
        )
        assertEquals(
            Destination.Ask(listOf(first, second, alsoAway, away)),
            Destination.of(paired, null, "also-away"),
        )
    }

    @Test
    fun summarisesOneDesktop() {
        assertEquals(LinkSummary.Connected(connected("a")), LinkSummary.of(listOf(connected("a"))))
        assertEquals(LinkSummary.Searching(desktop("a")), LinkSummary.of(listOf(desktop("a"))))
        assertEquals(LinkSummary.Refused(refused("a")), LinkSummary.of(listOf(refused("a"))))
        assertEquals(LinkSummary.Starting, LinkSummary.of(emptyList()))
    }

    @Test
    fun summarisesSeveral() {
        assertEquals(
            LinkSummary.Connected(connected("b")),
            LinkSummary.of(listOf(desktop("a"), connected("b"))),
        )
        assertEquals(
            LinkSummary.SomeConnected(2, 3),
            LinkSummary.of(listOf(connected("a"), refused("b"), connected("c"))),
        )
        assertEquals(LinkSummary.SearchingSeveral, LinkSummary.of(listOf(refused("a"), desktop("b"))))
        assertEquals(LinkSummary.AllRefused(2), LinkSummary.of(listOf(refused("a"), refused("b"))))
    }
}
