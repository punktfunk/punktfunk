package io.unom.punktfunk

import android.content.Context
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.CancelScheduleSend
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.ImportExport
import androidx.compose.material.icons.filled.Keyboard
import androidx.compose.material.icons.filled.Monitor
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.round
import androidx.compose.ui.unit.sp
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.RingNav
import io.unom.punktfunk.kit.SlotId
import kotlin.math.roundToInt

/*
 * The ring's sheet: everything the ring can do, as tabs of same-size tiles, with what plays over
 * them. Tabs, tiles and sizes are those of the shared console's stream menu (pf-console-ui, ring/).
 */

/** A tab of the sheet. */
internal enum class SheetTab(@StringRes val label: Int) {
    STREAM(R.string.ring_group_session),
    VIEW(R.string.ring_group_view),
    INPUT(R.string.ring_group_input),
    PAD(R.string.controls_group_pad),
    HOST(R.string.ring_group_host),
    KEYS(R.string.ring_group_shortcuts),
}

/** Where the pad's cursor is on the strip of tabs, in place of a tile's id. */
internal const val SHEET_TABS = "tabs"
internal const val TILE_RESOLUTION = "resolution"
internal const val TILE_REFRESH = "refresh"

/** What the sheet says over its tabs: the game over its host, or one of them alone, and what is
 *  known of the picture. */
class SheetHead(val title: String = "", val host: String = "", val facts: List<String> = emptyList())

/** What is known of the picture: its size and rate, then what it takes of the network and how late it
 *  is, which only running statistics measure. */
internal fun pictureFacts(ctx: Context, mode: IntArray, sample: StatsSample?): List<String> = buildList {
    val (w, h, hz) = mode
    if (w > 0 && h > 0) {
        add(if (w == 3840 && h == 2160) "4K" else sizePreset(w, h) ?: "$w×$h")
        add(ctx.getString(R.string.common_hz, hz.toString()))
    }
    // A whole number from 10 Mbit/s on, which stands still for longer.
    sample?.mbps?.takeIf { it > 0f }?.let { add(ctx.getString(R.string.common_mbits, (if (it < 10f) "%.1f" else "%.0f").format(it))) }
    sample?.e2eMs?.takeIf { it > 0f }?.let { add("${it.roundToInt().coerceAtLeast(1)} ms") }
}

/** One tile. [on] fills its chip, [ending] paints it red, and [pick] is OK or a tap on it. */
internal class SheetTile(
    val id: String,
    val label: String,
    val icon: ImageVector,
    /** What it is set to, or why it is off. */
    val value: String = "",
    val enabled: Boolean = true,
    val on: Boolean = false,
    val ending: Boolean = false,
    val pick: () -> Unit,
)

/** One value of the open tile; [on] is the one that runs. */
internal class SheetChoice(val label: String, val on: Boolean, val pick: () -> Unit)

