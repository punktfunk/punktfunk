package io.unom.punktfunk.screenshots

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BlendMode
import androidx.compose.foundation.Image
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlin.math.sin
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.Shader
import android.graphics.Typeface
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.Drawable
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.BatteryFull
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.SignalCellular4Bar
import androidx.compose.material.icons.filled.Wifi
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBarDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.unit.IntSize
import io.unom.punktfunk.ConsoleHaptics
import io.unom.punktfunk.OverlayConfig
import io.unom.punktfunk.RingOverlay
import io.unom.punktfunk.RingState
import io.unom.punktfunk.fakeRingActions
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import io.unom.punktfunk.R
import io.unom.punktfunk.BrandDark
import io.unom.punktfunk.ConnectModal
import io.unom.punktfunk.ConnectPhase
import io.unom.punktfunk.OsdScaled
import coil3.ImageLoader
import coil3.asImage
import coil3.test.FakeImageLoaderEngine
import io.unom.punktfunk.AddHostSheet
import io.unom.punktfunk.ControllersScreen
import io.unom.punktfunk.PadInfo
import io.unom.punktfunk.kit.Gamepad
import io.unom.punktfunk.kit.library.Artwork
import io.unom.punktfunk.kit.library.GameEntry
import androidx.compose.ui.platform.LocalConfiguration
import io.unom.punktfunk.Settings
import io.unom.punktfunk.TouchMode
import io.unom.punktfunk.SettingsCategory
import io.unom.punktfunk.SettingsScreen
import io.unom.punktfunk.CHART_SPAN_S
import io.unom.punktfunk.HudLine
import io.unom.punktfunk.StatsOverlay
import io.unom.punktfunk.StatsPanel
import io.unom.punktfunk.StatsPanel.Key
import io.unom.punktfunk.StatsPanel.Kind
import io.unom.punktfunk.StatsVerbosity
import io.unom.punktfunk.StreamStartBanner
import io.unom.punktfunk.PresetEditorFields
import io.unom.punktfunk.PresetStore
import io.unom.punktfunk.SettingsOverlay
import io.unom.punktfunk.SpeedTestPrompt
import io.unom.punktfunk.SpeedTestPhase
import io.unom.punktfunk.SpeedTestTarget
import io.unom.punktfunk.newPreset

// The CI screenshot scenes: the REAL app composables, fed embedded mock state, under the forced
// brand palette (Material You has no wallpaper to seed from on the JVM). The stream-video surface
// and ConnectScreen/App are intentionally absent — they require the live JNI core / a session.

/** Runs every scene in `PF_SHOT_LANG` (a language tag such as `de`), English without it. */
class ShotLanguageRule : org.junit.rules.ExternalResource() {
    override fun before() {
        System.getenv("PF_SHOT_LANG")?.takeIf { it.isNotEmpty() }
            ?.let { org.robolectric.RuntimeEnvironment.setQualifiers("+$it") }
    }
}

/** Forces the deterministic punktfunk brand scheme (see Theme.kt) instead of dynamic colour. */
@Composable
internal fun ShotTheme(content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = BrandDark, content = content)
}

/**
 * Robolectric has no system UI: with no status bar the content sits where the bar belongs and the
 * app title collides with a camera punch-hole. This frame draws a plausible bar (time left,
 * radios right, the CENTRE left empty for the hole) and pushes the scene below it, the same
 * geometry real insets produce. [bar] approximates a Pixel's tall bar (151 px on a 1344×2992
 * Pixel 8 Pro, 50 dp at its default 480 dpi) on the 360 dp canvas. [handle] adds the gesture
 * handle's 24 dp under a scene that ends in the tab bar, in the bar's colour as the bar draws it.
 * [handleOver] lays the handle over a scene that runs to the bottom edge, as beside a tablet's rail.
 */
@Composable
internal fun ShotStatusFrame(
    bar: Dp = 40.dp,
    handle: Boolean = false,
    handleOver: Boolean = false,
    content: @Composable () -> Unit,
) {
    Column(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) {
        Row(
            Modifier.fillMaxWidth().height(bar).padding(horizontal = 28.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "21:47",
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onBackground.copy(alpha = 0.9f),
            )
            Row(
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    Icons.Filled.Wifi, contentDescription = null,
                    tint = MaterialTheme.colorScheme.onBackground.copy(alpha = 0.9f),
                    modifier = Modifier.size(15.dp),
                )
                Icon(
                    Icons.Filled.SignalCellular4Bar, contentDescription = null,
                    tint = MaterialTheme.colorScheme.onBackground.copy(alpha = 0.9f),
                    modifier = Modifier.size(14.dp),
                )
                Icon(
                    Icons.Filled.BatteryFull, contentDescription = null,
                    tint = MaterialTheme.colorScheme.onBackground.copy(alpha = 0.9f),
                    modifier = Modifier.size(16.dp),
                )
            }
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            content()
            if (handleOver) HandlePill(Modifier.align(Alignment.BottomCenter).padding(bottom = 10.dp))
        }
        if (handle) {
            Box(
                Modifier.fillMaxWidth().height(24.dp).background(NavigationBarDefaults.containerColor),
                contentAlignment = Alignment.Center,
            ) { HandlePill() }
        }
    }
}

