package io.unom.punktfunk

import android.content.Context
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import io.unom.punktfunk.kit.Gamepad
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * A full-control session on a two-screen device with no pad shown, whose actions land in [fired].
 * The screenshots use it too.
 */
internal fun fakeRingActions(fired: MutableList<String> = mutableListOf()) = RingActions(
    endStream = { fired += "end" },
    disconnectLinger = { fired += "linger" },
    touchMode = { TouchMode.TRACKPAD },
    cycleTouchMode = {},
    keyboardGranted = { true },
    keyboard = {},
    textSupported = true,
    sendText = {},
    stats = { StatsVerbosity.NORMAL },
    cycleStats = {},
    micAvailable = { true },
    micMuted = { false },
    toggleMic = {},
    hostActions = { emptyList() },
    invokeHost = {},
    sendShortcut = {},
    padAvailable = { true },
    padShown = { false },
    togglePad = { fired += "pad" },
    tapPadButton = { fired += "tap $it" },
    pointerGranted = { true },
    padMouseTarget = { 0 },
    padMouseMode = { 0 },
    cyclePadMouse = {},
    audioMute = { 0 },
    audioMuteLabel = { null },
    toggleStreamMute = {},
    currentMode = { intArrayOf(1920, 1080, 60) },
    requestMode = { _, _, _ -> },
    screenLayouts = { ScreenLayout.entries },
    cycleScreens = { fired += "screens" },
)