/** What the sheet holds now. Read anew at each composition, since tiles come and go with the stream. */
internal class SheetContent(
    private val state: RingState,
    private val cfg: OverlayConfig,
    private val actions: RingActions,
    private val haptics: ConsoleHaptics,
    private val ctx: Context,
    private val requestText: () -> Unit,
) {
    val head: SheetHead get() = actions.sheetHead()
    private val native: IntArray get() = state.nativeMode ?: actions.currentMode()

    /** Every tab with a tile in it. */
    val tabs: List<SheetTab> get() = SheetTab.entries.filter { tiles(it).isNotEmpty() }

    /** The tab that shows. One that lost its tiles gives way to the first. */
    val tab: SheetTab get() = state.tab.takeIf { tiles(it).isNotEmpty() } ?: SheetTab.STREAM

    fun tiles(of: SheetTab = tab): List<SheetTile> = when (of) {
        SheetTab.STREAM -> listOfNotNull(
            slot(SlotId.EndStream),
            actions.streamedGame()?.let { slot(SlotId.EndGame) },
            slot(SlotId.DisconnectLinger),
            slot(SlotId.Mic),
            slot(SlotId.StreamMute),
            actions.pickFiles?.let { leaving("send_files", R.string.files_send, Icons.AutoMirrored.Filled.Send, it) },
            leaving("stop_sending", R.string.files_stop, Icons.Filled.CancelScheduleSend, actions.stopSending)
                .takeIf { actions.sending() },
        )
        SheetTab.VIEW -> listOfNotNull(
            choosing(TILE_RESOLUTION, R.string.ring_sheet_resolution, Icons.Filled.Monitor) { sizeName(it[0], it[1]) },
            choosing(TILE_REFRESH, R.string.ring_sheet_refresh, Icons.Filled.Refresh) { rateName(it[2]) },
            slot(SlotId.Stats),
            slot(SlotId.SwapScreens).takeIf { actions.screenLayouts().size > 1 },
        )
        SheetTab.INPUT -> listOfNotNull(
            slot(SlotId.Keyboard),
            slot(SlotId.TouchMode),
            invertScroll(),
            slot(SlotId.MouseMode).takeIf { actions.pointerCapture() },
            slot(SlotId.ReleaseInput).takeIf { actions.pointerCapture() },
            slot(SlotId.SendText),
        )
        SheetTab.PAD -> listOf(SlotId.Guide, SlotId.Qam, SlotId.PadMouse, SlotId.PadType, SlotId.Pad).map(::slot)
        SheetTab.HOST -> actions.hostActions().map { slot(SlotId.Host(it.id)) }
        SheetTab.KEYS -> cfg.shortcuts.map { slot(SlotId.Shortcut(it.id)) }
    }

    /** What the open tile can be set to; none while no tile is open. */
    fun choices(): List<SheetChoice> {
        val (w, h, hz) = actions.currentMode()
        val (nw, nh, nhz) = native
        return when (state.opened) {
            TILE_RESOLUTION -> sizeChoices(nw to nh, w to h).map { (cw, ch) ->
                choice(sizeName(cw, ch), cw == w && ch == h) { actions.requestMode(cw, ch, hz) }
            }
            TILE_REFRESH -> rateChoices(nhz, hz).map { choice(rateName(it), it == hz) { actions.requestMode(w, h, it) } }
            else -> emptyList()
        }
    }

    /** A ring slot as a tile, under the ring's own rules ([fireSlot]). */
    private fun slot(slot: SlotId): SheetTile {
        val s = spec(slot, cfg, actions, ctx)
        val on = when (slot) {
            SlotId.Mic -> !actions.micMuted()
            SlotId.StreamMute -> actions.audioMute() != 0
            SlotId.PadMouse -> actions.padMouseMode() != 0
            SlotId.Pad -> actions.padShown()
            else -> false
        }
        val value = when {
            !s.enabled -> s.reason
            state.armed == s.id -> ctx.getString(R.string.ring_press_again)
            // A key combination with a name says its keys under it.
            else -> s.chip?.takeIf { it != s.label } ?: s.state
        }
        return SheetTile(s.id, s.label, s.icon ?: Icons.Filled.Keyboard, value, s.enabled, s.enabled && on, s.armed) {
            fireSlot(s, slot, state, cfg, actions, haptics, ctx, requestText)
        }
    }

    private fun invertScroll(): SheetTile {
        val granted = actions.pointerGranted()
        val on = granted && actions.scrollInverted()
        val value = ctx.getString(
            when {
                !granted -> R.string.ring_pointer_not_allowed
                on -> R.string.ring_scroll_invert_on
                else -> R.string.ring_scroll_invert_off
            },
        )
        val label = ctx.getString(R.string.ring_sheet_invert_scroll)
        return SheetTile("invert_scroll", label, Icons.Filled.ImportExport, value, granted, on) {
            state.touch()
            if (granted) {
                haptics.tick()
                actions.toggleScrollInversion()
            } else {
                haptics.boundary()
                state.hint = value
            }
        }
    }

    /** A tile that closes the ring and does [act]. */
    private fun leaving(id: String, @StringRes label: Int, icon: ImageVector, act: () -> Unit) =
        SheetTile(id, ctx.getString(label), icon) {
            haptics.tick()
            state.close()
            act()
        }

    /** A tile that opens its [choices], the running one under the cursor. */
    private fun choosing(id: String, @StringRes label: Int, icon: ImageVector, value: (IntArray) -> String) =
        SheetTile(id, ctx.getString(label), icon, value(actions.currentMode())) {
            state.touch()
            haptics.tick()
            state.armed = null
            state.opened = id
            state.choice = choices().indexOfFirst { it.on }.coerceAtLeast(0)
        }

    /** The running value only closes the list: the host builds its picture anew for each ask. */
    private fun choice(label: String, on: Boolean, ask: () -> Unit) = SheetChoice(label, on) {
        state.touch()
        haptics.tick()
        state.opened = null
        if (!on) ask()
    }

    private fun sizeName(w: Int, h: Int): String = when {
        native[0] == w && native[1] == h -> ctx.getString(R.string.ring_sheet_native, w, h)
        else -> sizePreset(w, h) ?: "$w×$h"
    }

    private fun rateName(hz: Int): String = ctx.getString(R.string.common_hz, hz.toString())

    /** Shows [to], with no tile armed. */
    fun show(to: SheetTab) {
        state.touch()
        state.tab = to
        state.armed = null
    }

    /** The pad's cursor to the first tile that can be used, or to the tabs where none can. */
    fun land() {
        state.cursor = tiles().firstOrNull { it.enabled }?.id ?: SHEET_TABS
    }

    /**
     * One press of a pad or a remote, on tiles that stand [across] in a row. Up from the top row
     * reaches the tabs, where Left and Right turn them as the shoulders do anywhere: a remote has none.
     * An open list takes every press.
     */
    fun navigate(n: RingNav, across: Int) {
        // A grid, not a dial: the stick's six sectors fold onto its four directions.
        val ev = if (n is RingNav.Sector) sheetDir(n.slot) ?: return else n
        if (ev == RingNav.Back) {
            haptics.tick()
            return state.back()
        }
        val choices = choices()
        if (choices.isNotEmpty()) {
            // A finger may have opened the list, with no cursor on the sheet yet.
            state.cursor = state.opened
            val to = when (ev) {
                RingNav.Up -> state.choice - 1
                RingNav.Down -> state.choice + 1
                RingNav.Confirm -> return choices[state.choice.coerceIn(choices.indices)].pick()
                else -> -1
            }
            if (to in choices.indices) { state.choice = to; haptics.tick() } else haptics.boundary()
            return
        }
        val tiles = tiles()
        val at = tiles.indexOfFirst { it.id == state.cursor }
        val onTabs = state.cursor == SHEET_TABS
        when {
            ev == RingNav.PrevTab || (onTabs && ev == RingNav.Left) -> turn(-1, onTabs)
            ev == RingNav.NextTab || (onTabs && ev == RingNav.Right) -> turn(1, onTabs)
            ev == RingNav.Centre -> {}
            onTabs && ev == RingNav.Up -> haptics.boundary()
            // From the tabs, on the first press, or where the tile under the cursor went away.
            at < 0 -> { haptics.tick(); land() }
            ev == RingNav.Confirm -> tiles[at].pick()
            else -> when (val to = gridStep(ev, at, tiles.size, across)) {
                null -> haptics.boundary()
                else -> { state.cursor = if (to < 0) SHEET_TABS else tiles[to].id; haptics.tick() }
            }
        }
    }

    private fun turn(by: Int, onTabs: Boolean) {
        val all = tabs
        show(all[(all.indexOf(tab) + by).mod(all.size)])
        if (!onTabs) land()
        haptics.tick()
    }
}