@Composable
private fun HandlePill(modifier: Modifier = Modifier) = Box(
    modifier.size(108.dp, 4.dp).background(MaterialTheme.colorScheme.onBackground.copy(alpha = 0.9f), CircleShape),
)

/** A representative non-default settings state, shared by the settings scenes. */
private val SHOT_SETTINGS = Settings(
    width = 1920,
    height = 1080,
    hz = 120,
    bitrateKbps = 50_000,
    compositor = 1,
    gamepad = 2,
    micEnabled = true,
    statsVerbosity = StatsVerbosity.DETAILED,
    touchMode = TouchMode.TRACKPAD,
)

/**
 * The real SettingsScreen at its root — the shared category map (General / Display / Input /
 * Audio / Controllers / About) every client now presents.
 */
@Composable
internal fun SettingsScene() {
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        SettingsScreen(initial = SHOT_SETTINGS, onChange = {}, onBack = {})
    }
}

/**
 * One category page, seeded through `initialCategory` — the sub-section headers, the
 * caption-under-control fields and the "applies from the next session" footer only exist inside a
 * category, so the root shot alone can't regress-catch them. Display is the richest page.
 */
@Composable
internal fun SettingsCategoryScene(category: SettingsCategory) {
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        SettingsScreen(
            initial = SHOT_SETTINGS,
            onChange = {},
            onBack = {},
            initialCategory = category,
        )
    }
}

/**
 * The same settings surface in a PRESET's scope: the scope chips with "Game" selected, only
 * presetable rows, every row showing the effective value, and the overridden ones carrying their
 * marker and reset. One settings UI, two layers — this shot is what proves it stayed one.
 */
@Composable
internal fun SettingsPresetScene() {
    val store = PresetStore(LocalContext.current)
    val preset = remember {
        val p = newPreset("Game").copy(
            accent = "#FF8A4C",
            // A representative mix: a resolution and refresh the preset pins, and a codec — the
            // rest of the page keeps following the defaults, visibly unmarked.
            overrides = SettingsOverlay(width = 3840, height = 2160, hz = 120, codec = "h264"),
        )
        store.save(p)
        store.save(newPreset("Work"))
        p
    }
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        SettingsScreen(
            initial = SHOT_SETTINGS,
            onChange = {},
            onBack = {},
            initialCategory = SettingsCategory.Display,
            initialPresetId = preset.id,
        )
    }
}

/**
 * The speed test's result, in its most interesting shape: a host bound to a preset that INHERITS
 * bitrate, so both layers are defensible and both buttons are offered. The note under the numbers
 * is what stops "Apply" from being a write in an unknown direction.
 */
@Composable
internal fun SpeedTestScene() {
    SpeedTestPrompt(
        hostName = "Living Room PC",
        target = SpeedTestTarget.Ask(newPreset("Game")),
        phase = SpeedTestPhase.Done(throughputKbps = 412_000, lossPct = 0.3, recommendedKbps = 288_400),
        onApply = {},
        onDismiss = {},
    )
}

/**
 * Creating a preset. Small, but it is the first thing a user meets when they reach for this
 * feature — and dialogs only get a shot each because a layout slip inside one is invisible from
 * every other scene.
 */
@Composable
internal fun NewPresetScene() {
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column(Modifier.padding(24.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Text("New preset", style = MaterialTheme.typography.headlineSmall)
            // The dialog's own body, not a rebuild of it — the layout under test is the real one.
            PresetEditorFields(
                name = "Travel",
                accent = "#60A5FA",
                duplicate = false,
                creating = true,
                onNameChange = {},
                onAccentChange = {},
            )
            Text("Duplicate name", style = MaterialTheme.typography.headlineSmall)
            PresetEditorFields(
                name = "Game",
                accent = "#FF8A4C",
                duplicate = true,
                creating = false,
                onNameChange = {},
                onAccentChange = {},
            )
        }
    }
}

/** The real TOFU AlertDialog (mirrors ConnectScreen's PendingTrust.Kind.TRUST_NEW), shown over the host grid. */
@Composable
internal fun TrustDialog() {
    AlertDialog(
        onDismissRequest = {},
        title = { Text("Trust this host?") },
        text = {
            Column {
                Text("This device hasn't connected to 192.168.1.61:9777 before.")
                Text("Fingerprint 9f8e7d6c5b4a3928…")
                Text(
                    "This host allows trust-on-first-use, but that can't tell an impostor " +
                        "from the real host. Pairing with a PIN is stronger — it proves both sides.",
                )
            }
        },
        confirmButton = { TextButton({}) { Text("Trust (TOFU)") } },
        dismissButton = { TextButton({}) { Text("Pair with PIN…") } },
    )
}

/** The PIN-pairing AlertDialog (mirrors ConnectScreen's PendingTrust.Kind.PAIR). The live screen
 *  uses OutlinedTextFields, but a TextField inside a Dialog window never reaches idle under
 *  Robolectric (its focus/cursor machinery animates forever) — so the PIN is shown as a static
 *  display here, which also reads better in a marketing shot. */
