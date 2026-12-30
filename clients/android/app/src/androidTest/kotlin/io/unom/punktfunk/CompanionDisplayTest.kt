package io.unom.punktfunk

import android.hardware.display.DisplayManager
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.view.Display
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.ViewRootForTest
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import io.unom.punktfunk.kit.SessionEndClass
import io.unom.punktfunk.models.ActiveSession
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Shape (b) of design/android-dual-screen.md on a simulated second screen the size of an Ayn Thor's
 * lower one: the companion panel comes up there as a Presentation with the stream, its tiles reach
 * the session, it trades screens with the picture, and it leaves with the stream. Over a ZERO
 * handle, as [StreamScreenTest].
 */
@RunWith(AndroidJUnit4::class)
class CompanionDisplayTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val ended = mutableListOf<SessionEndClass>()

    private fun shell(cmd: String) {
        val out = InstrumentationRegistry.getInstrumentation().uiAutomation.executeShellCommand(cmd)
        ParcelFileDescriptor.AutoCloseInputStream(out).use { it.readBytes() }
    }

    @Before
    fun attachASecondScreen() {
        shell("settings put global overlay_display_devices 1240x1080/420")
        val dm = compose.activity.getSystemService(DisplayManager::class.java)
        val deadline = SystemClock.uptimeMillis() + 5_000
        while (dm.displays.size < 2 && SystemClock.uptimeMillis() < deadline) SystemClock.sleep(100)
        forgetSwap()
    }

    @After
    fun detachIt() {
        forgetSwap()
        shell("settings delete global overlay_display_devices")
    }

    private fun second(): Display {
        val dm = compose.activity.getSystemService(DisplayManager::class.java)
        return requireNotNull(companionDisplay(compose.activity, dm)) { "no second screen came up" }
    }

    private fun forgetSwap() {
        val dm = compose.activity.getSystemService(DisplayManager::class.java)
        companionDisplay(compose.activity, dm)?.let { CompanionMemory.keepLayout(compose.activity, it.name, ScreenLayout.PANEL) }
    }

    /** The display whose window draws the panel's Actions tab. */
    private fun panelDisplay(): Int? = compose.onAllNodesWithText("Actions").fetchSemanticsNodes()
        .singleOrNull()?.let { (it.root as? ViewRootForTest)?.view?.display?.displayId }

    /** Swaps the simulated second screen for one of [spec], `WxH/dpi`, and waits for it. */
    private fun attach(spec: String): Display? {
        val dm = compose.activity.getSystemService(DisplayManager::class.java)
        shell("settings delete global overlay_display_devices")
        var deadline = SystemClock.uptimeMillis() + 5_000
        while (dm.displays.size > 1 && SystemClock.uptimeMillis() < deadline) SystemClock.sleep(100)
        shell("settings put global overlay_display_devices $spec")
        deadline = SystemClock.uptimeMillis() + 5_000
        while (dm.displays.size < 2 && SystemClock.uptimeMillis() < deadline) SystemClock.sleep(100)
        return companionDisplay(compose.activity, dm)
    }

    /**
     * A 1080p panel at the 160 dpi default — what a USB-C add-on with no EDID size reports —
     * is a screen you hold on a handheld; the same panel at 120 dpi, 18″, is one you watch.
     */
    @Test
    fun aSizelessPanelIsHeldAndATvIsWatched() {
        assertEquals(false, attach("1920x1080/160")?.let { watched(compose.activity, it) })
        assertEquals(true, attach("1920x1080/120")?.let { watched(compose.activity, it) })
    }

    /** 1920×1080 at 240 dpi is 9 inches, a screen you watch: the panel stays here until it mirrors. */
    @Test
    fun aWatchedScreenTakesThePictureAndMirroringDropsThePanel() {
        val second = requireNotNull(attach("1920x1080/240")) { "no second screen came up" }
        CompanionMemory.keepLayout(compose.activity, second.name, ScreenLayout.ON_WATCHED)
        val own = compose.activity.display!!
        compose.setContent {
            StreamScreen(ActiveSession(handle = 0L, settings = Settings(), clipboardSync = false), hinge = null) { ended += it }
        }
        compose.waitUntil(5_000) { panelDisplay() == own.displayId }
        assertEquals(second.displayId, pictureDisplay(compose.activity, own).displayId)
        compose.onNodeWithText("Actions").performClick()

        compose.onNodeWithText("Screens").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Actions").fetchSemanticsNodes().isEmpty() }
        assertEquals(ScreenLayout.MIRRORED, CompanionMemory.layout(compose.activity, second.name))
        assertEquals(own.displayId, pictureDisplay(compose.activity, own).displayId)
        assertEquals(emptyList<SessionEndClass>(), ended)
    }

    @Test
    fun thePanelComesUpOnTheSecondScreenAndLeavesWithTheStream() {
        var streaming by mutableStateOf(true)
        compose.setContent {
            if (streaming) {
                StreamScreen(ActiveSession(handle = 0L, settings = Settings(), clipboardSync = false), hinge = null) { ended += it }
            }
        }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Actions").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Actions").performClick()
        // A small screen composes the leave tiles only once the grid is scrolled to them.
        compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText("End stream"))
        compose.onNodeWithText("End stream").performClick()
        compose.waitForIdle()
        assertEquals(emptyList<SessionEndClass>(), ended)
        compose.onNodeWithText("End stream").performClick()
        compose.waitForIdle()
        assertEquals(listOf(SessionEndClass.LOCAL), ended)

        streaming = false
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Actions").fetchSemanticsNodes().isEmpty() }
    }

    @Test
    fun swappingTradesTheScreensAndThePairKeepsIt() {
        val second = second()
        val own = compose.activity.display!!.displayId
        compose.setContent {
            StreamScreen(ActiveSession(handle = 0L, settings = Settings(), clipboardSync = false), hinge = null) { ended += it }
        }
        compose.waitUntil(5_000) { panelDisplay() == second.displayId }
        compose.onNodeWithText("Actions").performClick()

        compose.onNodeWithText("Screens").performClick()
        compose.waitUntil(5_000) { panelDisplay() == own }
        assertEquals(ScreenLayout.SWAPPED, CompanionMemory.layout(compose.activity, second.name))
        assertEquals(second.displayId, pictureDisplay(compose.activity, compose.activity.display!!).displayId)

        // Across both: no panel on either screen, and the pair is spanned for the next connect.
        compose.onNodeWithText("Screens").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Actions").fetchSemanticsNodes().isEmpty() }
        assertEquals(ScreenLayout.SPANNED, CompanionMemory.layout(compose.activity, second.name))
        assertEquals(true, pictureSpanned(compose.activity))
        assertEquals(emptyList<SessionEndClass>(), ended)
    }
}
