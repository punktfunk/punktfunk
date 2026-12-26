package io.unom.punktfunk

import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.Say
import io.unom.punktfunk.kit.say
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The lines of `nativeNextFile` reach the screen as the sentence for what happened. */
class FileSendsTest {
    private fun said(line: String) = FileSends.event(line, "Studio")

    @Test
    fun `a send says how far it is, then where its files are or why they are not`() {
        val half = FileSends.Event(7, say(R.string.files_sending, "Studio", "50"), over = false)
        assertEquals(half, said("progress:7:150:300"))
        // A name keeps its colons: the count before it says where the folder's name starts.
        assertEquals(
            FileSends.Event(7, say(R.string.files_landed_one, "a:b.pdf", "Downloads", "Studio"), over = true),
            said("ended:7:done:1:7:a:b.pdfDownloads"),
        )
        assertEquals(
            Say.Plural(R.plurals.files_landed_many, 3, listOf(3, "Downloads", "Studio")),
            said("ended:7:done:3:5:a.pdfDownloads")?.say,
        )
        assertEquals(say(R.string.files_none), said("ended:7:done:0:0:")?.say)
        assertEquals(say(R.string.files_stopped), said("ended:7:stopped:0:0:")?.say)
        assertEquals(say(R.string.files_lost, "Studio"), said("ended:7:lost:0:0:")?.say)
        assertEquals(say(R.string.files_no_room, "Studio"), said("ended:7:4:0:0:")?.say)
        // A status this build has no sentence for reads as the host's failure.
        assertEquals(say(R.string.files_host_failed, "Studio"), said("ended:7:200:0:0:")?.say)
        assertNull(said("later:7"))
        assertNull(said("ended:7:done"))
    }

    @Test
    fun `progress is a whole percent and never past a hundred`() {
        fun percent(sent: Long, total: Long) = (FileSends.progress(sent, total, "Studio") as Say.Msg).args[1]
        assertEquals("33", percent(100, 300))
        assertEquals("100", percent(400, 300))
        assertEquals("100", percent(0, 0))
    }

    @Test
    fun `a picked file travels under one plain name`() {
        assertEquals("report.pdf", FileSends.wireName("report.pdf"))
        assertEquals("a_b_c", FileSends.wireName("a/b\nc"))
        assertEquals("file", FileSends.wireName(null))
        assertEquals("file", FileSends.wireName("  "))
    }
}