@Composable
internal fun PairDialog() {
    AlertDialog(
        onDismissRequest = {},
        title = { Text(stringResource(io.unom.punktfunk.kit.R.string.pair_title, "Living Room PC")) },
        text = {
            Column {
                Text(stringResource(io.unom.punktfunk.kit.R.string.pair_intro_pin_only))
                Spacer(Modifier.height(16.dp))
                Surface(
                    color = MaterialTheme.colorScheme.surfaceVariant,
                    shape = MaterialTheme.shapes.medium,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        "4  8  2  7",
                        style = MaterialTheme.typography.headlineMedium,
                        textAlign = TextAlign.Center,
                        modifier = Modifier.fillMaxWidth().padding(vertical = 16.dp),
                    )
                }
                Spacer(Modifier.height(12.dp))
                Text(
                    stringResource(io.unom.punktfunk.kit.R.string.pair_device_name) + ": Pixel 9 Pro",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        },
        confirmButton = { TextButton({}) { Text(stringResource(io.unom.punktfunk.kit.R.string.pair_action)) } },
        dismissButton = { TextButton({}) { Text(stringResource(io.unom.punktfunk.kit.R.string.common_cancel)) } },
    )
}

/**
 * The live stats HUD (the real StatsOverlay) at the given [verbosity] tier, over the PNG [frame]
 * names (`PUNKTFUNK_SHOT_HERO` by default), else a synthetic gradient. The mode is this canvas's
 * own pixel size and refresh rate, as a stream sized to the display would report. [loss] false
 * leaves the minute without its dip and its lost frames, for a store shot.
 */
@Composable
internal fun StreamScene(
    verbosity: StatsVerbosity = StatsVerbosity.DETAILED,
    loss: Boolean = true,
    frame: String? = System.getenv("PUNKTFUNK_SHOT_HERO"),
    advanced: Boolean = false,
    battery: StatsPanel.Battery? = null,
) {
    val config = LocalConfiguration.current
    val density = LocalDensity.current.density
    val w = (config.screenWidthDp * density).roundToInt()
    val h = (config.screenHeightDp * density).roundToInt()
    val hz = LocalView.current.display?.refreshRate?.roundToInt()?.takeIf { it > 0 } ?: 60
    // 921.4 Mb/s at 5120×1440@240: the bitrate scales with pixel rate.
    val mbps = w.toDouble() * h * hz * (921.4 / (5120.0 * 1440 * 240))
    val fps = hz * 238.0 / 240.0
    val hero = remember {
        frame?.takeIf { it.isNotEmpty() }
            ?.let {
                BitmapFactory.decodeFile(
                    it,
                    BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.ARGB_8888 },
                )
            }?.asImageBitmap()
    }
    Box(
        Modifier
            .fillMaxSize()
            .background(
                Brush.linearGradient(listOf(Color(0xFF2A1E5C), Color(0xFF0E1B3D), Color(0xFF06122B))),
            ),
    ) {
        hero?.let { Image(it, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop) }
        // OsdScaled as in StreamScreen, so the tv- shots carry the TV overlay scale.
        shotPanel(verbosity, "$w×$h · $hz Hz", hz.toFloat(), fps.toFloat(), mbps.toFloat(), loss, advanced, battery)?.let {
            OsdScaled { StatsOverlay(it, Alignment.TopStart, Modifier.align(Alignment.TopStart).padding(12.dp)) }
        }
    }
}

/** A minute around [base] with one event of [dip] in it, the same at every run. */
private fun minute(base: Float, wobble: Float, seed: Float, dip: Float = 0f): List<Float?> = List(CHART_SPAN_S) { t ->
    val wave = sin(t / 3.1f + seed) * 0.6f + sin(t / 1.3f + seed * 2) * 0.4f
    val event = if (t in 38..41) dip * (1 - abs(t - 39.2f) / 3) else 0f
    (base + wobble * wave + event).coerceAtLeast(0f)
}