/**
 * The companion panel's contract: its tiles fire the ring's actions under the ring's rules, the
 * controller's tab connects the pad, and the pages follow the session's grants. `sdk = [36]`: see
 * [OsdScaleTest].
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class CompanionPanelTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val fired = mutableListOf<String>()
    private val keys = mutableListOf<Pair<Int, Boolean>>()

    private fun show(
        page: CompanionPage,
        statsView: StatsView = StatsView.TEXT,
        onStatsView: (StatsView) -> Unit = {},
        dark: Boolean = false,
        onDark: (Boolean) -> Unit = {},
        onPage: (CompanionPage) -> Unit = {},
    ) {
        compose.setContent {
            CompanionPanel(
                pages = CompanionPage.entries, page = page, onPage = onPage,
                dark = dark, onDark = onDark,
                header = PanelHeader("Living Room PC", "1920×1080 · 60 Hz"),
                history = StatsHistory.demo(), stats = emptyList(),
                statsView = statsView, onStatsView = onStatsView,
                tier = StatsVerbosity.NORMAL, onTier = {},
                cfg = OverlayConfig.platformDefault(), actions = fakeRingActions(fired),
                haptics = ConsoleHaptics(null), keys = { vk, down, _ -> keys += vk to down },
                trackpad = {}, pad = {},
            )
        }
    }

    @Test
    fun theRailTurnsThePanelBlack() {
        var dark: Boolean? = null
        show(CompanionPage.STATS, onDark = { dark = it })
        compose.onNodeWithText("Screen off").performClick()
        assertEquals(true, dark)
    }

    /** Nothing of the panel is drawn, and a touch brings it back without firing what lies there. */
    @Test
    fun aTouchWakesABlackPanel() {
        var dark: Boolean? = null
        show(CompanionPage.ACTIONS, dark = true, onDark = { dark = it })
        compose.onNodeWithText("Living Room PC").assertDoesNotExist()
        compose.onNodeWithText("Actions").assertDoesNotExist()
        compose.onNodeWithContentDescription("Show the panel").performClick()
        assertEquals(false, dark)
        assertEquals(emptyList<String>(), fired)
    }

    @Test
    fun theGraphsShowTheFiguresAndNoTier() {
        var picked: StatsView? = null
        show(CompanionPage.STATS, statsView = StatsView.GRAPHS, onStatsView = { picked = it })
        // The tile and the chart both say it; the legend names the two lines.
        compose.onAllNodesWithText("Frame rate").assertCountEquals(2)
        compose.onNodeWithText("received").assertExists()
        compose.onNodeWithText("Detailed").assertDoesNotExist()
        compose.onNodeWithText("Text").performClick()
        assertEquals(StatsView.TEXT, picked)
    }

    @Test
    fun theTextViewBringsTheTierAndTheViewIsRemembered() {
        show(CompanionPage.STATS, statsView = StatsView.TEXT)
        compose.onNodeWithText("Detailed").assertExists()
        assertEquals(StatsView.GRAPHS, CompanionMemory.statsView(compose.activity))
        CompanionMemory.keepStatsView(compose.activity, StatsView.TEXT)
        assertEquals(StatsView.TEXT, CompanionMemory.statsView(compose.activity))
    }

    @Test
    fun aKeyGoesDownAndUp() {
        show(CompanionPage.KEYBOARD)
        compose.onNodeWithText("a").performClick()
        assertEquals(listOf(0x41 to true, 0x41 to false), keys)
    }

    @Test
    fun aModifierHoldsUntilTheNextKeyLifts() {
        show(CompanionPage.KEYBOARD)
        compose.onAllNodesWithText("Shift")[0].performClick()
        assertEquals(listOf(0x10 to true), keys)
        compose.onNodeWithText("a").performClick()
        assertEquals(listOf(0x10 to true, 0x41 to true, 0x41 to false, 0x10 to false), keys)
    }

    @Test
    fun aSecondTapReleasesAModifier() {
        show(CompanionPage.KEYBOARD)
        compose.onAllNodesWithText("Ctrl")[0].performClick()
        compose.onAllNodesWithText("Ctrl")[0].performClick()
        assertEquals(listOf(0x11 to true, 0x11 to false), keys)
    }

    @Test
    fun theSymbolsKeyKeepsALatchedModifier() {
        show(CompanionPage.KEYBOARD)
        compose.onNodeWithText("Ctrl").performClick()
        compose.onNodeWithContentDescription("Symbols").performClick()
        compose.onNodeWithText("Esc").performClick()
        assertEquals(listOf(0x11 to true, 0x1B to true, 0x1B to false, 0x11 to false), keys)
        compose.onNodeWithContentDescription("Letters").performClick()
        compose.onNodeWithText("a").assertExists()
    }

    @Test
    fun theNarrowLayersHoldEveryKeyInRowsOfTenUnits() {
        val narrow = (LETTERS + SYMBOLS).flatten().map { it.vk }.toSet()
        assertTrue(narrow.containsAll(KEY_ROWS.flatten().map { it.vk }))
        for (row in LETTERS + SYMBOLS) assertEquals(10.0, row.sumOf { it.weight.toDouble() }, 0.001)
    }

    @Test
    fun aTileFiresTheRingsAction() {
        show(CompanionPage.ACTIONS)
        compose.onNodeWithText("Guide button").performClick()
        assertEquals(listOf("tap ${Gamepad.BTN_GUIDE}"), fired)
    }

    @Test
    fun endingTheStreamTakesTwoPresses() {
        show(CompanionPage.ACTIONS)
        compose.onNode(hasScrollAction()).performScrollToNode(hasText("End stream"))
        compose.onNodeWithText("End stream").performClick()
        assertEquals(emptyList<String>(), fired)
        compose.onNodeWithText("End stream").performClick()
        assertEquals(listOf("end"), fired)
    }

    @Test
    fun theScreensTileCyclesTheLayout() {
        show(CompanionPage.ACTIONS)
        compose.onNode(hasScrollAction()).performScrollToNode(hasText("Screens"))
        compose.onNodeWithText("Screens").performClick()
        assertEquals(listOf("screens"), fired)
    }

    @Test
    fun theControllerTabConnectsThePad() {
        var picked: CompanionPage? = null
        show(CompanionPage.STATS) { picked = it }
        compose.onNodeWithText("Controller").performClick()
        assertEquals(listOf("pad"), fired)
        assertEquals(CompanionPage.PAD, picked)
    }

    @Test
    fun pagesFollowTheGrants() {
        assertEquals(
            listOf(CompanionPage.STATS, CompanionPage.ACTIONS),
            companionPages(pointer = false, pad = false, keyboard = false),
        )
        assertEquals(
            listOf(CompanionPage.STATS, CompanionPage.ACTIONS, CompanionPage.KEYBOARD),
            companionPages(pointer = false, pad = false, keyboard = true),
        )
        assertEquals(CompanionPage.entries, companionPages(pointer = true, pad = true, keyboard = true))
    }

    @Test
    fun theControllerPageIsNeverRemembered() {
        val context = compose.activity
        CompanionMemory.keep(context, CompanionPage.ACTIONS)
        CompanionMemory.keep(context, CompanionPage.PAD)
        assertEquals(CompanionPage.ACTIONS, CompanionMemory.page(context))
    }

    @Test
    fun eachSecondScreenKeepsItsOwnLayout() {
        val context = compose.activity
        CompanionMemory.keepLayout(context, "Built-in Screen 2", ScreenLayout.SPANNED)
        assertEquals(ScreenLayout.SPANNED, CompanionMemory.layout(context, "Built-in Screen 2"))
        assertEquals(ScreenLayout.PANEL, CompanionMemory.layout(context, "HDMI Screen"))
        CompanionMemory.keepLayout(context, "Built-in Screen 2", ScreenLayout.PANEL)
        assertEquals(ScreenLayout.PANEL, CompanionMemory.layout(context, "Built-in Screen 2"))
    }

    @Test
    fun aSwapKeptBeforeLayoutsReadsAsThePictureBelow() {
        val context = compose.activity
        context.getSharedPreferences("punktfunk_companion", Context.MODE_PRIVATE)
            .edit().putBoolean("swap:Old Screen", true).commit()
        assertEquals(ScreenLayout.SWAPPED, CompanionMemory.layout(context, "Old Screen"))
        CompanionMemory.keepLayout(context, "Old Screen", ScreenLayout.PANEL)
        assertEquals(ScreenLayout.PANEL, CompanionMemory.layout(context, "Old Screen"))
    }

    @Test
    fun aTwoScreenConsoleIsKnownByAnySpelling() {
        for (tag in listOf("nds", "Nintendo DS", "3DS", "Nintendo 3DS", "New Nintendo 3DS", "wiiu", "Wii U")) {
            assertEquals(tag, true, twoScreenPlatform(tag))
        }
        for (tag in listOf(null, "", "steam", "Nintendo Switch", "gba")) {
            assertEquals(tag, false, twoScreenPlatform(tag))
        }
    }

    @Test
    fun aSpannedPictureAsksForTwoHalves() {
        val context = compose.activity
        val (w, h, hz) = nativeDisplayMode(context, spanned = false)
        assertEquals(Triple(w, 2 * h, hz), nativeDisplayMode(context, spanned = true))
    }

    @Test
    fun theCycleSkipsWhatThePairCannotBuild() {
        val two = listOf(ScreenLayout.PANEL, ScreenLayout.SWAPPED)
        assertEquals(ScreenLayout.SWAPPED, ScreenLayout.PANEL.next(two))
        assertEquals(ScreenLayout.PANEL, ScreenLayout.SWAPPED.next(two))
        assertEquals(ScreenLayout.PANEL, ScreenLayout.SPANNED.next(two))
        assertEquals(ScreenLayout.PANEL, ScreenLayout.PANEL.next(emptyList()))
    }
}