/** Where a step [ev] from tile [at] of [count] leads with [across] in a row: a tile, -1 for the tabs
 *  over them, or null for nowhere. Down onto a shorter last row lands on its last tile. */
internal fun gridStep(ev: RingNav, at: Int, count: Int, across: Int): Int? = when (ev) {
    RingNav.Left -> (at - 1).takeIf { at % across > 0 }
    RingNav.Right -> (at + 1).takeIf { it % across > 0 && it < count }
    RingNav.Up -> (at - across).coerceAtLeast(-1)
    RingNav.Down -> minOf(at + across, count - 1).takeIf { it / across > at / across }
    else -> null
}

/** The stick's sector read as a direction for the sheet: 12 o'clock is up, 6 o'clock down, the
 *  right half of the ring right and the left half left. Neutral moves no cursor. */
private fun sheetDir(slot: Int?): RingNav? = when (slot) {
    null -> null
    0 -> RingNav.Up
    3 -> RingNav.Down
    1, 2 -> RingNav.Right
    else -> RingNav.Left
}

/** How the tiles stand: [across] in a row, room for [rows] of them, each [tile] high. A [narrow]
 *  sheet stands at the screen's foot. */
internal class SheetShape(val across: Int, val rows: Int, val tile: Dp, val narrow: Boolean = false) {
    val flat: Boolean get() = tile < 100.dp

    /** The room for tiles, the same on every tab. */
    val grid: Dp get() = tile * rows + SHEET_GAP * (rows - 1)