/** [StreamScene]'s panel, as `punktfunk_core::hud::panel` lays such a window out at [verbosity]. */
private fun shotPanel(
    verbosity: StatsVerbosity,
    mode: String,
    hz: Float,
    fps: Float,
    mbps: Float,
    loss: Boolean,
    advanced: Boolean,
    battery: StatsPanel.Battery?,
): StatsPanel? {
    fun f(format: String, v: Float) = String.format(java.util.Locale.ROOT, format, v)
    val rate = f("%.1f", mbps)
    if (verbosity == StatsVerbosity.OFF) return null
    if (verbosity == StatsVerbosity.COMPACT) {
        val fields = listOf(f("%.0f fps", fps), "$rate Mb/s", "decode 0.4 ms")
        return StatsPanel.Chip(
            if (loss) fields + "lost 0.8%" else fields,
            battery?.takeIf { it.low },
            listOfNotNull(HudLine(3, "⚠ app capped at 60 Hz by the system").takeIf { battery != null }),
        )
    }
    val detailed = verbosity == StatsVerbosity.DETAILED
    val dip = if (loss) 1f else 0f

    fun section(
        title: String,
        note: String,
        rows: List<StatsPanel.Row>,
        kind: Kind? = null,
        top: Float = 0f,
        vararg series: StatsPanel.Series,
    ) = StatsPanel.Section(
        title, note, kind?.takeIf { detailed }?.let { StatsPanel.Chart(it, top, series.toList()) },
        if (detailed) rows else rows.map { it.copy(key = null, pairs = emptyList()) },
    )

    val frames = section(
        "Frames", "fps",
        listOfNotNull(
            StatsPanel.Row("received", f("%.0f", fps), key = Key.RECEIVED),
            StatsPanel.Row("decoded", f("%.0f", fps)).takeIf { !advanced },
            StatsPanel.Row("presented", f("%.0f", fps - 1), key = Key.PRESENTED),
        ),
        Kind.FRAMES, hz,
        StatsPanel.Series(Key.RECEIVED, minute(fps, hz / 130, 0.3f, dip * -hz / 6)),
        StatsPanel.Series(Key.PRESENTED, minute(fps - 1, hz / 120, 1.1f, dip * -hz / 4)),
    )
    val load = section(
        "Host load", "%",
        listOf(StatsPanel.Row("gpu", "97", key = Key.GPU), StatsPanel.Row("cpu", "43", key = Key.CPU)),
        Kind.LOAD, 100f,
        StatsPanel.Series(Key.GPU, minute(96.5f, 1.6f, 0.9f)),
        StatsPanel.Series(Key.CPU, minute(43f, 4f, 1.7f, dip * 9)),
    )
    val latency = if (!advanced) {
        section(
            "Latency", "ms · avg",
            listOf(
                StatsPanel.Row("host", "3.1", key = Key.HOST, pairs = listOf("min" to "2.1", "max" to "6.3")),
                StatsPanel.Row("decode", "2.1", key = Key.DECODE),
                StatsPanel.Row("display", "2.3", key = Key.DISPLAY, pairs = listOf("queue" to "1.2", "render" to "1.1")),
            ),
            Kind.STACK, 12f,
            StatsPanel.Series(Key.HOST, minute(3.1f, 0.25f, 1.9f, dip * 1.6f)),
            StatsPanel.Series(Key.DECODE, minute(2.1f, 0.08f, 3.3f)),
            StatsPanel.Series(Key.DISPLAY, minute(2.3f, 0.15f, 4.1f, dip * 0.9f)),
        )
    } else if (!detailed) {
        section(
            "Latency", "ms · capture→on-glass",
            listOf(StatsPanel.Row("end-to-end", "14.2"), StatsPanel.Row("p95", "19.8")),
        )
    } else {
        section(
            "Latency", "ms · capture→on-glass",
            listOf(
                StatsPanel.Row("end-to-end", "14.2", pairs = listOf("p95" to "19.8")),
                StatsPanel.Row(
                    "host", "3.1", key = Key.HOST,
                    pairs = listOf("queue" to "0.6", "encode" to "1.8", "xfer" to "0.2", "pace" to "0.5"),
                ),
                StatsPanel.Row("network", "6.7", key = Key.NETWORK),
                StatsPanel.Row("decode", "2.1", key = Key.DECODE),
                StatsPanel.Row("display", "2.3", key = Key.DISPLAY, pairs = listOf("pace" to "0.6", "latch" to "1.7")),
            ),
            Kind.STACK, 40f,
            StatsPanel.Series(Key.HOST, minute(3.1f, 0.25f, 1.9f, dip * 1.6f)),
            StatsPanel.Series(Key.NETWORK, minute(6.7f, 0.6f, 2.6f, dip * 15)),
            StatsPanel.Series(Key.DECODE, minute(2.1f, 0.08f, 3.3f)),
            StatsPanel.Series(Key.DISPLAY, minute(2.3f, 0.15f, 4.1f, dip * 0.9f)),
        )
    }
    val share = if (loss) "0.8" else "0.0"
    val link = section(
        "Link", "",
        listOfNotNull(
            StatsPanel.Row("bitrate", rate, "Mb/s", Key.BITRATE),
            StatsPanel.Row("target", f("%.0f", mbps * 1.05f), "Mb/s", Key.TARGET).takeIf { detailed },
            StatsPanel.Row("lost", share, "%", Key.LOST, role = if (loss) 3 else 0),
            StatsPanel.Row("skipped", if (loss) "0.4" else "0.0", "%").takeIf { !advanced },
            StatsPanel.Row("skipped", if (loss) "1" else "0").takeIf { advanced && detailed },
            StatsPanel.Row("FEC", if (loss) "12" else "0").takeIf { advanced && detailed },
            StatsPanel.Row("rtt", "0.6", "ms").takeIf { detailed || !advanced },
        ),
        Kind.LINK, mbps * 1.26f,
        StatsPanel.Series(Key.BITRATE, minute(mbps, mbps / 30, 2f, dip * mbps * -0.55f)),
        StatsPanel.Series(Key.TARGET, List(CHART_SPAN_S) { mbps * 1.05f }),
        StatsPanel.Series(Key.LOST, List(CHART_SPAN_S) { t -> if (loss && t in 39..40) 2f else 0f }),
    )
    val audio = section("Audio", "ms", listOf(StatsPanel.Row("buffer", "28"), StatsPanel.Row("a/v", "+4")))
    return StatsPanel.Grid(
        player = null,
        mode = mode,
        facts = listOfNotNull(
            "HEVC 10-bit", "HDR", "c2.qti.hevc.decoder · low-latency".takeIf { detailed || !advanced },
        ),
        preset = "TV".takeIf { battery != null },
        battery = battery,
        columns = listOf(
            listOfNotNull(frames, load.takeIf { detailed }),
            listOf(latency),
            listOfNotNull(link, audio.takeIf { detailed }),
        ),
        notes = listOfNotNull(HudLine(2, "judder 3‰ · coalesced 1").takeIf { advanced && detailed }),
    )
}

