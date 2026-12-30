package io.unom.punktfunk

import android.content.pm.PackageManager
import android.hardware.display.DisplayManager
import android.view.Display
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowDisplayManager

/**
 * A screen you watch from a phone ([watched]): found past the size rule, given the picture and
 * the mode asked of the host, and mirrored once the player says so. `sdk = [36]`: see [OsdScaleTest].
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w411dp-h914dp-xxhdpi")
class WatchedDisplayTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val context get() = compose.activity
    private val dm get() = context.getSystemService(DisplayManager::class.java)
    private val own get() = dm.getDisplay(Display.DEFAULT_DISPLAY)

    private fun plugIn(qualifiers: String, flags: Int = Display.FLAG_PRESENTATION): Display =
        dm.getDisplay(ShadowDisplayManager.addDisplay(qualifiers)).also { shadowOf(it).setFlags(flags) }

    /** 1920×1080 at 240 dpi: 9 inches, past the 7-inch rule. */
    private fun glasses(flags: Int = Display.FLAG_PRESENTATION) = plugIn("w1280dp-h720dp-land-hdpi", flags)

    @Test
    fun aWatchedScreenTakesThePictureAndItsMode() {
        val glasses = glasses()
        assertEquals(true, watched(context, glasses))
        assertEquals(glasses.displayId, companionDisplay(context, dm)?.displayId)
        assertEquals(ScreenLayout.ON_WATCHED, displayLayout(context, glasses))
        assertEquals(glasses.displayId, pictureDisplay(context, own).displayId)
        assertEquals(true, pictureOnWatched(context))
        val (w, h, _) = nativeDisplayMode(context)
        assertEquals(1920 to 1080, w to h)
    }

    @Test
    fun mirroringIsKeptAndLeavesThePictureHere() {
        val glasses = glasses()
        CompanionMemory.keepLayout(context, glasses.name, ScreenLayout.MIRRORED)
        assertEquals(ScreenLayout.MIRRORED, displayLayout(context, glasses))
        assertEquals(own.displayId, pictureDisplay(context, own).displayId)
        assertEquals(false, pictureOnWatched(context))
        val (w, h, _) = nativeDisplayMode(context)
        assertEquals(own.mode.run { maxOf(physicalWidth, physicalHeight) to minOf(physicalWidth, physicalHeight) }, w to h)
    }

    /** Two displays may share a name, so a layout kept for a screen you hold never applies here. */
    @Test
    fun aLayoutKeptForAHeldScreenIsNotAWatchedOnes() {
        val glasses = glasses()
        for (kept in ScreenLayout.forHeld) {
            CompanionMemory.keepLayout(context, glasses.name, kept)
            assertEquals(ScreenLayout.ON_WATCHED, displayLayout(context, glasses))
        }
    }

    /** 1240×1080 at 420 dpi: 3.9 inches, a handheld's lower screen. */
    @Test
    fun aSmallScreenStaysOneYouHold() {
        val lower = plugIn("w472dp-h411dp-land-420dpi")
        assertEquals(false, watched(context, lower))
        assertEquals(ScreenLayout.PANEL, displayLayout(context, lower))
        CompanionMemory.keepLayout(context, lower.name, ScreenLayout.MIRRORED)
        assertEquals(ScreenLayout.PANEL, displayLayout(context, lower))
        assertEquals(false, pictureOnWatched(context))
    }

    /** With Dual screen off the pair does not exist: this screen answers as it does alone. */
    @Test
    fun withDualScreenOffThisScreenAnswers() {
        val alone = Triple(nativeDisplayMode(context), panelScreens(context), displayHdr(context))
        glasses()
        assertNotEquals(alone.second, panelScreens(context))
        assertEquals(
            alone,
            Triple(
                nativeDisplayMode(context, secondScreen = false),
                panelScreens(context, secondScreen = false),
                displayHdr(context, secondScreen = false),
            ),
        )
    }

    @Test
    fun aDisplayAndroidOffersToNobodyIsLeftAlone() {
        val display = glasses(flags = 0)
        assertEquals(false, watched(context, display))
        assertNull(companionDisplay(context, dm))
    }

    @Test
    fun aTvBoxWatchesNoSecondScreen() {
        shadowOf(context.packageManager).setSystemFeature(PackageManager.FEATURE_LEANBACK, true)
        assertEquals(false, watched(context, glasses()))
    }

    @Test
    fun theScreensActionStepsBetweenTheTwo() {
        assertEquals(ScreenLayout.MIRRORED, ScreenLayout.ON_WATCHED.next(ScreenLayout.forWatched))
        assertEquals(ScreenLayout.ON_WATCHED, ScreenLayout.MIRRORED.next(ScreenLayout.forWatched))
        assertEquals(true, ScreenLayout.ON_WATCHED.pictureOnSecond)
        assertEquals(false, ScreenLayout.MIRRORED.pictureOnSecond)
    }

    @Test
    fun aFreshPanelOpensOnTheAskedPage() {
        assertEquals(CompanionPage.TRACKPAD, CompanionMemory.page(context, CompanionPage.TRACKPAD))
        CompanionMemory.keep(context, CompanionPage.ACTIONS)
        assertEquals(CompanionPage.ACTIONS, CompanionMemory.page(context, CompanionPage.TRACKPAD))
    }
}