    companion object {
        /** The console's steps: a screen under 600 wide is narrow, one under 600 high is low. */
        fun of(width: Dp, height: Dp): SheetShape = when {
            width < 600.dp -> SheetShape(across = 2, rows = 3, tile = 120.dp, narrow = true)
            height < 600.dp -> SheetShape(across = 3, rows = 2, tile = 72.dp)
            else -> SheetShape(across = 4, rows = 2, tile = 120.dp)
        }
    }
}

private val SHEET_GAP = 8.dp
/** The sheet's edge to its tiles. Its corner is the tile's plus this. */
private val SHEET_INSET = 12.dp
private val TILE_CORNER = RoundedCornerShape(16.dp)
private val ICON_CORNER = RoundedCornerShape(11.dp)
private val LINE = 17.5.sp

private fun wash(alpha: Float) = Color.White.copy(alpha = alpha)

/** The pad's cursor, as the ring lights a disc. */
private fun Modifier.cursor(on: Boolean, shape: RoundedCornerShape) =
    if (on) border(2.dp, wash(0.8f), shape) else this

/** The sheet over the ring. The room for tiles never changes with the tab; what is more scrolls. */
@Composable
internal fun RingSheet(state: RingState, content: SheetContent, shape: SheetShape, modifier: Modifier) {
    val tab = content.tab
    val tiles = content.tiles(tab)
    val choices = content.choices()
    val places = remember { HashMap<String, LayoutCoordinates>() }
    Box(
        modifier
            .padding(if (shape.narrow) 8.dp else 16.dp)
            .widthIn(max = 736.dp)
            .fillMaxWidth()
            .background(Color.Black.copy(alpha = 0.78f), RoundedCornerShape(16.dp + SHEET_INSET))
            // A press between the tiles is no press on the scrim.
            .pointerInput(Unit) { detectTapGestures {} },
    ) {
        Column(Modifier.padding(SHEET_INSET), verticalArrangement = Arrangement.spacedBy(SHEET_INSET)) {
            Head(content.head, shape.narrow)
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                for (t in content.tabs) TabPill(stringResource(t.label), t == tab, t == tab && state.cursor == SHEET_TABS) { content.show(t) }
            }
            key(tab) {
                Column(
                    Modifier.weight(1f, fill = false).height(shape.grid).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(SHEET_GAP),
                ) {
                    for (row in tiles.chunked(shape.across)) {
                        Row(horizontalArrangement = Arrangement.spacedBy(SHEET_GAP)) {
                            for (tile in row) key(tile.id) {
                                Tile(
                                    tile, shape, opened = state.opened == tile.id,
                                    cursor = state.cursor == tile.id && choices.isEmpty(),
                                    Modifier.weight(1f).onGloballyPositioned { places[tile.id] = it },
                                )
                            }
                            repeat(shape.across - row.size) { Spacer(Modifier.weight(1f)) }
                        }
                    }
                }
            }
        }
        if (choices.isNotEmpty()) {
            // Over the whole sheet, so a press beside the list closes the list alone.
            Box(
                Modifier
                    .matchParentSize()
                    .clickable(remember { MutableInteractionSource() }, indication = null) { state.back() }
                    .layout { measurable, room ->
                        val p = measurable.measure(room.copy(minWidth = 0, minHeight = 0))
                        layout(room.maxWidth, room.maxHeight) {
                            // From the tile's corner, moved in where the list would leave the sheet.
                            val tile = places[state.opened]?.takeIf { it.isAttached }
                            val at = tile?.let { coordinates?.localPositionOf(it) }?.round() ?: IntOffset.Zero
                            p.place(
                                at.x.coerceAtMost(room.maxWidth - p.width).coerceAtLeast(0),
                                at.y.coerceAtMost(room.maxHeight - p.height).coerceAtLeast(0),
                            )
                        }
                    },
            ) {
                Choices(choices, state.choice.takeIf { state.cursor != null })
            }
        }
    }
}