/** The Normal lines of the same stream, for the companion panel's text page. */
private val SHOT_LINES = listOf(
    HudLine(0, "1920×1080@120 · HEVC 10-bit · c2.qti.hevc.decoder · low-latency · HDR"),
    HudLine(1, "received 119 fps · decoded 119 · presented 118 · 92.1 Mb/s"),
    HudLine(1, "host 0.6 ms · decode 0.4 ms · display 0.2 ms (avg)"),
    HudLine(1, "lost 0.0% · skipped 0.0% · rtt 1.2 ms"),
)

/**
 * The default-UI connect flow (the real [ConnectModal]) in each phase — instant "Connecting…"
 * feedback, the "Waking…" wait, and the wake-timed-out prompt. These render as a Material dialog over
 * the host grid, so the test composes [HostsScene] behind them and captures the whole screen.
 */
@Composable
internal fun ConnectingScene() =
    ConnectModal(ConnectPhase.Connecting("Living Room PC"), onCancel = {}, onRetry = {})

@Composable
internal fun WakingScene() =
    ConnectModal(
        ConnectPhase.Waking("Living Room PC", seconds = 12, connectsAfter = true),
        onCancel = {}, onRetry = {},
    )

@Composable
internal fun WakeTimedOutScene() =
    ConnectModal(ConnectPhase.WakeTimedOut("Living Room PC"), onCancel = {}, onRetry = {})

/**
 * The start-of-stream banner over the same synthetic "streamed frame" — the real
 * [StreamStartBanner] at full opacity, since the caller owns the 6 s timer and a shot must not race
 * it. Two variants because the WORDS are the point: the banner names pad chords or touch gestures
 * depending on what the session actually has, and a screenshot is the only place the two can be
 * compared side by side.
 */
@Composable
internal fun StreamBannerScene(pad: Boolean) {
    Box(
        Modifier
            .fillMaxSize()
            .background(
                Brush.linearGradient(
                    listOf(Color(0xFF2A1E5C), Color(0xFF0E1B3D), Color(0xFF06122B)),
                ),
            ),
    ) {
        StreamStartBanner(
            text = if (pad) {
                "Select + A quick actions · Hold Select + Start + L1 + R1 to leave · Select + X stats"
            } else {
                "Back or a two-finger twist opens quick actions · three-finger tap for stats"
            },
            alpha = 1f,
            modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = 24.dp),
        )
    }
}

/**
 * The companion panel on a dual-screen handheld's lower screen: the real [CompanionPanel] on
 * [page], with a demo minute behind the graphs, the stream scene's Normal lines behind the text
 * view, and a session where every action is available.
 */
@Composable
internal fun CompanionScene(
    page: io.unom.punktfunk.CompanionPage,
    statsView: io.unom.punktfunk.StatsView = io.unom.punktfunk.StatsView.GRAPHS,
) {
    io.unom.punktfunk.CompanionPanel(
        pages = io.unom.punktfunk.CompanionPage.entries,
        page = page,
        onPage = {},
        dark = false,
        onDark = {},
        header = io.unom.punktfunk.PanelHeader("Living Room PC · Starfall Vale", "1920×1080 · 120 Hz"),
        history = remember { io.unom.punktfunk.StatsHistory.demo() },
        stats = SHOT_LINES,
        statsView = statsView,
        onStatsView = {},
        tier = StatsVerbosity.NORMAL,
        onTier = {},
        cfg = io.unom.punktfunk.OverlayConfig.platformDefault(),
        actions = io.unom.punktfunk.fakeRingActions(),
        haptics = remember { io.unom.punktfunk.ConsoleHaptics(null) },
        keys = { _, _, _ -> },
        trackpad = {},
        pad = {},
    )
}

/**
 * The controllers screen with [shotPads] injected — Robolectric enumerates no input devices, and
 * the connected-pad card is the point of the shot. Wrapped in a background [Surface]: the
 * activity provides the dark ground in the app, and without one here the content color falls
 * back to black-on-white while the cards stay dark.
 */
@Composable
internal fun ControllersScene() =
    Surface(color = MaterialTheme.colorScheme.background) {
        ControllersScreen(gamepadSetting = 0, onBack = {}, padsOverride = shotPads())
    }

/**
 * The "Add a host" bottom sheet over the host grid — the store's onboarding frame. State is
 * hoisted in production (ConnectScreen), so the scene passes a filled-in form directly; the
 * mode label mirrors what a paired 120 Hz phone shows on the connect button.
 */
@Composable
internal fun AddHostScene() {
    HostsScene()
    AddHostSheet(
        hostName = "Living Room PC", onHostNameChange = {},
        host = "192.168.1.42", onHostChange = {},
        port = "9777", onPortChange = {},
        connecting = false, modeLabel = "2992×1344@120",
        onDismiss = {}, onConnect = { _, _, _ -> }, onLink = {},
    )
}


// The console is the Skia shell (design/android-skia-console-port.md), which renders over native
// GL and cannot compose under Roborazzi. Its store shots come from the desktop screenshot dump
// (the same pixels) or from a device capture. The scenes here are the touch UI's, Controllers
// screen included.

