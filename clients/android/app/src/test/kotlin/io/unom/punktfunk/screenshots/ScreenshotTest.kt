package io.unom.punktfunk.screenshots

import androidx.activity.ComponentActivity
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.unit.dp
import com.github.takahirom.roborazzi.captureRoboImage
import com.github.takahirom.roborazzi.captureScreenRoboImage
import io.unom.punktfunk.StatsPanel
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * App-store / marketing screenshots of the native Android client, rendered on the JVM by Roborazzi
 * (Robolectric Native Graphics) — no emulator, GPU, host, or JNI core. The scenes (ShotScenes.kt)
 * render the REAL Compose UI with mock state.
 *
 * `sdk = [36]` is mandatory: Robolectric ships android-all jars only up to API 36 (Android 16), and
 * the app's compileSdk is 37. PNGs land in build/outputs/roborazzi/.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class ScreenshotTest {
    // Before the activity starts, so it comes up in the language.
    @get:Rule(order = 0)
    val language = ShotLanguageRule()

    @get:Rule(order = 1)
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val out = "build/outputs/roborazzi"

    private val lowBattery = StatsPanel.Battery(18, low = true)

    @androidx.compose.runtime.Composable
    private fun PixelFrame(content: @androidx.compose.runtime.Composable () -> Unit) =
        ShotStatusFrame(bar = 50.dp, handle = true, content = content)

    // Pausing the animation clock before composing (then advancing once past the entrance animation
    // and freezing) is what makes a text-field-bearing scene capturable: a focused field blinks its
    // cursor via an infinite animation that otherwise keeps Compose perpetually "busy", so
    // setContent's wait-for-idle never returns. Frozen, the capture is also deterministic.

    /**
     * Full-screen content scenes: the compose root fills the device, so a root capture is the
     * shot. [statusBar] draws the fake system bar and pushes content below it (see
     * [ShotStatusFrame]) — off for the immersive surfaces (stream, console shell), which hide
     * the real bar too.
     */
    private fun shootRoot(
        name: String,
        statusBar: Boolean = true,
        device: String = "phone",
        content: @androidx.compose.runtime.Composable () -> Unit,
    ) {
        compose.mainClock.autoAdvance = false
        compose.setContent { ShotTheme { if (statusBar) ShotStatusFrame(content = content) else content() } }
        compose.mainClock.advanceTimeBy(800)
        compose.onRoot().captureRoboImage("$out/$device-$name.png")
    }

    /** Dialog scenes: the AlertDialog is a separate window, so capture the whole screen (all windows). */
    private fun shootScreen(
        name: String,
        statusBar: Boolean = true,
        device: String = "phone",
        content: @androidx.compose.runtime.Composable () -> Unit,
    ) {
        compose.mainClock.autoAdvance = false
        compose.setContent { ShotTheme { if (statusBar) ShotStatusFrame(content = content) else content() } }
        // 1.6 s, not 0.8: a ModalBottomSheet's entrance spring is still mid-rise at 0.8 s.
        compose.mainClock.advanceTimeBy(1600)
        captureScreenRoboImage("$out/$device-$name.png")
    }

    @Test
    fun hosts() = shootRoot("hosts") { HostsScene() }

    @Test
    fun settings() = shootRoot("settings") { SettingsScene() }

    // One category page per shot: the sub-section headers, the caption-under-control fields and
    // the "applies from the next session" footers live inside a category, not on the root list.
    @Test
    fun settingsDisplay() = shootRoot("settings-display") {
        SettingsCategoryScene(io.unom.punktfunk.SettingsCategory.Display)
    }

    @Test
    fun settingsInput() = shootRoot("settings-input") {
        SettingsCategoryScene(io.unom.punktfunk.SettingsCategory.Input)
    }

    @Test
    fun settingsPreset() = shootRoot("settings-preset") { SettingsPresetScene() }

    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi") // landscape — the stream is immersive
    fun stream() = shootRoot("stream", statusBar = false) { StreamScene(io.unom.punktfunk.StatsVerbosity.DETAILED) }

    // The picture alone, for a store frame: the stats line sits on the game's own HUD.
    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi")
    fun streamClean() = shootRoot("stream-clean", statusBar = false) { StreamScene(io.unom.punktfunk.StatsVerbosity.OFF, loss = false) }

    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi")
    fun streamCompact() = shootRoot("stream-compact", statusBar = false) { StreamScene(io.unom.punktfunk.StatsVerbosity.COMPACT) }

    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi")
    fun streamNormal() = shootRoot("stream-normal", statusBar = false) { StreamScene(io.unom.punktfunk.StatsVerbosity.NORMAL) }

    // The Advanced vocabulary with a preset and a battery about to run out.
    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi")
    fun streamAdvanced() = shootRoot("stream-advanced", statusBar = false) {
        StreamScene(io.unom.punktfunk.StatsVerbosity.DETAILED, advanced = true, battery = lowBattery)
    }

    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi")
    fun streamNormalAdvanced() = shootRoot("stream-normal-advanced", statusBar = false) {
        StreamScene(io.unom.punktfunk.StatsVerbosity.NORMAL, advanced = true, battery = lowBattery)
    }

    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi")
    fun streamCompactBattery() = shootRoot("stream-compact-battery", statusBar = false) {
        StreamScene(io.unom.punktfunk.StatsVerbosity.COMPACT, battery = lowBattery)
    }

    // A phone held upright is narrower than the panel, which shrinks as a whole.
    @Test
    fun streamPortrait() = shootRoot("stream-portrait", statusBar = false) {
        StreamScene(io.unom.punktfunk.StatsVerbosity.DETAILED, advanced = true)
    }

    // Both banner texts, in the stream's own landscape geometry — it is bottom-centre, so the
    // aspect is load-bearing.
    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi")
    fun streamBannerPad() = shootRoot("stream-banner-pad", statusBar = false) { StreamBannerScene(pad = true) }

    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi")
    fun streamBannerTouch() = shootRoot("stream-banner-touch", statusBar = false) { StreamBannerScene(pad = false) }

    // The companion panel at an Ayn Thor lower screen's dp size (1240×1080 at about 420 dpi),
    // drawn at xxhdpi.
    @Test
    @Config(sdk = [36], qualifiers = "w472dp-h411dp-xxhdpi")
    fun companionStats() = shootRoot("companion-stats", statusBar = false) {
        CompanionScene(io.unom.punktfunk.CompanionPage.STATS)
    }

    @Test
    @Config(sdk = [36], qualifiers = "w472dp-h411dp-xxhdpi")
    fun companionActions() = shootRoot("companion-actions", statusBar = false) {
        CompanionScene(io.unom.punktfunk.CompanionPage.ACTIONS)
    }

    @Test
    @Config(sdk = [36], qualifiers = "w472dp-h411dp-xxhdpi")
    fun companionStatsText() = shootRoot("companion-stats-text", statusBar = false) {
        CompanionScene(io.unom.punktfunk.CompanionPage.STATS, io.unom.punktfunk.StatsView.TEXT)
    }

    // The same panel at the Retroid Dual Screen add-on's size (1920×1080 at about 400 dpi): the
    // wide class, where the charts sit side by side and the text lines in two columns.
    @Test
    @Config(sdk = [36], qualifiers = "w768dp-h432dp-400dpi")
    fun companionStatsWide() = shootRoot("companion-stats", statusBar = false, device = "addon") {
        CompanionScene(io.unom.punktfunk.CompanionPage.STATS)
    }

    @Test
    @Config(sdk = [36], qualifiers = "w768dp-h432dp-400dpi")
    fun companionActionsWide() = shootRoot("companion-actions", statusBar = false, device = "addon") {
        CompanionScene(io.unom.punktfunk.CompanionPage.ACTIONS)
    }

    // The keyboard page: the phone-style letters on the Thor's panel, the desktop rows under the
    // function row on the add-on's.
    @Test
    @Config(sdk = [36], qualifiers = "w472dp-h411dp-xxhdpi")
    fun companionKeyboard() = shootRoot("companion-keyboard", statusBar = false) {
        CompanionScene(io.unom.punktfunk.CompanionPage.KEYBOARD)
    }

    @Test
    @Config(sdk = [36], qualifiers = "w768dp-h432dp-400dpi")
    fun companionKeyboardWide() = shootRoot("companion-keyboard", statusBar = false, device = "addon") {
        CompanionScene(io.unom.punktfunk.CompanionPage.KEYBOARD)
    }

    // The touch flow is a Material dialog over the host grid (a separate window → shootScreen).
    @Test
    fun connecting() = shootScreen("connecting") {
        HostsScene()
        ConnectingScene()
    }

    @Test
    fun waking() = shootScreen("waking") {
        HostsScene()
        WakingScene()
    }

    @Test
    fun wakeTimedOut() = shootScreen("wake-timed-out") {
        HostsScene()
        WakeTimedOutScene()
    }

    /**
     * The touch presentation, pads connected — landscape, like every store frame: the app is
     * built for horizontal use, and a portrait capture shows a layout nobody streams in.
     */
    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h360dp-xxhdpi")
    fun controllers() = shootRoot("controllers") { ControllersScene() }

    /**
     * The same shelf as the TOUCH grid — the presentation a finger gets from a host card's
     * "Browse library…". Portrait (the default qualifiers), because that is the orientation a
     * phone browses a poster wall in, and the one whose column count the layout has to get right.
     */
    @Test
    fun libraryTouch() = shootRoot("library-touch") { TouchLibraryScene() }

    @Test
    fun hostPage() = shootRoot("host-page") { HostPageScene() }

    @Test
    fun titleDetails() = shootScreen("title-details") { TitleDetailScene() }

    @Test
    fun trust() = shootScreen("trust") {
        HostsScene()
        TrustDialog()
    }

    @Test
    fun newPreset() = shootRoot("new-preset") { NewPresetScene() }

    @Test
    fun speedTest() = shootScreen("speed-test") {
        HostsScene()
        SpeedTestScene()
    }

    @Test
    fun pair() = shootScreen("pair") {
        HostsScene()
        PairDialog()
    }

    /**
     * The add-host sheet (separate window → whole-screen capture). Pixel-like geometry, not the
     * default 360×800dp: same 1080×2400 px, but at 420 dpi the extra dp headroom is what lets the
     * sheet's Connect button — the row that carries the resolution promise — fit in frame.
     */
    @Test
    @Config(sdk = [36], qualifiers = "w411dp-h915dp-420dpi")
    fun addHost() = shootScreen("add-host") { AddHostScene() }

    // The store's phone frames at a Pixel 9 Pro XL's size: 448×997 dp at xxhdpi is 1344×2991 px,
    // one row short of its panel. Its status bar is 50 dp there, and the tab bar stands on the
    // gesture handle.
    @Test
    @Config(sdk = [36], qualifiers = "w448dp-h997dp-xxhdpi")
    fun pixelHosts() = shootRoot("hosts", statusBar = false, device = "pixel") { PixelFrame { HostsScene() } }

    @Test
    @Config(sdk = [36], qualifiers = "w448dp-h997dp-xxhdpi")
    fun pixelLibrary() = shootRoot("library", statusBar = false, device = "pixel") {
        PixelFrame { TouchLibraryScene() }
    }

    @Test
    @Config(sdk = [36], qualifiers = "w448dp-h997dp-xxhdpi")
    fun pixelPair() = shootScreen("pair", statusBar = false, device = "pixel") {
        PixelFrame { HostsScene() }
        PairDialog()
    }

    @Test
    @Config(sdk = [36], qualifiers = "w997dp-h448dp-xxhdpi")
    fun pixelStreamClean() = shootRoot("stream-clean", statusBar = false, device = "pixel") {
        StreamScene(io.unom.punktfunk.StatsVerbosity.OFF, loss = false)
    }

    // The desktop a stream shows: `PUNKTFUNK_SHOT_DESKTOP` names the frame.
    @Test
    @Config(sdk = [36], qualifiers = "w997dp-h448dp-xxhdpi")
    fun pixelDesktop() = shootRoot("desktop", statusBar = false, device = "pixel") {
        StreamScene(io.unom.punktfunk.StatsVerbosity.OFF, loss = false, frame = System.getenv("PUNKTFUNK_SHOT_DESKTOP"))
    }

    // Play's 7" and 10" tablet slots at their exact sizes: xhdpi is 2 px per dp, so 600×960 dp
    // is 1200×1920 px and 800×1280 dp is 1600×2560 px. Grids portrait, stream and pads landscape.
    @Test
    @Config(sdk = [36], qualifiers = "w600dp-h960dp-xhdpi")
    fun tablet7Hosts() = shootRoot("hosts", device = "tablet7") { HostsScene() }

    @Test
    @Config(sdk = [36], qualifiers = "w600dp-h960dp-xhdpi")
    fun tablet7Library() = shootRoot("library", device = "tablet7") { TouchLibraryScene() }

    @Test
    @Config(sdk = [36], qualifiers = "w960dp-h600dp-xhdpi")
    fun tablet7Controllers() = shootRoot("controllers", device = "tablet7") { ControllersScene() }

    @Test
    @Config(sdk = [36], qualifiers = "w960dp-h600dp-xhdpi")
    fun tablet7Stream() = shootRoot("stream", statusBar = false, device = "tablet7") {
        StreamScene(io.unom.punktfunk.StatsVerbosity.DETAILED)
    }

    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h1280dp-xhdpi")
    fun tablet10Hosts() = shootRoot("hosts", device = "tablet10") { HostsScene() }

    @Test
    @Config(sdk = [36], qualifiers = "w800dp-h1280dp-xhdpi")
    fun tablet10Library() = shootRoot("library", device = "tablet10") { TouchLibraryScene() }

    @Test
    @Config(sdk = [36], qualifiers = "w1280dp-h800dp-xhdpi")
    fun tablet10Controllers() = shootRoot("controllers", device = "tablet10") { ControllersScene() }

    // The grids on a tablet held sideways, where they fill the screen. Portrait leaves most of it empty.
    @Test
    @Config(sdk = [36], qualifiers = "w1280dp-h800dp-xhdpi")
    fun tablet10HostsLandscape() = shootRoot("hosts-landscape", device = "tablet10") { HostsScene() }

    @Test
    @Config(sdk = [36], qualifiers = "w1280dp-h800dp-xhdpi")
    fun tablet10LibraryLandscape() = shootRoot("library-landscape", device = "tablet10") { TouchLibraryScene() }

    // The store's tablet library at a Galaxy Tab S9 Ultra's size: 1480×924 dp at xhdpi is its
    // 2960×1848 px panel.
    @Test
    @Config(sdk = [36], qualifiers = "w1480dp-h924dp-xhdpi")
    fun galaxyTabLibrary() = shootRoot("library", statusBar = false, device = "galaxytab") {
        ShotStatusFrame(handleOver = true) { TouchLibraryScene() }
    }

    // The picture alone at a 16:10 tablet's size, for a store frame on a rendered tablet.
    @Test
    @Config(sdk = [36], qualifiers = "w1280dp-h800dp-xhdpi")
    fun tablet10StreamClean() = shootRoot("stream-clean", statusBar = false, device = "tablet10") {
        StreamScene(io.unom.punktfunk.StatsVerbosity.OFF, loss = false)
    }

    @Test
    @Config(sdk = [36], qualifiers = "w1280dp-h800dp-xhdpi")
    fun tablet10Desktop() = shootRoot("desktop", statusBar = false, device = "tablet10") {
        StreamScene(io.unom.punktfunk.StatsVerbosity.OFF, loss = false, frame = System.getenv("PUNKTFUNK_SHOT_DESKTOP"))
    }

    @Test
    @Config(sdk = [36], qualifiers = "w1280dp-h800dp-xhdpi")
    fun tablet10Stream() = shootRoot("stream", statusBar = false, device = "tablet10") {
        StreamScene(io.unom.punktfunk.StatsVerbosity.DETAILED)
    }

    // A Meta Quest panel at the Quest build's default window: 1280×720 dp at xhdpi is Meta's
    // 2560×1440 screenshot slot. A panel has no status bar. Meta allows no text over a screenshot.
    @Test
    @Config(sdk = [36], qualifiers = "w1280dp-h720dp-xhdpi")
    fun questStreamRing() = shootRoot("stream-ring", statusBar = false, device = "quest") { StreamRingScene(highlight = 3) }

    // The desktop a stream shows: `PUNKTFUNK_SHOT_DESKTOP` names the frame. The ring opens over
    // the wallpaper, clear of the windows.
    @Test
    @Config(sdk = [36], qualifiers = "w1280dp-h720dp-xhdpi")
    fun questDesktop() = shootRoot("desktop", statusBar = false, device = "quest") {
        StreamRingScene(frame = System.getenv("PUNKTFUNK_SHOT_DESKTOP"), at = Offset(0.8f, 0.7f))
    }
}