@Composable
private fun Head(head: SheetHead, narrow: Boolean) {
    val facts = head.facts.joinToString(" · ")
    val known: @Composable () -> Unit = {
        if (facts.isNotEmpty()) Text(facts, color = wash(0.7f), fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
    val names = listOf(head.title, head.host).filter { it.isNotEmpty() }
    if (names.isEmpty() && facts.isEmpty()) return
    Row(Modifier.padding(horizontal = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            names.firstOrNull()?.let {
                Text(it, color = Color.White, fontSize = 21.sp, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            names.getOrNull(1)?.let {
                Text(it, color = wash(0.7f), fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            if (narrow) known()
        }
        if (!narrow) known()
    }
}

@Composable
private fun TabPill(label: String, current: Boolean, cursor: Boolean, onTap: () -> Unit) {
    val shape = RoundedCornerShape(18.dp)
    val view = remember { BringIntoViewRequester() }
    LaunchedEffect(current) { if (current) view.bringIntoView() }
    Box(
        Modifier
            .bringIntoViewRequester(view)
            .height(36.dp)
            .clip(shape)
            .background(wash(if (current) 0.14f else 0f))
            .cursor(cursor, shape)
            .clickable(onClick = onTap)
            .semantics { selected = current }
            .padding(horizontal = 16.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            label, color = wash(if (current) 1f else 0.7f), fontSize = 14.sp, fontWeight = FontWeight.SemiBold,
            maxLines = 1, softWrap = false,
        )
    }
}

@Composable
private fun Tile(tile: SheetTile, shape: SheetShape, opened: Boolean, cursor: Boolean, modifier: Modifier) {
    val view = remember { BringIntoViewRequester() }
    LaunchedEffect(cursor) { if (cursor) view.bringIntoView() }
    val box = modifier
        .bringIntoViewRequester(view)
        .height(shape.tile)
        .clip(TILE_CORNER)
        .background(wash(if (opened) 0.13f else 0.06f))
        .cursor(cursor, TILE_CORNER)
        .clickable(onClick = tile.pick)
        .padding(14.dp)
    val red = tile.ending && tile.enabled
    val chip: @Composable () -> Unit = {
        val (under, ink) = when {
            red -> RING_DANGER.copy(alpha = 0.16f) to RING_DANGER
            tile.on -> Color.White to Color.Black
            else -> wash(0.09f) to wash(if (tile.enabled) 0.92f else 0.35f)
        }
        Box(Modifier.size(36.dp).background(under, ICON_CORNER), contentAlignment = Alignment.Center) {
            Icon(tile.icon, contentDescription = null, tint = ink, modifier = Modifier.size(20.dp))
        }
    }
    // One text, so the label and the value share the three lines a tile has room for.
    val words: @Composable () -> Unit = {
        Text(
            buildAnnotatedString {
                withStyle(SpanStyle(wash(if (tile.enabled) 1f else 0.35f), 14.sp, FontWeight.SemiBold)) { append(tile.label) }
                if (tile.value.isNotEmpty()) {
                    append('\n')
                    // A tile that ends something has a value only while it waits for its second press.
                    val ink = if (red) RING_DANGER else wash(if (tile.enabled) 0.7f else 0.35f)
                    withStyle(SpanStyle(ink, 13.sp)) { append(tile.value) }
                }
            },
            lineHeight = LINE, maxLines = 3, overflow = TextOverflow.Ellipsis,
        )
    }
    if (shape.flat) {
        Row(box, horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            chip()
            words()
        }
    } else {
        Column(box, verticalArrangement = Arrangement.SpaceBetween) {
            chip()
            words()
        }
    }
}

/** The open tile's values, the running one checked, [cursor] the pad's row. */
@Composable
private fun Choices(choices: List<SheetChoice>, cursor: Int?) {
    val row = RoundedCornerShape(12.dp)
    Column(
        Modifier
            .width(260.dp)
            .clip(TILE_CORNER)
            .background(Color(0xFF383838))
            .verticalScroll(rememberScrollState())
            .padding(4.dp),
    ) {
        choices.forEachIndexed { i, c ->
            val view = remember { BringIntoViewRequester() }
            LaunchedEffect(cursor) { if (cursor == i) view.bringIntoView() }
            Row(
                Modifier
                    .bringIntoViewRequester(view)
                    .fillMaxWidth()
                    .height(44.dp)
                    .clip(row)
                    .cursor(cursor == i, row)
                    .clickable(onClick = c.pick)
                    .semantics { selected = c.on }
                    .padding(horizontal = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(c.label, color = Color.White, fontSize = 15.sp, maxLines = 1, modifier = Modifier.weight(1f))
                if (c.on) Icon(Icons.Filled.Check, contentDescription = null, tint = Color.White, modifier = Modifier.size(20.dp))
            }
        }
    }
}