/** The two pads the store listing names: DualSense (adaptive triggers, LEDs, rumble) and Xbox. */
internal fun shotPads() = listOf(
    PadInfo(
        name = "DualSense Wireless Controller",
        detail = "054C:0CE6 · gamepad · joystick",
        forwarded = true, controllerNumber = 1,
        resolvedPref = Gamepad.PREF_DUALSENSE, canRumble = true,
    ),
    PadInfo(
        name = "Xbox Wireless Controller",
        detail = "045E:0B13 · gamepad · joystick",
        forwarded = true, controllerNumber = 2,
        resolvedPref = Gamepad.PREF_XBOXONE, canRumble = true,
    ),
)

/** The store's titles by library id: the fifteen the controller interface's captures show. */
private val SHOT_SHELF = listOf(
    "steam:aurora" to "Aurora Drift", "steam:starfall" to "Starfall Vale", "heroic:neon" to "Neon Circuit",
    "gog:ember" to "Ember Keep", "steam:tide" to "Tidebound", "steam:glacier" to "Glacier Run",
    "steam:echo" to "Echo Station", "steam:velvet" to "Velvet Engine", "gog:lamplighter" to "The Lamplighter",
    "steam:ferry" to "Night Ferry", "heroic:salt" to "Salt Road", "steam:tin" to "Tin Astronaut",
    "steam:orchard" to "Glass Orchard", "custom:moss" to "Moss & Iron", "steam:rivers" to "Quiet Rivers",
)

/** A believable shelf: [SHOT_SHELF] with art plus the Steam launcher entry (brand-mark tile). */
internal fun shotGames() = SHOT_SHELF.mapIndexed { i, (id, title) ->
    GameEntry(id, id.substringBefore(':'), title, Artwork("shot://art/$i", null, null))
} + GameEntry("steam:launcher", "steam", "Steam", Artwork(null, null, null), role = "launcher", icon = "steam")

/**
 * Title `i`'s cover is `<i>.png` in the folder `PUNKTFUNK_SHOT_ART` names: the posters the
 * controller interface's captures draw, so a store set shows one library. Without the folder,
 * one of four drawn designs.
 */
internal fun shotLibraryLoader(context: Context): ImageLoader {
    val folder = System.getenv("PUNKTFUNK_SHOT_ART")?.takeIf { it.isNotEmpty() }
    val designs = listOf<(Canvas) -> Unit>(::drawAurora, ::drawStarfall, ::drawNeon, ::drawEmber)
    val engine = FakeImageLoaderEngine.Builder()
    SHOT_SHELF.forEachIndexed { i, (_, title) ->
        val cover = folder
            ?.let {
                BitmapFactory.decodeFile(
                    "$it/$i.png",
                    BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.ARGB_8888 },
                )
            }
            ?.let { BitmapDrawable(context.resources, it) }
            ?: poster(context, title.uppercase(), designs[i % 4], turn = i / 4 % 3)
        engine.intercept("shot://art/$i", cover.asImage())
    }
    engine.default(ColorDrawable(0xFF221E44.toInt()).asImage())
    return ImageLoader.Builder(context).components { add(engine.build()) }.build()
}

// The four shelf posters, drawn procedurally at capture time — the same designs the Apple
// harness draws with CoreGraphics (`ShotPosterArt.swift`), so both listings show the same shelf.
// All geometry below is in a 600×900, y-UP space (matching the CG source); `posterY()` flips it.

private const val POSTER_W = 600
private const val POSTER_H = 900

private fun posterY(v: Float) = POSTER_H - v

/** Deterministic LCG (same constants and seeds as the Swift twin) so every capture is identical. */
private class ShotRand(var state: ULong) {
    fun next(): Float {
        state = state * 6364136223846793005UL + 1442695040888963407UL
        return (state shr 33).toFloat() / (1L shl 31).toFloat()
    }
    fun range(lo: Float, hi: Float) = lo + next() * (hi - lo)
}

/** [turn] swaps the colour channels round, 1 or 2 steps: a second title out of one design. */
private fun poster(context: Context, title: String, draw: (Canvas) -> Unit, turn: Int = 0): Drawable {
    val art = Bitmap.createBitmap(POSTER_W, POSTER_H, Bitmap.Config.ARGB_8888)
    draw(Canvas(art))
    val bmp = Bitmap.createBitmap(POSTER_W, POSTER_H, Bitmap.Config.ARGB_8888)
    val canvas = Canvas(bmp)
    val channels = when (turn) {
        1 -> floatArrayOf(0f, 1f, 0f, 0f, 0f, 0f, 0f, 1f, 0f, 0f, 1f, 0f, 0f, 0f, 0f, 0f, 0f, 0f, 1f, 0f)
        2 -> floatArrayOf(0f, 0f, 1f, 0f, 0f, 1f, 0f, 0f, 0f, 0f, 0f, 1f, 0f, 0f, 0f, 0f, 0f, 0f, 1f, 0f)
        else -> null
    }
    val paint = Paint().apply { channels?.let { colorFilter = android.graphics.ColorMatrixColorFilter(it) } }
    canvas.drawBitmap(art, 0f, 0f, paint)
    posterTitle(canvas, title)
    return BitmapDrawable(context.resources, bmp)
}

