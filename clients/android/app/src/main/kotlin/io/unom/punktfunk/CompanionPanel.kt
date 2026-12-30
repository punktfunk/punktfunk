package io.unom.punktfunk

import android.content.Context
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Apps
import androidx.compose.material.icons.filled.Bedtime
import androidx.compose.material.icons.filled.Insights
import androidx.compose.material.icons.filled.Keyboard
import androidx.compose.material.icons.filled.SportsEsports
import androidx.compose.material.icons.filled.TouchApp
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.unom.punktfunk.components.SectionLabel
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.SlotId

/*
 * The companion panel (design/android-dual-screen.md §6): what the lower screen of a dual-screen
 * handheld shows while the picture has the other one. A rail on the physical left flips between
 * pages — the stats, the quick actions, a keyboard, a trackpad, the virtual controller — under a
 * header that says where this stream is. One composable for both shapes: the lower half of a
 * hinge, and a second display's Presentation.
 */

internal enum class CompanionPage(@StringRes val label: Int, val icon: ImageVector) {
    STATS(R.string.android_companion_stats, Icons.Filled.Insights),
    ACTIONS(R.string.android_companion_actions, Icons.Filled.Apps),
    KEYBOARD(R.string.android_companion_keyboard, Icons.Filled.Keyboard),
    TRACKPAD(R.string.android_companion_trackpad, Icons.Filled.TouchApp),
    PAD(R.string.android_companion_controller, Icons.Filled.SportsEsports),
}

/**
 * The pages a session offers: the keyboard needs its grant, the trackpad the pointer grant, the
 * controller a pad the host takes.
 */
internal fun companionPages(pointer: Boolean, pad: Boolean, keyboard: Boolean): List<CompanionPage> =
    CompanionPage.entries.filter {
        when (it) {
            CompanionPage.KEYBOARD -> keyboard
            CompanionPage.TRACKPAD -> pointer
            CompanionPage.PAD -> pad
            else -> true
        }
    }

/** Which screen of a pair holds the picture — or both (design/android-dual-screen.md §3). */
enum class ScreenLayout(@StringRes val label: Int) {
    /** The picture above, the panel below: the default. */
    PANEL(R.string.android_companion_layout_panel),

    /** The panel above, the picture below. */
    SWAPPED(R.string.android_companion_layout_swapped),

    /** One picture across both: its top half above, its bottom half below. */
    SPANNED(R.string.android_companion_layout_spanned),

    /** The picture on a screen you watch, the panel on this one: the default of that pair. */
    ON_WATCHED(R.string.android_companion_layout_watched),

    /** The picture on this screen, which Android copies to the screen you watch. No panel. */
    MIRRORED(R.string.android_companion_layout_mirrored);

    /** The second display alone holds the picture. */
    val pictureOnSecond: Boolean get() = this == SWAPPED || this == ON_WATCHED

    /** The layout after this one in [offered], wrapping; the first offered when this one is not. */
    fun next(offered: List<ScreenLayout>): ScreenLayout =
        if (offered.isEmpty()) this else offered[(offered.indexOf(this) + 1) % offered.size]

    companion object {
        /** What a second screen you hold offers, the default first. */
        val forHeld = listOf(PANEL, SWAPPED, SPANNED)

        /** What a screen you watch offers, the default first. */
        val forWatched = listOf(ON_WATCHED, MIRRORED)
    }
}

/** A library tag naming a two-screen console — a ROM manager's slug or name, spelled any way. */
internal fun twoScreenPlatform(tag: String?): Boolean =
    tag?.lowercase()?.filter { it.isLetterOrDigit() }?.let { it in TWO_SCREEN_TAGS } == true

private val TWO_SCREEN_TAGS = setOf(
    "nds", "nintendods", "3ds", "n3ds", "nintendo3ds", "new3ds", "newnintendo3ds", "wiiu", "nintendowiiu",
)

/** How the stats page shows the window: the graphs (the default), or the HUD's lines. */
internal enum class StatsView(@StringRes val label: Int) {
    GRAPHS(R.string.android_companion_view_graphs),
    TEXT(R.string.android_companion_view_text),
}

/**
 * The page and stats view the player last picked, whether the panel is black, and each pair's
 * layout, kept across streams.
 * The controller page is never kept: showing it connects a pad, and a stream must not connect
 * one on its own.
 */
internal object CompanionMemory {
    private const val PREFS = "punktfunk_companion"
    private const val PAGE = "page"
    private const val STATS_VIEW = "stats_view"
    private const val DARK = "dark"

    private fun prefs(context: Context) =
        context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    /** The page last picked, else [fresh]. */
    fun page(context: Context, fresh: CompanionPage = CompanionPage.STATS): CompanionPage {
        val name = prefs(context).getString(PAGE, null)
        return CompanionPage.entries.firstOrNull { it.name == name } ?: fresh
    }

