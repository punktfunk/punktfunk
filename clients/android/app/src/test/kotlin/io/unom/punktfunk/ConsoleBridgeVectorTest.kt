package io.unom.punktfunk

import io.unom.punktfunk.console.ConsoleJson
import io.unom.punktfunk.console.ConsolePad
import io.unom.punktfunk.console.SkiaConsole
import io.unom.punktfunk.kit.ListedProfile
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.Seat
import io.unom.punktfunk.kit.SeatState
import io.unom.punktfunk.kit.library.AgeRating
import io.unom.punktfunk.kit.library.Artwork
import io.unom.punktfunk.kit.library.Download
import io.unom.punktfunk.kit.library.GameEntry
import io.unom.punktfunk.kit.library.GameOverrides
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/**
 * `clients/shared/console-bridge-vectors.json` against this shell: every command the console
 * sends has a handler or is dropped on purpose, and the [ConsoleJson] builders write each model
 * sample. Robolectric because [SkiaConsole] holds a main-thread `Handler`.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class ConsoleBridgeVectorTest {
    private val vectors: JSONObject by lazy {
        // Gradle runs unit tests with the module dir as cwd (clients/android/app).
        val file = File("../../shared/console-bridge-vectors.json")
        assertTrue("the shared vector file must be reachable at ${file.absolutePath}", file.isFile)
        JSONObject(file.readText())
    }

    private fun sample(model: String, i: Int = 0): Any =
        vectors.getJSONObject("models").getJSONArray(model).get(i)

    /** The `req` the console sent on [command]'s sample: what this shell copies onto its answers. */
    private fun req(command: String): JSONObject {
        val cmds = vectors.getJSONArray("commands")
        return (0 until cmds.length()).firstNotNullOf { cmds.optJSONObject(it)?.optJSONObject(command) }
            .getJSONObject("req")
    }

    /** One JSON value, whatever the key order or number spelling. */
    private fun same(a: Any?, b: Any?): Boolean = when {
        a is JSONObject && b is JSONObject -> a.length() == b.length() &&
            a.keys().asSequence().all { b.has(it) && same(a.get(it), b.get(it)) }
        a is JSONArray && b is JSONArray -> a.length() == b.length() &&
            (0 until a.length()).all { same(a.get(it), b.get(it)) }
        a is Number && b is Number -> a.toDouble() == b.toDouble()
        else -> a == b
    }

    private fun assertWrites(model: String, i: Int, json: String) {
        val want = sample(model, i)
        assertTrue("$model[$i] wrote $json, not $want", same(want, JSONTokener(json).nextValue()))
    }

    @Test
    fun everyCommandHasAHandlerOrIsDroppedOnPurpose() {
        val cmds = vectors.getJSONArray("commands")
        val names = (0 until cmds.length())
            .map { i -> cmds.get(i).let { it as? String ?: (it as JSONObject).keys().next() } }
            .toSet()
        assertEquals(names, SkiaConsole.commands.keys + SkiaConsole.ignoredCommands)
        assertTrue(SkiaConsole.ignoredCommands.none { it in SkiaConsole.commands })
    }

    /** Each [NativeBridge.ConsolePush] constant is the code `codes.push` gives its kind. */
    @Test
    fun pushKindsAreTheSharedCodes() {
        val names = vectors.getJSONObject("codes").getJSONArray("push")
        val consts = NativeBridge.ConsolePush::class.java.declaredFields
            .filter { java.lang.reflect.Modifier.isStatic(it.modifiers) && it.type == Int::class.javaPrimitiveType }
            .associate { it.name to it.getInt(null) }
        assertEquals((0 until names.length()).associateBy { names.getString(it).uppercase() }, consts)
    }

    /** `SetScreen` writes the pick it carries, a role's topology included. */
    @Test
    fun setScreenWritesItsTopology() {
        val cmds = vectors.getJSONArray("commands")
        val c = (0 until cmds.length()).firstNotNullOf { cmds.optJSONObject(it)?.optJSONObject("SetScreen") }
        val pick = DisplayTargets.Pick.of(c)
        assertEquals(DisplayTargets.Pick(DisplayTargets.DisplayTarget.Own, "extend"), pick)
        assertEquals("extend", pick!!.json().getString("topology"))
    }

    /** Each answer carries its command's `req` from the vectors, verbatim. */
    @Test
    fun pairAndWakeWriteTheSamples() {
        val pair = req("Pair")
        assertWrites("PairStatus", 1, ConsoleJson.pairBusy(pair))
        assertWrites("PairStatus", 2, ConsoleJson.pairFailed(pair, "Wrong PIN."))
        assertWrites("PairStatus", 3, ConsoleJson.pairPaired(pair, "ab12"))
        assertWrites(
            "WakeStatus", 0,
            ConsoleJson.wakeStatus(
                req("Wake"), "ab12", "Desk", 12, timedOut = false, online = true, thenConnect = true,
            ),
        )
    }

    @Test
    fun speedPhasesWriteTheSamples() {
        assertWrites("SpeedPhase", 0, ConsoleJson.speedPhase(SpeedTestPhase.Connecting))
        assertWrites("SpeedPhase", 1, ConsoleJson.speedPhase(SpeedTestPhase.Measuring))
        assertWrites("SpeedPhase", 2, ConsoleJson.speedProgress(41_000))
        assertWrites("SpeedPhase", 3, ConsoleJson.speedPhase(SpeedTestPhase.Failed("Couldn't reach 10.0.0.2.")))
        val done = SpeedTestPhase.Done(
            throughputKbps = 120_000, lossPct = 0.5, recommendedKbps = 84_000, wall = true,
            clean = CleanRound(100_000, 0.5, 800), findings = listOf(Finding(3, 1, listOf(120_000, 0, 0))),
        )
        assertWrites("SpeedPhase", 4, ConsoleJson.speedPhase(done))
    }

    @Test
    fun profileAnswersWriteTheSamples() {
        val rows = listOf(
            ListedProfile(
                id = "p1", displayName = "Ada", accent = "#3366ff", owner = true,
                seat = Seat(SeatState.STARTING, detail = "Starting Steam", steamSignIn = true),
                avatar = "/api/v1/profiles/p1/avatar?v=1",
            ),
            ListedProfile(id = "p2", displayName = "Ben", legacySeat = true),
        )
        val res = RuntimeEnvironment.getApplication().resources
        assertWrites("ProfilesAnswer", 0, ConsoleJson.profilesAnswer(ProfilesAnswer.Listed(rows), res))
        assertWrites("ProfilesAnswer", 1, ConsoleJson.profilesAnswer(ProfilesAnswer.NoProfiles, res))
        assertWrites(
            "ProfilesAnswer", 2,
            ConsoleJson.profilesAnswer(ProfilesAnswer.Failed("Couldn't load the profiles."), res),
        )
    }

    /** The catalog and the error phase: the library-begin push stands in for a bare `Loading`. */
    @Test
    fun libraryPushesWriteTheSamples() {
        val fetch = req("FetchLibrary")
        assertWrites("PhasePush", 3, ConsoleJson.libraryError(fetch, "Not paired", "Pair this device first.", false))
        assertWrites("PhasePush", 4, ConsoleJson.libraryError(fetch, "Not paired", "Pair this device first.", false, pair = true))
        val dota = GameEntry("steam:570", "steam", "Dota 2", Artwork(null, null, null))
        assertWrites("GamesPush", 0, ConsoleJson.libraryGames(fetch, listOf(dota)))
        val cyberpunk = GameEntry(
            "steam:1091500", "steam", "Cyberpunk 2077", Artwork(null, null, null),
            ageRatings = listOf(AgeRating.PEGI_18, AgeRating.ESRB_M),
            overrides = GameOverrides(name = "1080p60 DualSense", lines = 1080, hz = 60, gamepad = "dualsense"),
        )
        assertWrites("GamesPush", 1, ConsoleJson.libraryGames(fetch, listOf(cyberpunk)))
        val portal = GameEntry(
            "steam:620", "steam", "Portal 2",
            Artwork(
                portrait = "https://10.0.0.2:47990/p.jpg", header = "https://cdn.example/w.jpg",
                hero = "https://10.0.0.2:47990/h.jpg", logo = "https://cdn.example/l.png",
            ),
        )
        assertWrites("GamesPush", 2, ConsoleJson.libraryGames(fetch, listOf(portal)))
        val doom = GameEntry("custom:doom", "custom", "Doom", Artwork("https://10.0.0.2:47990/doom.jpg", null, null))
        assertWrites("GamesPush", 3, ConsoleJson.libraryGames(fetch, listOf(doom)))
        val downloads = listOf(
            Download(
                "steam:570", "downloading", doneBytes = 1_048_576, totalBytes = 4_194_304,
                rateBps = 524_288, etaS = 6, phase = "File 2 of 3",
            ),
            Download("steam:620", "failed", error = "The disk is full."),
        )
        assertWrites("DownloadsPush", 0, ConsoleJson.downloads(downloads, 255))
    }

    /** `FetchHidden` and `SetHidden` answer with the samples, each echoing its command. */
    @Test
    fun hideAnswersWriteTheSamples() {
        val halfLife = GameEntry("steam:70", "steam", "Half-Life", Artwork(null, null, null))
        assertWrites("HiddenAnswer", 0, ConsoleJson.hiddenAnswer(listOf(halfLife)))
        assertWrites("HiddenAnswer", 1, ConsoleJson.hiddenAnswer(emptyList()))
        assertWrites("HiddenAnswer", 2, ConsoleJson.hiddenAnswer(null, "Couldn't reach the host."))
        assertWrites(
            "HideAnswer", 0,
            ConsoleJson.hideAnswer("ab12", "a1b2c3d4e5f6", "steam:570", true, true, "Dota 2 is hidden for Kid"),
        )
        val refused = "This device can't change this profile. Ask the host's owner to change it in the web console."
        assertWrites(
            "HideAnswer", 1,
            ConsoleJson.hideAnswer("ab12", "a1b2c3d4e5f6", "steam:570", false, false, refused),
        )
    }

    /** A row the host marks `person` tells the console so; an old host's row stays as it was. */
    @Test
    fun aPersonRowCarriesItsMark() {
        val res = RuntimeEnvironment.getApplication().resources
        assertTrue(ConsoleJson.profileRow(ListedProfile(id = "kid", person = true), res).getBoolean("person"))
        assertTrue(!ConsoleJson.profileRow(ListedProfile(id = "kid"), res).has("person"))
    }

    /** The second sample's battery reads an `InputDevice`, which a JVM test cannot build. */
    @Test
    fun padsWriteTheSample() {
        val sc2 = ConsoleJson.ExtraPad(
            "Steam Controller", "sc2:1", 0, "28DE:1302 · gamepad", forwarded = true, rumble = true,
        )
        assertWrites("PadsJson", 0, ConsoleJson.pads(emptyList(), null, listOf(sc2)))
    }

    @Test
    fun aPadSessionWritesTheSample() {
        val pad = req("PadSession")
        val want = vectors.getJSONObject("pushes").getJSONObject("pad_session")
        val live = ConsoleJson.padSession(pad, ConsoleJson.padLive("Hold Start and Select to leave."))
        assertTrue("wrote $live, not $want", same(want, JSONObject(live)))
        assertTrue(JSONObject(ConsoleJson.padSession(pad, null)).let { it.has("phase") && it.isNull("phase") })
        assertTrue(ConsoleJson.padLive(null).getJSONObject("Live").isNull("leave"))
    }

    /** A leave ends the pad session of its own `req`, dial included, and no other. */
    @Test
    fun aLeaveEndsOnlyItsOwnPadSession() {
        val pad = ConsolePad(req("PadSession"))
        SkiaConsole.state.now { padSession = pad }
        val leave = SkiaConsole.commands.getValue("LeavePadSession")
        leave(JSONObject().put("req", JSONObject().put("host", "ab12").put("epoch", 7)))
        assertFalse(pad.ticket.cancelled)
        leave(JSONObject().put("req", req("LeavePadSession")))
        assertTrue(pad.ticket.cancelled)
        assertEquals("the next one waits for its dial", pad, SkiaConsole.state.now { padSession })
        SkiaConsole.state.now { padSession = null }
    }

    /** Android's own keys are top-level, beside the shared ones. */
    @Test
    fun settingsCarryTheSampleKeysFlat() {
        val want = sample("Settings") as JSONObject
        val got = ConsoleJson.settings(
            Settings(bitrateKbps = 20_000, gamepadUiEnabled = false, lowLatencyMode = false), null,
        )
        for (key in want.keys()) assertTrue(key, same(want.get(key), got.opt(key)))
    }
}