/** Vertical gradient over the full canvas; stops bottom-to-top as (location, color). */
private fun sky(canvas: Canvas, stops: List<Pair<Float, Int>>) {
    canvas.drawRect(
        0f, 0f, POSTER_W.toFloat(), POSTER_H.toFloat(),
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            shader = LinearGradient(
                0f, POSTER_H.toFloat(), 0f, 0f,
                stops.map { it.second }.toIntArray(),
                stops.map { it.first }.toFloatArray(),
                Shader.TileMode.CLAMP,
            )
        },
    )
}

private fun glowDot(canvas: Canvas, x: Float, y: Float, radius: Float, color: Int) {
    canvas.drawCircle(
        x, posterY(y), radius,
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            shader = RadialGradient(
                x, posterY(y), radius, color, color and 0x00FFFFFF, Shader.TileMode.CLAMP,
            )
        },
    )
}

private fun shotAlpha(color: Int, a: Float) = (color and 0x00FFFFFF) or ((a * 255).toInt() shl 24)

/** Three strokes, wide-and-faint to thin-and-bright, in screen blend — the cheap neon glow. */
private fun glowStroke(canvas: Canvas, path: Path, width: Float, color: Int) {
    for ((mult, a) in listOf(2.6f to 0.12f, 1.3f to 0.28f, 0.55f to 0.85f)) {
        canvas.drawPath(
            path,
            Paint(Paint.ANTI_ALIAS_FLAG).apply {
                style = Paint.Style.STROKE
                strokeCap = Paint.Cap.ROUND
                strokeJoin = Paint.Join.ROUND
                strokeWidth = width * mult
                this.color = shotAlpha(color, a)
                blendMode = BlendMode.SCREEN
            },
        )
    }
}

private fun posterTitle(canvas: Canvas, title: String) {
    sky(canvas, listOf(0f to shotAlpha(0x000000, 0.55f), 0.22f to shotAlpha(0x000000, 0f)))
    canvas.drawText(
        title, POSTER_W / 2f, posterY(72f),
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = shotAlpha(0xFFFFFF, 0.94f)
            textSize = 46f
            letterSpacing = 5f / 46f
            typeface = Typeface.create("sans-serif-condensed", Typeface.BOLD)
            textAlign = Paint.Align.CENTER
            setShadowLayer(8f, 0f, 2f, shotAlpha(0x000000, 0.6f))
        },
    )
}

private fun drawAurora(canvas: Canvas) {
    sky(canvas, listOf(0f to 0xFF221E5C.toInt(), 0.45f to 0xFF141040.toInt(), 1f to 0xFF0B0830.toInt()))
    val rng = ShotRand(11UL)
    repeat(48) {
        val x = rng.range(0f, 600f)
        val y = rng.range(300f, 890f)
        val r = rng.range(1.4f, 3.2f)
        glowDot(canvas, x, y, r, shotAlpha(0xFFFFFF, rng.range(0.25f, 0.8f)))
    }
    data class Ribbon(
        val base: Float, val amp: Float, val freq: Float,
        val phase: Float, val w: Float, val c: Int,
    )
    for (r in listOf(
        Ribbon(700f, 55f, 1.15f, 0.4f, 30f, 0xFF6656F2.toInt()),
        Ribbon(615f, 70f, 1.4f, 2.2f, 24f, 0xFF8F7BFF.toInt()),
        Ribbon(530f, 45f, 0.95f, 4.1f, 18f, 0xFF35D0C5.toInt()),
    )) {
        val path = Path()
        for (i in 0..60) {
            val t = i / 60f
            val x = t * 600f
            val y = r.base + r.amp * kotlin.math.sin(t * Math.PI.toFloat() * r.freq + r.phase) + 40f * t
            if (i == 0) path.moveTo(x, posterY(y)) else path.lineTo(x, posterY(y))
        }
        glowStroke(canvas, path, r.w, r.c)
    }
    // A low ridge grounds the scene — without it the poster's bottom half is bare sky.
    for ((fill, baseline, rough) in listOf(
        Triple(0xFF191345.toInt(), 212f, 30f),
        Triple(0xFF0E0A2E.toInt(), 148f, 38f),
    )) {
        val path = Path()
        path.moveTo(0f, posterY(0f))
        path.lineTo(0f, posterY(baseline + rng.range(-rough, rough)))
        for (i in 1..9) {
            val x = i / 9f * 600f
            path.lineTo(x, posterY(baseline + rng.range(-rough, rough)))
        }
        path.lineTo(600f, posterY(0f))
        path.close()
        canvas.drawPath(path, Paint(Paint.ANTI_ALIAS_FLAG).apply { color = fill })
    }
}