    fun keep(context: Context, page: CompanionPage) {
        if (page != CompanionPage.PAD) prefs(context).edit().putString(PAGE, page.name).apply()
    }

    fun statsView(context: Context): StatsView {
        val name = prefs(context).getString(STATS_VIEW, null)
        return StatsView.entries.firstOrNull { it.name == name } ?: StatsView.GRAPHS
    }

    fun keepStatsView(context: Context, view: StatsView) {
        prefs(context).edit().putString(STATS_VIEW, view.name).apply()
    }

    fun dark(context: Context): Boolean = prefs(context).getBoolean(DARK, false)

    fun keepDark(context: Context, dark: Boolean) {
        prefs(context).edit().putBoolean(DARK, dark).apply()
    }

    /** The layout the pair [screen] names last had. A legacy `swap:` flag reads as SWAPPED. */
    fun layout(context: Context, screen: String): ScreenLayout {
        val p = prefs(context)
        val name = p.getString("layout:$screen", null)
        ScreenLayout.entries.firstOrNull { it.name == name }?.let { return it }
        return if (p.getBoolean("swap:$screen", false)) ScreenLayout.SWAPPED else ScreenLayout.PANEL
    }

    fun keepLayout(context: Context, screen: String, layout: ScreenLayout) {
        prefs(context).edit().putString("layout:$screen", layout.name).remove("swap:$screen").apply()
    }
}

/** The panel's header: the host and the title on one line, the picture's size and rate on the next. */
internal data class PanelHeader(val title: String, val detail: String = "")

/**
 * The actions page in three groups. Session: what this stream can do, in the sheet's order.
 * Host: the host's actions and the shortcuts. Leave: the ways out. Statistics and the keyboard
 * have pages of their own, and Send text needs an IME that the second display's unfocusable
 * window cannot take.
 */
private val SESSION_SLOTS = listOf(
    SlotId.Guide, SlotId.Qam, SlotId.TouchMode, SlotId.PadMouse, SlotId.PadType, SlotId.Pad,
    SlotId.SwapScreens, SlotId.Mic, SlotId.StreamMute,
)
private val EXIT_SLOTS = listOf(SlotId.DisconnectLinger, SlotId.EndStream)

/**
 * From this width a page lays out in two columns and the keyboard is a desktop one: the add-on's
 * 768 dp, a fold half; never a Thor's 472.
 */
internal val WIDE: Dp = 560.dp

/** The content's side padding: the rail carries its own on the left. */
private val PAGE_PADDING = PaddingValues(start = 4.dp, end = 16.dp)

/**
 * The panel. [page] is one of [pages]; the controller's rail item connects the virtual pad when
 * none is up, since picking it is the ask. [history] is the stats window the graphs draw and
 * [stats] its lines; [statsView] picks between them. [keys] takes the keyboard page's edges,
 * [trackpad] is the gesture handler its page runs, [pad] the virtual controller at its page's
 * size. Black, not the theme's surface: the panel is an OLED under a game. [dark] draws nothing
 * at all, until a touch.
 */
@Composable
internal fun CompanionPanel(
    pages: List<CompanionPage>,
    page: CompanionPage,
    onPage: (CompanionPage) -> Unit,
    dark: Boolean,
    onDark: (Boolean) -> Unit,
    header: PanelHeader,
    history: StatsHistory,
    stats: List<HudLine>,
    statsView: StatsView,
    onStatsView: (StatsView) -> Unit,
    tier: StatsVerbosity,
    onTier: (StatsVerbosity) -> Unit,
    cfg: OverlayConfig,
    actions: RingActions,
    haptics: ConsoleHaptics,
    keys: KeySink,
    trackpad: suspend PointerInputScope.() -> Unit,
    pad: @Composable (IntSize) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (dark) {
        val wake = stringResource(R.string.android_companion_wake_a11y)
        Box(
            modifier.fillMaxSize().background(Color.Black)
                .clickable(interactionSource = null, indication = null) {
                    haptics.tick()
                    onDark(false)
                }
                .semantics { contentDescription = wake },
        )
        return
    }
    Row(modifier.fillMaxSize().background(Color.Black)) {
        NavigationRail(containerColor = Color.Transparent) {
            Spacer(Modifier.height(8.dp))
            for (p in pages) {
                NavigationRailItem(
                    selected = p == page,
                    onClick = {
                        haptics.tick()
                        if (p == CompanionPage.PAD && !actions.padShown()) actions.togglePad()
                        onPage(p)
                    },
                    icon = { Icon(p.icon, contentDescription = null) },
                    label = { Text(stringResource(p.label)) },
                )
            }
            Spacer(Modifier.weight(1f))
            NavigationRailItem(
                selected = false,
                onClick = {
                    haptics.tick()
                    onDark(true)
                },
                icon = { Icon(Icons.Filled.Bedtime, contentDescription = null) },
                label = { Text(stringResource(R.string.android_companion_dark)) },
            )
            Spacer(Modifier.height(8.dp))
        }
        Column(Modifier.weight(1f).fillMaxHeight()) {
            Header(header)
            Box(Modifier.fillMaxWidth().weight(1f)) {
                when (page) {
                    CompanionPage.STATS -> StatsPage(history, stats, statsView, onStatsView, tier, onTier)
                    CompanionPage.ACTIONS -> ActionsPage(cfg, actions, haptics)
                    CompanionPage.KEYBOARD -> CompanionKeyboard(keys, haptics)
                    CompanionPage.TRACKPAD -> TrackpadPage(trackpad)
                    CompanionPage.PAD -> PadPage(actions, pad)
                }
            }
        }
    }
}

