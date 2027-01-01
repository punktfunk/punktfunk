package io.unom.punktfunk

import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.RingNav
import io.unom.punktfunk.kit.library.RunningGame
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The ring and its sheet under a pad, a finger and a TV remote, which has only the D-pad and OK.
 *  `sdk = [36]`: Robolectric's newest android-all. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class RingNavTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private var game: RunningGame? = null
    private var pad = true
    private var pointer = true
    private var capture = false
    private var sending = false
    private var layouts = 1
    private var host = emptyList<HostActions.Action>()
    private var mode = intArrayOf(1920, 1080, 60, 60_000)
    private var muted = false
    private val asked = mutableListOf<List<Int>>()
    private val state = RingState()
    private var cfg = OverlayConfig(List(6) { null })

    private val actions by lazy {
        RingActions(
            endStream = {}, disconnectLinger = {},
            touchMode = { TouchMode.TRACKPAD }, cycleTouchMode = {},
            keyboardGranted = { true }, keyboard = {}, textSupported = true, sendText = {},
            stats = { StatsVerbosity.OFF }, cycleStats = {},
            micAvailable = { true }, micMuted = { muted }, toggleMic = { muted = !muted },
            hostActions = { host }, invokeHost = {}, sendShortcut = {},
            padAvailable = { pad }, padShown = { false }, togglePad = {}, tapPadButton = {},
            pointerGranted = { pointer }, padMouseTarget = { if (pad) 1 else 0 }, padMouseMode = { 0 }, cyclePadMouse = {},
            audioMute = { 0 }, audioMuteLabel = { null }, toggleStreamMute = {},
            currentMode = { mode }, requestMode = { w, h, hz -> asked += listOf(w, h, hz) },
            pickFiles = {}, sending = { sending },
            streamedGame = { game },
            screenLayouts = { ScreenLayout.entries.take(layouts) },
            padTypeAvailable = { pad },
            pointerCapture = { capture },
        )
    }
    private val sheet get() = SheetContent(state, cfg, actions, ConsoleHaptics(null), compose.activity) {}

    private fun press(vararg n: RingNav, across: Int = 4) = n.forEach {
        navigate(it, state, sheet, across, cfg, actions, ConsoleHaptics(null), compose.activity) { _, _ -> }
    }

    private fun open() {
        state.nativeMode = intArrayOf(1920, 1080, 120, 120_000)
        state.committed = true
        state.highlight = 6
        press(RingNav.Confirm)
    }

    private fun ids(tab: SheetTab) = sheet.tiles(tab).map { it.id }
    private fun tile(tab: SheetTab, id: String) = sheet.tiles(tab).first { it.id == id }

    @Test
    fun upFromTwelveOrDownFromSixStepsIntoTheCentre() {
        press(RingNav.Up)
        assertEquals(0, state.highlight)
        press(RingNav.Up)
        assertEquals(6, state.highlight)
        press(RingNav.Down)
        assertEquals(3, state.highlight)
        press(RingNav.Down)
        assertEquals(6, state.highlight)
        // Elsewhere on the ring, Up and Down still jump to 12 and 6.
        press(RingNav.Right, RingNav.Right, RingNav.Up)
        assertEquals(0, state.highlight)
        press(RingNav.Left, RingNav.Down)
        assertEquals(3, state.highlight)
    }

    @Test
    fun aTabHoldsTheTilesTheStreamHasAUseFor() {
        assertEquals(listOf("end_stream", "disconnect_linger", "mic", "stream_mute", "send_files"), ids(SheetTab.STREAM))
        assertEquals(listOf(TILE_RESOLUTION, TILE_REFRESH, "stats"), ids(SheetTab.VIEW))
        assertEquals(listOf("keyboard", "touch_mode", "invert_scroll", "send_text"), ids(SheetTab.INPUT))
        assertEquals(listOf("guide", "qam", "pad_mouse", "pad_type", "pad"), ids(SheetTab.PAD))
        assertEquals("no empty tab", listOf(SheetTab.STREAM, SheetTab.VIEW, SheetTab.INPUT, SheetTab.PAD), sheet.tabs)

        game = RunningGame(appId = "steam:570", title = "Game", state = "running")
        sending = true
        layouts = 2
        capture = true
        host = listOf(HostActions.Action("power.sleep", "Sleep", danger = false, available = false, unavailableReason = "Held awake"))
        cfg = cfg.copy(shortcuts = listOf(Shortcut("a", "Task view", listOf("win", "tab"))))
        assertEquals(
            listOf("end_stream", "end_game", "disconnect_linger", "mic", "stream_mute", "send_files", "stop_sending"),
            ids(SheetTab.STREAM),
        )
        assertEquals(listOf(TILE_RESOLUTION, TILE_REFRESH, "stats", "swap_screens"), ids(SheetTab.VIEW))
        assertEquals(
            listOf("keyboard", "touch_mode", "invert_scroll", "mouse_mode", "release_input", "send_text"),
            ids(SheetTab.INPUT),
        )
        assertEquals(SheetTab.entries, sheet.tabs)
        val sleep = tile(SheetTab.HOST, "host:power.sleep")
        assertFalse(sleep.enabled)
        assertEquals("an action that is off says why", "Held awake", sleep.value)
        assertEquals("a named combination says its keys", "Win+Tab", tile(SheetTab.KEYS, "shortcut:a").value)
    }

    @Test
    fun aTileThatCannotBeUsedSaysWhy() {
        pad = false
        pointer = false
        assertTrue(sheet.tiles(SheetTab.PAD).none { it.enabled || it.value.isEmpty() || it.on })
        val invert = tile(SheetTab.INPUT, "invert_scroll")
        assertFalse(invert.enabled)
        invert.pick()
        assertEquals(invert.value, state.hint)
    }

    @Test
    fun aTileShowsItsStateAndAsksTwiceBeforeItEndsSomething() {
        open()
        assertTrue(tile(SheetTab.STREAM, "mic").on)
        tile(SheetTab.STREAM, "mic").pick()
        assertFalse(tile(SheetTab.STREAM, "mic").on)
        assertNull("the tile says it", state.hint)
        tile(SheetTab.STREAM, "end_stream").pick()
        assertEquals(compose.activity.getString(R.string.ring_press_again), tile(SheetTab.STREAM, "end_stream").value)
        assertTrue(state.committed)
        press(RingNav.NextTab)
        assertNull("another tab disarms it", state.armed)
        press(RingNav.PrevTab)
        tile(SheetTab.STREAM, "end_stream").pick()
        tile(SheetTab.STREAM, "end_stream").pick()
        assertFalse(state.committed)
    }

    @Test
    fun theShouldersTurnTheTabsAndSoDoesARemoteFromTheStrip() {
        open()
        assertEquals("end_stream", state.cursor)
        press(RingNav.NextTab)
        assertEquals(SheetTab.VIEW to TILE_RESOLUTION, sheet.tab to state.cursor)
        press(RingNav.PrevTab, RingNav.PrevTab)
        assertEquals("the last tab stands before the first", SheetTab.PAD, sheet.tab)
        press(RingNav.Up)
        assertEquals(SHEET_TABS, state.cursor)
        press(RingNav.Left)
        assertEquals(SheetTab.INPUT to SHEET_TABS, sheet.tab to state.cursor)
        press(RingNav.Right, RingNav.Down)
        assertEquals(SheetTab.PAD to "guide", sheet.tab to state.cursor)
        pad = false
        press(RingNav.PrevTab, RingNav.NextTab)
        assertEquals("no tile to stand on", SHEET_TABS, state.cursor)
    }

    @Test
    fun theCursorStaysOnItsTileWhenAnotherArrives() {
        open()
        press(RingNav.Right)
        assertEquals("disconnect_linger", state.cursor)
        game = RunningGame(appId = null, title = "Game", state = "running")
        press(RingNav.Right)
        assertEquals("mic", state.cursor)
        press(RingNav.Left, RingNav.Left)
        assertEquals("end_game", state.cursor)
        game = null
        press(RingNav.Right)
        assertEquals("its tile went away", "end_stream", state.cursor)
    }

    @Test
    fun aStepKeepsToItsRowAndAShortRowTakesTheCursor() {
        // Five tiles, three in a row.
        assertNull(gridStep(RingNav.Right, 2, 5, 3))
        assertNull(gridStep(RingNav.Left, 3, 5, 3))
        assertEquals(4, gridStep(RingNav.Down, 2, 5, 3))
        assertNull(gridStep(RingNav.Down, 3, 5, 3))
        assertNull(gridStep(RingNav.Right, 4, 5, 3))
        assertEquals(1, gridStep(RingNav.Up, 4, 5, 3))
        assertEquals("the tabs", -1, gridStep(RingNav.Up, 2, 5, 3))
    }

    @Test
    fun aModeIsPickedFromItsListInOneAsk() {
        open()
        press(RingNav.NextTab, RingNav.Confirm)
        assertEquals(TILE_RESOLUTION, state.opened)
        assertEquals(listOf(true, false, false), sheet.choices().map { it.on })
        assertEquals("the running one has the cursor", 0, state.choice)
        // The list takes every press, the shoulders too.
        press(RingNav.NextTab, RingNav.Up, RingNav.Left)
        assertEquals(SheetTab.VIEW to 0, sheet.tab to state.choice)
        press(RingNav.Confirm)
        assertNull(state.opened)
        assertEquals("the running one asks for nothing", emptyList<List<Int>>(), asked)
        press(RingNav.Confirm, RingNav.Down, RingNav.Down, RingNav.Confirm)
        assertEquals(listOf(listOf(1280, 720, 60)), asked)
        assertNull(state.opened)

        press(RingNav.Right, RingNav.Confirm)
        assertEquals("60 runs, 120 is the screen's own", listOf(false, true), sheet.choices().map { it.on })
        assertEquals(1, state.choice)
        press(RingNav.Up, RingNav.Confirm)
        assertEquals(listOf(1920, 1080, 120), asked.last())
        assertEquals(2, asked.size)
    }

    @Test
    fun backClosesTheListThenTheSheetThenTheRing() {
        open()
        press(RingNav.NextTab, RingNav.Confirm, RingNav.Back)
        assertNull(state.opened)
        assertTrue(state.sheet)
        press(RingNav.Back)
        assertFalse(state.sheet)
        assertTrue(state.committed)
        press(RingNav.Back)
        assertFalse(state.committed)
    }

    @Test
    fun theFactsNameTheModeAndWhatTheStatisticsMeasure() {
        assertEquals(listOf("4K", "120 Hz"), pictureFacts(compose.activity, intArrayOf(3840, 2160, 120, 120_000), null))
        assertEquals("1240×1080", pictureFacts(compose.activity, intArrayOf(1240, 1080, 60), null).first())
        assertEquals(emptyList<String>(), pictureFacts(compose.activity, intArrayOf(0, 0, 0), null))
    }

    /** On the narrowest sheet the last row starts below the fold, and a finger opens and picks. */
    @Test
    fun theTileUnderTheCursorIsOnTheSheetAndAFingerPicksAMode() {
        capture = true
        host = List(9) { HostActions.Action("act.$it", "Action $it", danger = false, available = true, unavailableReason = "") }
        val shape = SheetShape.of(360.dp, 640.dp)
        assertEquals(2 to 3, shape.across to shape.rows)
        open()
        compose.setContent { Box(Modifier.size(360.dp, 640.dp)) { RingSheet(state, sheet, shape, Modifier) } }
        compose.runOnIdle { state.tab = SheetTab.HOST; state.cursor = "host:act.0" }
        val first = compose.onNodeWithText("Action 0", substring = true).fetchSemanticsNode()
        val foot = first.positionInRoot.y + shape.grid.value * compose.density.density
        for (step in listOf(RingNav.Down, RingNav.Down, RingNav.Down, RingNav.Down)) {
            compose.runOnIdle { press(step, across = shape.across) }
            compose.waitForIdle()
            val on = compose.onNodeWithText("Action ${state.cursor!!.last()}", substring = true).fetchSemanticsNode()
            assertTrue("${state.cursor} above the tiles", on.positionInRoot.y >= first.positionInRoot.y - 1f)
            assertTrue("${state.cursor} below the tiles", on.positionInRoot.y + on.size.height <= foot + 1f)
        }
        assertEquals("host:act.8", state.cursor)

        val ctx = compose.activity
        compose.onNodeWithText(ctx.getString(SheetTab.VIEW.label)).performClick()
        compose.onNodeWithText(ctx.getString(R.string.ring_sheet_resolution), substring = true).performClick()
        compose.onNodeWithText("720p").performClick()
        compose.runOnIdle { assertEquals(listOf(listOf(1280, 720, 60)), asked) }
    }
}