private fun drawStarfall(canvas: Canvas) {
    sky(
        canvas,
        listOf(
            0f to 0xFF2A0C24.toInt(), 0.35f to 0xFF7A2B58.toInt(),
            0.8f to 0xFFE86FA8.toInt(), 1f to 0xFFF7A8C8.toInt(),
        ),
    )
    val rng = ShotRand(23UL)
    repeat(6) {
        val hx = rng.range(60f, 560f)
        val hy = rng.range(420f, 840f)
        val len = rng.range(90f, 170f)
        val dx = kotlin.math.cos(2.15f)
        val dy = kotlin.math.sin(2.15f)
        val path = Path()
        path.moveTo(hx, posterY(hy))
        path.lineTo(hx + dx * len, posterY(hy + dy * len))
        glowStroke(canvas, path, 4f, 0xFFFFE3EF.toInt())
        glowDot(canvas, hx, hy, 11f, shotAlpha(0xFFFFFF, 0.9f))
    }
    for ((fill, baseline, rough) in listOf(
        Triple(0xFF3A1430.toInt(), 300f, 26f),
        Triple(0xFF1D0818.toInt(), 216f, 34f),
    )) {
        val path = Path()
        path.moveTo(0f, posterY(0f))
        path.lineTo(0f, posterY(baseline))
        for (i in 1..8) {
            val x = i / 8f * 600f
            path.lineTo(x, posterY(baseline + rng.range(-rough, rough)))
        }
        path.lineTo(600f, posterY(0f))
        path.close()
        canvas.drawPath(path, Paint(Paint.ANTI_ALIAS_FLAG).apply { color = fill })
    }
}

private fun drawNeon(canvas: Canvas) {
    sky(canvas, listOf(0f to 0xFF0A2A33.toInt(), 1f to 0xFF04161C.toInt()))
    val rng = ShotRand(7UL)
    val ring = Path().apply {
        addOval(300f - 105f, posterY(560f) - 105f, 300f + 105f, posterY(560f) + 105f, Path.Direction.CW)
    }
    glowStroke(canvas, ring, 10f, 0xFF35D0C5.toInt())
    val gateX = listOf(-105f, 105f, 0f, 0f)
    val gateY = listOf(0f, 0f, -105f, 105f)
    for (i in 0 until 9) {
        var px: Float
        var py: Float
        if (i < 4) {
            px = 300f + gateX[i]
            py = 560f + gateY[i]
        } else {
            px = 40f * kotlin.math.round(rng.range(1f, 14f))
            py = 40f * kotlin.math.round(rng.range(1f, 21f))
        }
        val path = Path()
        path.moveTo(px, posterY(py))
        var horizontal = rng.next() > 0.5f
        repeat(rng.range(3f, 6f).toInt()) {
            val step = 40f * kotlin.math.round(rng.range(1f, 4f)) * (if (rng.next() > 0.5f) 1f else -1f)
            if (horizontal) px = (px + step).coerceIn(20f, 580f) else py = (py + step).coerceIn(20f, 880f)
            path.lineTo(px, posterY(py))
            horizontal = !horizontal
        }
        val color = if (rng.next() > 0.6f) 0xFF7FE8DE.toInt() else 0xFF35D0C5.toInt()
        glowStroke(canvas, path, 5f, color)
        glowDot(canvas, px, py, 12f, shotAlpha(color, 0.9f))
    }
}

private fun drawEmber(canvas: Canvas) {
    sky(
        canvas,
        listOf(
            0f to 0xFF200A04.toInt(), 0.3f to 0xFF7A2E12.toInt(),
            0.42f to 0xFFEF8F4B.toInt(), 1f to 0xFF2A0E06.toInt(),
        ),
    )
    glowDot(canvas, 300f, 385f, 160f, shotAlpha(0xFFC37A, 0.85f))
    val rng = ShotRand(41UL)
    for ((fill, baseline, rough) in listOf(
        Triple(0xFF5A2410.toInt(), 340f, 42f),
        Triple(0xFF401708.toInt(), 255f, 56f),
        Triple(0xFF200A04.toInt(), 165f, 48f),
    )) {
        val path = Path()
        path.moveTo(0f, posterY(0f))
        path.lineTo(0f, posterY(baseline + rng.range(-rough, rough)))
        for (i in 1..10) {
            val x = i / 10f * 600f
            path.lineTo(x, posterY(baseline + rng.range(-rough, rough)))
        }
        path.lineTo(600f, posterY(0f))
        path.close()
        canvas.drawPath(path, Paint(Paint.ANTI_ALIAS_FLAG).apply { color = fill })
    }
    repeat(20) {
        val x = rng.range(30f, 570f)
        val y = rng.range(180f, 620f)
        val r = rng.range(2.5f, 6f)
        glowDot(canvas, x, y, r, shotAlpha(0xFFB067, rng.range(0.35f, 0.9f)))
    }
}

/**
 * The quick-actions ring (the real RingOverlay) open over the stream where a twist left it: [at],
 * in fractions of the canvas. [highlight] is the slot whose name shows under the ring.
 */
@Composable
internal fun StreamRingScene(
    highlight: Int? = null,
    frame: String? = System.getenv("PUNKTFUNK_SHOT_HERO"),
    at: Offset = Offset(0.5f, 0.5f),
) {
    val ring = remember { RingState().also { it.highlight = highlight } }
    var size by remember { mutableStateOf(IntSize.Zero) }
    Box(
        Modifier.fillMaxSize().onSizeChanged {
            size = it
            ring.openAt(Offset(it.width * at.x, it.height * at.y))
        },
    ) {
        StreamScene(StatsVerbosity.OFF, loss = false, frame = frame)
        if (size != IntSize.Zero) {
            RingOverlay(ring, OverlayConfig.platformDefault(), fakeRingActions(), size, remember { ConsoleHaptics(null) })
        }
    }
}