@Composable
private fun Header(h: PanelHeader) {
    Column(Modifier.fillMaxWidth().padding(PAGE_PADDING).padding(top = 12.dp, bottom = 8.dp)) {
        Text(
            h.title, style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.onSurface,
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        if (h.detail.isNotEmpty()) {
            Text(
                h.detail, style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/**
 * The window two ways: the graphs, or the HUD's lines at arm's length with the tier to pick —
 * two columns when wide. Never Off here.
 */
@Composable
private fun StatsPage(
    history: StatsHistory,
    lines: List<HudLine>,
    view: StatsView,
    onView: (StatsView) -> Unit,
    tier: StatsVerbosity,
    onTier: (StatsVerbosity) -> Unit,
) {
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val wide = maxWidth >= WIDE
        val columns = if (wide && lines.size > 3) 2 else 1
        Column(Modifier.fillMaxSize().padding(PAGE_PADDING)) {
            val views: @Composable () -> Unit = {
                SingleChoiceSegmentedButtonRow {
                    StatsView.entries.forEachIndexed { i, v ->
                        SegmentedButton(
                            selected = v == view,
                            onClick = { onView(v) },
                            shape = SegmentedButtonDefaults.itemShape(index = i, count = StatsView.entries.size),
                        ) { Text(stringResource(v.label), maxLines = 1) }
                    }
                }
            }
            val tiers: @Composable () -> Unit = {
                val all = listOf(StatsVerbosity.COMPACT, StatsVerbosity.NORMAL, StatsVerbosity.DETAILED)
                SingleChoiceSegmentedButtonRow {
                    all.forEachIndexed { i, t ->
                        SegmentedButton(
                            selected = t == tier,
                            onClick = { onTier(t) },
                            shape = SegmentedButtonDefaults.itemShape(index = i, count = all.size),
                        ) { Text(stringResource(statsVerbosityLabel(t)), maxLines = 1) }
                    }
                }
            }
            // The tier only matters to the text; beside the view switch where there is width, under it on a Thor.
            if (wide) {
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    views()
                    if (view == StatsView.TEXT) tiers()
                }
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    views()
                    if (view == StatsView.TEXT) tiers()
                }
            }
            Spacer(Modifier.height(12.dp))
            if (view == StatsView.GRAPHS) {
                StatsGraphs(history, wide, Modifier.padding(bottom = 12.dp))
            } else if (lines.isEmpty()) {
                Text(
                    stringResource(R.string.android_companion_stats_waiting),
                    style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            } else {
                Row(
                    Modifier.verticalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(24.dp),
                ) {
                    for (column in lines.chunked((lines.size + columns - 1) / columns)) {
                        Column(Modifier.weight(1f)) {
                            for (line in column) {
                                Text(
                                    line.text, color = roleColor(line.role), fontFamily = FontFamily.Monospace,
                                    fontSize = 14.sp, lineHeight = 20.sp, letterSpacing = 0.sp,
                                )
                            }
                            Spacer(Modifier.height(16.dp))
                        }
                    }
                }
            }
        }
    }
}

/** The ring's catalogue as tiles under group headers, fired through the ring's own rules: two presses to leave. */
@Composable
private fun ActionsPage(cfg: OverlayConfig, actions: RingActions, haptics: ConsoleHaptics) {
    val state = remember { RingState() }
    val ctx = textContext()
    ExpireRingHint(state)
    // End game only while this device's launch is on the stream: a dimmed tile says nothing.
    val endGame = listOfNotNull(SlotId.EndGame.takeIf { actions.streamedGame() != null })
    val host = actions.hostActions().map { SlotId.Host(it.id) } + cfg.shortcuts.map { SlotId.Shortcut(it.id) }
    val groups = listOf(
        ActionGroup("session", R.string.android_companion_group_session, SESSION_SLOTS),
        ActionGroup("host", R.string.android_companion_group_host, host),
        ActionGroup("leave", R.string.android_companion_group_leave, endGame + EXIT_SLOTS),
    ).filter { it.slots.isNotEmpty() }
    Box(Modifier.fillMaxSize()) {
        LazyVerticalGrid(
            GridCells.Adaptive(104.dp),
            contentPadding = PaddingValues(start = 4.dp, end = 16.dp, bottom = 56.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            for (group in groups) {
                item(key = "group:${group.id}", span = { GridItemSpan(maxLineSpan) }) {
                    Box(Modifier.padding(top = 8.dp)) { SectionLabel(stringResource(group.title)) }
                }
                items(group.slots, key = { it.id }) { slot ->
                    val s = spec(slot, cfg, actions, ctx)
                    ActionTile(s, armed = state.armed == s.id) { fireSlot(s, slot, state, cfg, actions, haptics, ctx) {} }
                }
            }
        }
        state.hint?.let {
            Text(
                it,
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(bottom = 12.dp)
                    .background(MaterialTheme.colorScheme.inverseSurface, MaterialTheme.shapes.small)
                    .padding(horizontal = 14.dp, vertical = 8.dp),
                color = MaterialTheme.colorScheme.inverseOnSurface,
                style = MaterialTheme.typography.bodyLarge,
            )
        }
    }
}

/** One header and its tiles; [id] keys the header in the grid, never the title. */
private class ActionGroup(val id: String, @StringRes val title: Int, val slots: List<SlotId>)

@Composable
private fun ActionTile(spec: SlotSpec, armed: Boolean, onTap: () -> Unit) {
    val scheme = MaterialTheme.colorScheme
    val armedState = stringResource(R.string.ring_armed_a11y)
    val (fill, tint) = when {
        armed -> scheme.errorContainer to scheme.onErrorContainer
        !spec.enabled -> scheme.surfaceVariant.copy(alpha = 0.45f) to scheme.onSurface.copy(alpha = 0.38f)
        else -> scheme.surfaceVariant to scheme.onSurfaceVariant
    }
    Surface(
        onClick = onTap,
        shape = MaterialTheme.shapes.large,
        color = fill,
        contentColor = tint,
        // One height for every tile, so a row never steps.
        modifier = Modifier
            .fillMaxWidth()
            .height(108.dp)
            .semantics {
                stateDescription = when {
                    armed -> armedState
                    !spec.enabled -> spec.reason
                    else -> spec.state
                }
            },
    ) {
        Column(
            Modifier.padding(10.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            when {
                spec.chip != null -> ChordKeycap(spec.chip, tint, 48.dp)
                spec.icon != null -> Icon(spec.icon, contentDescription = null, tint = tint, modifier = Modifier.size(28.dp))
            }
            Spacer(Modifier.height(6.dp))
            Text(
                spec.label, color = tint, style = MaterialTheme.typography.labelLarge, textAlign = TextAlign.Center,
                maxLines = 3, overflow = TextOverflow.Ellipsis,
            )
            if (spec.state.isNotEmpty()) {
                Text(spec.state, color = tint.copy(alpha = 0.7f), style = MaterialTheme.typography.labelMedium)
            }
        }
    }
}

/** The whole page is a touchpad for the host pointer, whatever touch mode the picture uses. */
@Composable
private fun TrackpadPage(input: suspend PointerInputScope.() -> Unit) {
    Surface(
        shape = MaterialTheme.shapes.large,
        color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.6f),
        modifier = Modifier
            .fillMaxSize()
            .padding(PAGE_PADDING)
            .padding(bottom = 16.dp)
            .pointerInput(Unit, input),
    ) {
        Box(contentAlignment = Alignment.Center) {
            Text(
                stringResource(R.string.android_companion_trackpad_hint),
                style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center, modifier = Modifier.padding(24.dp),
            )
        }
    }
}

/** The virtual controller at this page's size, or the way to bring it back once it was put away. */
@Composable
private fun PadPage(actions: RingActions, pad: @Composable (IntSize) -> Unit) {
    var size by remember { mutableStateOf(IntSize.Zero) }
    Box(Modifier.fillMaxSize().onSizeChanged { size = it }, contentAlignment = Alignment.Center) {
        if (actions.padShown()) {
            pad(size)
        } else {
            FilledTonalButton(onClick = { actions.togglePad() }) {
                Icon(Icons.Filled.SportsEsports, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text(stringResource(R.string.android_companion_show_controller))
            }
        }
    }
}
