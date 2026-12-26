package io.unom.punktfunk

import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import androidx.compose.ui.unit.width
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The size of the drawn panel. `sdk = [36]`: see [OsdScaleTest]. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], qualifiers = "w900dp-h900dp-mdpi")
class StatsOverlayTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val vectors = statsPanelVectors().mapValues { decodeStatsPanel(it.value)!! }
    private var panel by mutableStateOf(vectors.getValue("normal-standard"))
    private var room by mutableStateOf(DpSize(800.dp, 800.dp))

    private fun show() = compose.setContent {
        Box(Modifier.requiredSize(room)) {
            StatsOverlay(panel, Alignment.TopStart, Modifier.testTag("panel"))
        }
    }

    private fun size() = compose.onNodeWithTag("panel").getUnclippedBoundsInRoot().run { DpSize(width, height) }

    @Test
    fun aNarrowScreenShrinksThePanelWhole() {
        panel = vectors.getValue("detailed-advanced")
        show()
        val full = size()
        room = DpSize(336.dp, 776.dp)
        compose.waitForIdle()
        val small = size()
        assertEquals(336f, small.width.value, 1f)
        assertEquals(full.height / full.width, small.height / small.width, 0.01f)
        // The last column keeps its place in the panel, so nothing wrapped or fell off.
        val rtt = compose.onNodeWithText("rtt").getUnclippedBoundsInRoot()
        assertTrue("$rtt in $small", rtt.right < small.width && rtt.bottom < small.height)
        room = DpSize(800.dp, 200.dp)
        compose.waitForIdle()
        assertEquals(200f, size().height.value, 1f)
    }

    /** A panel that grew with its numbers would twitch over the picture once a second. */
    @Test
    fun aNumberNeverResizesThePanel() {
        show()
        for (name in listOf("normal-standard", "normal-advanced", "detailed-standard", "detailed-advanced")) {
            fun with(number: (String) -> String) = (vectors.getValue(name) as StatsPanel.Grid).run {
                copy(
                    columns = columns.map { column ->
                        column.map { s -> s.copy(rows = s.rows.map { it.copy(value = number(it.value)) }) }
                    },
                )
            }
            panel = with { "0.0" }
            compose.waitForIdle()
            val quiet = size()
            panel = with { "188.8" }
            compose.waitForIdle()
            assertEquals(name, quiet, size())
        }
    }
}
