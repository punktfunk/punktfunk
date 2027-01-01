package io.unom.punktfunk.console

import android.content.res.Resources
import android.os.Vibrator
import android.view.InputDevice
import io.unom.punktfunk.DisplayTargets
import io.unom.punktfunk.HostActions
import io.unom.punktfunk.ProfilesAnswer
import io.unom.punktfunk.Settings
import io.unom.punktfunk.SettingsFields
import io.unom.punktfunk.SpeedTestPhase
import io.unom.punktfunk.StatsVerbosity
import io.unom.punktfunk.StreamPreset
import io.unom.punktfunk.kit.DsDevice
import io.unom.punktfunk.kit.Gamepad
import io.unom.punktfunk.kit.PlayerNumbers
import io.unom.punktfunk.kit.Sc2Device
import io.unom.punktfunk.kit.discovery.DiscoveredHost
import io.unom.punktfunk.kit.library.AgeRating
import io.unom.punktfunk.kit.library.DEFAULT_MGMT_PORT
import io.unom.punktfunk.kit.library.Download
import io.unom.punktfunk.kit.library.GameEntry
import io.unom.punktfunk.kit.library.RunningGame
import io.unom.punktfunk.kit.library.nowPlaying
import io.unom.punktfunk.kit.library.toResume
import io.unom.punktfunk.kit.library.TitleInstall
import io.unom.punktfunk.kit.nameOrder
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.deviceDetail
import io.unom.punktfunk.matches
import io.unom.punktfunk.padInfoOf
import org.json.JSONArray
import org.json.JSONObject

/**
 * The JSON that crosses into the Skia console — written in the console's OWN model shapes
 * (`crates/client/pf-console-ui/src/model.rs` `HostRow`/`WakeStatus`/`PairPhase`, `library.rs`
 * `LibraryGame`/`LibraryPhase`, `pf-client-core/src/trust.rs` `Settings`/`KnownHosts`), so there
 * is no Android-side mirror type to drift; the Rust structs deserialize these directly.
 * `clients/shared/console-bridge-vectors.json` holds a sample of each pushed model these write.
 */
internal object ConsoleJson {
    // ---- host rows (`HostRow`) ------------------------------------------------------------

    /** `HostRow.key` — the pinned fingerprint when there is one, else `addr:port` (Rust parity). */
    fun rowKey(fpHex: String, address: String, port: Int): String =
        if (fpHex.isEmpty()) "$address:$port" else fpHex

    /**
     * A pinned card's `HostRow.key`: the host's [rowKey], a NUL, then the preset id. Pinned by
     * `pinned_key` in `clients/shared/console-vectors.json`, which the console splits back.
     */
    fun pinnedKey(key: String, presetId: String): String = "$key\u0000$presetId"

    /** The host half of a row key: a pinned card's key without its preset id. */
    fun hostKey(key: String): String = key.substringBefore('\u0000')

    private fun presetChip(p: StreamPreset): JSONObject = JSONObject()
        .put("id", p.id)
        .put("name", p.name)
        .put("accent", p.accent ?: JSONObject.NULL)
        // Read by the speed test alone: a preset that PINS bitrate is the layer its host
        // streams at, so the console must not offer to write the global default instead.
        .put("bitrate_kbps", p.overrides.bitrateKbps ?: JSONObject.NULL)
        // The card's Screen section and line show a preset that pins the host screen.
        .put("host_screen", p.overrides.hostScreen ?: JSONObject.NULL)

    /**
     * A host's advertised actions in the console model's shape (`HostRow.actions`), worded in
     * [res]'s language; the host's own words without it.
     */
    private fun actionRows(actions: List<HostActions.Action>?, res: Resources?): JSONArray {
        val arr = JSONArray()
        for (a in actions.orEmpty()) {
            arr.put(
                JSONObject()
                    .put("id", a.id)
                    .put("label", res?.let(a::text) ?: a.label)
                    .put("danger", a.danger)
                    .put("available", a.available)
                    .put("unavailable_reason", res?.let(a::reason) ?: a.unavailableReason),
            )
        }
        return arr
    }

    /**
     * The home carousel: saved hosts in the order they were added, each followed by its pinned
     * preset cards, then discovered-but-unsaved hosts by name. The console applies the player's
     * sort on top. [autoWake] is the player's Auto-wake: off, a saved row says so, and OK on a
     * sleeping card dials without a wake. The desktop and Apple producers send the same rows;
     * `clients/shared/host-row-vectors.json` holds all three to it.
     */
    fun hostRows(
        saved: List<KnownHost>,
        discovered: List<DiscoveredHost>,
        reachable: Set<String>,
        presets: List<StreamPreset>,
        autoWake: Boolean,
        /** What each paired host last said this device may do TO it, by fingerprint
         *  (`design/host-actions.md` §7). Absent = no rows, which is also what an older host
         *  and an ungranted device produce. */
        hostActions: Map<String, List<HostActions.Action>> = emptyMap(),
        /** What each paired host has up, by fingerprint. Absent = nothing, or nobody has
         *  asked yet; the tile draws no line either way. */
        running: Map<String, List<RunningGame>> = emptyMap(),
        /** The language of the actions' words. */
        res: Resources? = null,
        /** What each paired host last said this device may stream, by fingerprint. Absent = no
         *  Screen section. */
        screens: Map<String, DisplayTargets.Targets> = emptyMap(),
        /** Record ids a sweep has asked; any other saved row says `unasked`. Null: all were. */
        asked: Set<String>? = null,
    ): String {
        val out = JSONArray()
        // The store keeps no insertion order; an undated record predates the stamp, so it
        // goes first and keeps the order it came in.
        for (h in saved.sortedWith(compareBy(nullsFirst<Long>()) { it.addedAt })) {
            val key = rowKey(h.fpHex, h.address, h.port)
            val advert = discovered.firstOrNull { h.matches(it) }
            // Presence is the probe alone, by record id. An advert only says where to look: a
            // suspending host sends no mDNS goodbye, so its record lingers for up to 75 minutes —
            // long enough to keep the pip green and, since `can_wake` reads `!online`, the Wake
            // row hidden.
            val online = h.invite == null && h.id in reachable
            val unasked = asked != null && h.invite == null && !online && h.id !in asked
            // What an address answered goes with it: a host with an invite is asked nothing.
            val told = h.fpHex.takeIf { h.invite == null }.orEmpty()
            val base = JSONObject()
                .put("key", key)
                .put("id", h.id)
                .put("name", h.name.ifBlank { h.address })
                .put("addr", h.address)
                .put("port", h.port)
                .put("fp_hex", h.fpHex)
                .put("paired", h.paired)
                .put("saved", true)
                .put("online", online)
                .apply { if (unasked) put("unasked", true) }
                .put("mgmt_port", advert?.mgmtPort ?: h.mgmtPort ?: DEFAULT_MGMT_PORT)
                .put("can_wake", !online && !unasked && h.invite == null && h.mac.isNotEmpty())
                .put("auto_wake_off", !autoWake)
                .put("clipboard_sync", h.clipboardSync)
                .put("keep_addr", h.keepAddress)
                .put("addrs", addressRows(h))
                .put("last_used", h.lastUsed ?: JSONObject.NULL)
                .put("os", advert?.os?.takeIf { it.isNotEmpty() } ?: h.os)
                .put("actions", actionRows(hostActions[told], res))
                .put("pin", JSONObject.NULL)
                .put(
                    "bound_preset",
                    h.presetId?.let { id -> presets.firstOrNull { it.id == id } }
                        ?.let(::presetChip) ?: JSONObject.NULL,
                )
                .put("running", running[told]?.nowPlaying().orEmpty())
                .put("resume", resumeJson(running[told]?.toResume()))
                // Ids, not chips: the bind screen only compares them. Pinned copies below
                // inherit the map — a card is the same host's shelf.
                .put("game_presets", JSONObject(h.gamePresets))
                .put("profile", profileJson(h))
                .apply { h.invite?.let { put("invite_ended", it.ended) } }
                .put("screens", screens[told]?.json() ?: JSONObject.NULL)
            out.put(base)
            // A pinned card shares the primary tile's live state under its own key.
            for (pid in h.pinnedPresetIds.distinct()) {
                val p = presets.firstOrNull { it.id == pid } ?: continue
                out.put(
                    JSONObject(base.toString())
                        .put("key", pinnedKey(key, p.id))
                        .put("pin", presetChip(p))
                        .put("bound_preset", JSONObject.NULL),
                )
            }
        }
        val extra = discovered.filter { d -> saved.none { it.matches(d) } }
            .sortedWith(nameOrder { it.name })
        for (d in extra) {
            val fp = d.fingerprint.orEmpty()
            out.put(
                JSONObject()
                    .put("key", rowKey(fp, d.host, d.port))
                    .put("name", d.name.ifBlank { d.host })
                    .put("addr", d.host)
                    .put("port", d.port)
                    .put("fp_hex", fp)
                    .put("paired", false)
                    .put("saved", false)
                    .put("online", true)
                    .put("mgmt_port", d.mgmtPort ?: DEFAULT_MGMT_PORT)
                    .put("can_wake", false)
                    .put("clipboard_sync", false)
                    .put("keep_addr", false)
                    .put("last_used", JSONObject.NULL)
                    .put("os", d.os)
                    .put("pin", JSONObject.NULL)
                    .put("bound_preset", JSONObject.NULL)
                    // Unsaved: no identity to ask what it is running with.
                    .put("running", ""),
            )
        }
        return out.toString()
    }

    /** The game this device left running, as `HostRow::resume` reads it. */
    private fun resumeJson(game: RunningGame?): Any =
        if (game == null) JSONObject.NULL else JSONObject().put("id", game.appId).put("title", game.title)

    /** A saved host's Addresses list as `HostRow::addrs` reads it ([KnownHost.addressRows]). */
    private fun addressRows(h: KnownHost) = JSONArray(
        h.addressRows().map {
            JSONObject().put("addr", it.address).put("port", it.port)
                .put("in_use", it.inUse).put("added", it.added)
        },
    )

    /** One `HostRow` for a console entry (`{"library": <HostRow>}`) — the shelf to open. */
    fun hostRow(h: KnownHost, pin: StreamPreset?, presets: List<StreamPreset>): JSONObject {
        val key = rowKey(h.fpHex, h.address, h.port)
        return JSONObject()
            .put("key", if (pin == null) key else pinnedKey(key, pin.id))
            .put("id", h.id)
                .put("name", h.name.ifBlank { h.address })
            .put("addr", h.address)
            .put("port", h.port)
            .put("fp_hex", h.fpHex)
            .put("paired", h.paired)
            .put("saved", true)
            .put("online", true)
            .put("mgmt_port", h.mgmtPort ?: DEFAULT_MGMT_PORT)
            .put("can_wake", false)
            .put("clipboard_sync", h.clipboardSync)
            .put("keep_addr", h.keepAddress)
            .put("last_used", h.lastUsed ?: JSONObject.NULL)
            .put("os", h.os)
            .put("pin", pin?.let(::presetChip) ?: JSONObject.NULL)
            .put(
                "bound_preset",
                if (pin != null) JSONObject.NULL
                else h.presetId?.let { id -> presets.firstOrNull { it.id == id } }
                    ?.let(::presetChip) ?: JSONObject.NULL,
            )
            .put("game_presets", JSONObject(h.gamePresets))
            .put("profile", profileJson(h))
            .apply { h.invite?.let { put("invite_ended", it.ended) } }
    }

    /**
     * One `enumerate` row, as the console's `ListedProfile` reads it; the seat line in [res]'s
     * language. `person` rides only when true, as the Rust row writes it.
     */
    fun profileRow(p: io.unom.punktfunk.kit.ListedProfile, res: Resources): JSONObject = JSONObject()
        .apply { if (p.person) put("person", true) }
        .put("id", p.id)
        .put("display_name", p.displayName)
        .put("accent", p.accent ?: JSONObject.NULL)
        .put("avatar", p.avatar ?: JSONObject.NULL)
        .put("owner", p.owner)
        .put("legacy_seat", p.legacySeat)
        .put(
            "seat",
            p.seat?.let {
                JSONObject()
                    .put("state", it.state.name.lowercase())
                    .put("detail", it.line?.words(res) ?: JSONObject.NULL)
                    .put("occupant", it.occupant ?: JSONObject.NULL)
                    .put("steam_sign_in", it.steamSignIn ?: JSONObject.NULL)
                    .apply {
                        val use = it.inUse ?: return@apply
                        put(
                            "in_use",
                            JSONObject()
                                .put("by", use.by ?: JSONObject.NULL)
                                .put("last_used_s", use.lastUsedS ?: JSONObject.NULL)
                                .put("may_take", use.mayTake),
                        )
                    }
            } ?: JSONObject.NULL,
        )

    /** The saved profile pick as `{id, display_name, remember}`, or `null`. */
    private fun profileJson(h: KnownHost): Any = h.asProfile?.toJson() ?: JSONObject.NULL

    /** `KnownHosts` (Rust) — only what the console needs to build a link: id, address, fp. */
    fun knownHosts(saved: List<KnownHost>): String {
        val hosts = JSONArray()
        for (h in saved) {
            hosts.put(
                JSONObject()
                    .put("name", h.name)
                    .put("addr", h.address)
                    .put("port", h.port)
                    .put("fp_hex", h.fpHex)
                    .put("paired", h.paired)
                    .put("id", h.id)
                    .put("mac", JSONArray(h.mac))
                    .put("os", h.os)
                    .put("mgmt_port", h.mgmtPort ?: JSONObject.NULL)
                    .put("preset_id", h.presetId ?: JSONObject.NULL)
                    .put("pinned_presets", JSONArray(h.pinnedPresetIds)),
            )
        }
        return JSONObject().put("hosts", hosts).toString()
    }

    /** The catalog with each preset's overrides, so a settings row can say when a host's
     *  bound preset outranks the global it shows. */
    fun presets(presets: List<StreamPreset>): String {
        val out = JSONArray()
        for (p in presets) {
            out.put(
                JSONObject()
                    .put("id", p.id)
                    .put("name", p.name)
                    .put("overrides", p.overrides.toConsoleJson()),
            )
        }
        return out.toString()
    }

    // ---- wake / pair ------------------------------------------------------------------------
    // `req` is the command's own, copied verbatim: the console drops a push whose key it is
    // not waiting on.

    fun wakeStatus(
        req: JSONObject,
        key: String,
        name: String,
        seconds: Int,
        timedOut: Boolean,
        online: Boolean,
        thenConnect: Boolean,
    ): String = JSONObject()
        .put("req", req)
        .put("key", key)
        .put("name", name)
        .put("seconds", seconds)
        .put("timed_out", timedOut)
        .put("online", online)
        .put("then_connect", thenConnect)
        .toString()

    fun pairBusy(req: JSONObject): String = pair(req, "Busy")
    fun pairFailed(req: JSONObject, msg: String): String = pair(req, JSONObject().put("Failed", msg))
    fun pairPaired(req: JSONObject, key: String): String =
        pair(req, JSONObject().put("Paired", JSONObject().put("key", key)))

    /** `PairStatus`: the phase under the `Pair` or `RequestAccess` command's `req`. */
    private fun pair(req: JSONObject, phase: Any): String =
        JSONObject().put("req", req).put("phase", phase).toString()

    /** The `pad_session` push under the command's [req]: a `PadSessionPhase`, null once it is over. */
    fun padSession(req: JSONObject, phase: Any?): String =
        JSONObject().put("req", req).put("phase", phase ?: JSONObject.NULL).toString()

    /** `PadSessionPhase::Live`, with the line that says how a controller leaves. */
    fun padLive(leave: String?): JSONObject =
        JSONObject().put("Live", JSONObject().put("leave", leave ?: JSONObject.NULL))

    // ---- speed test / profiles ----------------------------------------------------------------

    /** `SpeedPhase`: unit variants are bare strings. */
    fun speedPhase(p: SpeedTestPhase): String = when (p) {
        SpeedTestPhase.Connecting -> "\"Connecting\""
        SpeedTestPhase.Measuring -> "\"Measuring\""
        is SpeedTestPhase.Failed -> JSONObject().put("Failed", p.message).toString()
        is SpeedTestPhase.Done -> JSONObject().put(
            "Done",
            JSONObject()
                .put("throughput_kbps", p.throughputKbps)
                .put("wall", p.wall)
                .put(
                    "clean",
                    p.clean?.let {
                        JSONObject()
                            .put("rate_kbps", it.rateKbps)
                            .put("loss_pct", it.lossPct)
                            .put("jitter_us", it.jitterUs)
                    } ?: JSONObject.NULL,
                )
                .put("recommended_kbps", p.recommendedKbps)
                .put(
                    "findings",
                    JSONArray(
                        p.findings.map { f ->
                            JSONObject().put("id", f.id).put("severity", f.severity)
                                .put("numbers", JSONArray(f.numbers))
                        },
                    ),
                ),
        ).toString()
    }

    /** `SpeedPhase::Progress`: a mid-burst figure for the console's graph. */
    fun speedProgress(kbps: Int): String =
        JSONObject().put("Progress", JSONObject().put("kbps", kbps)).toString()

    /** The answer to `ConsoleCmd::FetchProfiles`, as the console's `ProfilesAnswer`. */
    fun profilesAnswer(answer: ProfilesAnswer, res: Resources): String = when (answer) {
        is ProfilesAnswer.Listed ->
            JSONObject().put("Listed", JSONArray(answer.rows.map { profileRow(it, res) })).toString()
        ProfilesAnswer.NoProfiles -> "\"NoProfiles\""
        is ProfilesAnswer.Failed -> JSONObject().put("Failed", answer.why.words(res)).toString()
    }

    // ---- library ------------------------------------------------------------------------------

    /**
     * `{"req", "games": [LibraryGame]}` from the Kotlin catalog — the desktop service's
     * `to_model` mapping, under the `FetchLibrary` command's `req`. Without `stats` the Recent
     * and Most played sorts fall back to host order. `overrides` rides only when the host set
     * some, for the launch hold's "Host: …" line.
     */
    fun libraryGames(req: JSONObject, games: List<GameEntry>): String =
        JSONObject().put("req", req).put("games", JSONArray(games.map(::libraryGame))).toString()

    /**
     * One `LibraryGame`, as [libraryGames] writes each. `age_ratings` and `art` are written only
     * when the title has some. The console asks for a wide picture or a logo only by `art`.
     */
    private fun libraryGame(g: GameEntry): JSONObject = JSONObject()
        .put("id", g.id)
        .put("title", g.title)
        .put("store", g.store)
        .put("launcher", g.isLauncher)
        .put("icon", g.icon?.takeIf(::validIconToken) ?: "")
        .put("platform", g.platform ?: JSONObject.NULL)
        .put("developer", g.developer ?: JSONObject.NULL)
        .put("year", g.releaseYear ?: JSONObject.NULL)
        .put("genres", JSONArray(g.genres))
        .put("stats", g.stats?.toJson() ?: JSONObject.NULL)
        .put("running", false)
        .put("install", g.install?.let(::installJson) ?: JSONObject.NULL)
        .apply {
            if (g.ageRatings.isNotEmpty()) put("age_ratings", AgeRating.toJson(g.ageRatings))
            g.overrides?.let { put("overrides", it.toJson()) }
            g.art.toJson().takeIf { it.length() > 0 }?.let { put("art", it) }
        }

    /** The answer to `ConsoleCmd::FetchHidden`, as the console's `HiddenAnswer`: the titles, or [why] it failed. */
    fun hiddenAnswer(games: List<GameEntry>?, why: String = ""): String =
        if (games != null) JSONObject().put("Listed", JSONArray(games.map(::libraryGame))).toString()
        else JSONObject().put("Failed", why).toString()

    /** The answer to `ConsoleCmd::SetHidden`, as the console's `HideAnswer`. */
    fun hideAnswer(fp: String, profile: String, appId: String, hidden: Boolean, done: Boolean, notice: String): String =
        JSONObject()
            .put("fp_hex", fp)
            .put("profile", profile)
            .put("app_id", appId)
            .put("hidden", hidden)
            .put("done", done)
            .put("notice", notice)
            .toString()

    private fun installJson(i: TitleInstall): JSONObject = JSONObject().put("state", i.state).apply {
        i.sizeBytes?.let { put("size_bytes", it) }
        i.freeBytes?.let { put("free_bytes", it) }
    }

    /** `GameEntry::icon_token`'s re-validation: lowercase-first, ≤ 32 chars of [a-z0-9-]. */
    private fun validIconToken(t: String): Boolean =
        t.isNotEmpty() && t.length <= 32 && t[0] in 'a'..'z' &&
            t.all { it in 'a'..'z' || it in '0'..'9' || it == '-' }

    /**
     * `{"req", "phase": {"Error": …}}` under the `FetchLibrary` command's `req`. [pair]: pairing the
     * host again is what helps, and the shelf offers it.
     */
    fun libraryError(
        req: JSONObject, title: String, body: String, canRetry: Boolean, pair: Boolean = false,
    ): String {
        val error = JSONObject().put("title", title).put("body", body).put("can_retry", canRetry)
        if (pair) error.put("pair", true)
        return JSONObject().put("req", req).put("phase", JSONObject().put("Error", error)).toString()
    }

    fun stringArray(items: Collection<String>): String = JSONArray(items).toString()

    /** `/status` `downloads[]` and `grants`, as the console's `DownloadsPush`. */
    fun downloads(downloads: List<Download>, grants: Int?): String {
        val out = JSONArray()
        for (d in downloads) {
            val o = JSONObject().put("app_id", d.appId).put("state", d.state)
                .put("done_bytes", d.doneBytes)
            d.totalBytes?.let { o.put("total_bytes", it) }
            d.rateBps?.let { o.put("rate_bps", it) }
            d.etaS?.let { o.put("eta_s", it) }
            d.phase?.let { o.put("phase", it) }
            d.error?.let { o.put("error", it) }
            out.put(o)
        }
        return JSONObject().put("downloads", out).put("grants", grants ?: JSONObject.NULL).toString()
    }

    /** `/status` games as the console's `RunningGame` mirror; an entry without an id has no tile. */
    fun runningGames(games: List<RunningGame>): String {
        val out = JSONArray()
        for (g in games) {
            val id = g.appId ?: continue
            out.put(
                JSONObject().put("app_id", id).put("state", g.state)
                    .put("awaiting_window", g.awaitingWindow).put("endable", g.endable)
                    .put("plane", g.plane),
            )
        }
        return out.toString()
    }

    // ---- pads -------------------------------------------------------------------------------

    /**
     * A pad the console must list that owns no [InputDevice]: a captured Steam Controller 2,
     * whose claim detaches the kernel node, or a USB one still waiting on its grant.
     */
    data class ExtraPad(
        val name: String,
        val key: String,
        val pref: Int,
        val detail: String,
        val forwarded: Boolean,
        /** Its own transport can buzz it — without this the console's row reads "No rumble". */
        val rumble: Boolean,
    )

    /** One input-test reading in `PadTestState`'s names. [pref] is the pad it is drawn as, null for
     *  the pad the test was opened on; [leave] is the B hold of a controller that is not tested. */
    class PadTest(
        val held: List<String>,
        val axes: List<Pair<String, Float>>,
        val pref: Int?,
        val leave: Boolean = false,
    ) {
        fun json(): String {
            val h = JSONArray()
            held.forEach { h.put(it) }
            val a = JSONArray()
            axes.forEach { (name, v) -> a.put(JSONArray().put(name).put(v.toDouble())) }
            return JSONObject().put("held", h).put("axes", a).put("pref", pref).put("leave", leave).toString()
        }
    }

    /**
     * A captured Steam Controller's state as the input test reads it: Xbox positions, the grips,
     * ⋯ as `Misc`, the trackpad clicks (`Touchpad` right, `LPad` left), a trigger past half as
     * held, and a touched pad's finger as `<pad>X`/`<pad>Y` (+y down). Apple's
     * `ConsoleJSON.padTest(sc2:)` writes the same.
     */
    fun sc2PadTest(s: Sc2Device.State, classic: Boolean): PadTest {
        val held = SC2_TEST_NAMES.filter { (bit, _) -> s.buttons and bit != 0 }
            .mapTo(mutableListOf()) { it.second }
        if (s.lt > 127) held += "LT"
        if (s.rt > 127) held += "RT"
        val axes = mutableListOf(
            "LX" to s.lsX / 32767f, "LY" to -s.lsY / 32767f,
            "RX" to s.rsX / 32767f, "RY" to -s.rsY / 32767f,
            "LT" to s.lt / 255f, "RT" to s.rt / 255f,
        )
        if (s.buttons and Sc2Device.RPAD_TOUCH != 0) {
            axes += "TouchpadX" to s.rpadX / 32768f
            axes += "TouchpadY" to -s.rpadY / 32768f
        }
        if (s.buttons and Sc2Device.LPAD_TOUCH != 0) {
            axes += "LPadX" to s.lpadX / 32768f
            axes += "LPadY" to -s.lpadY / 32768f
        }
        val pref = if (classic) Gamepad.PREF_STEAMCONTROLLER else Gamepad.PREF_STEAMCONTROLLER2
        return PadTest(held, axes, pref)
    }

    /** SC2 button bit → the input test's name, in Apple's order. ⧉ is Back, ☰ is Start. */
    private val SC2_TEST_NAMES = listOf(
        Sc2Device.A to "A", Sc2Device.B to "B", Sc2Device.X to "X", Sc2Device.Y to "Y",
        Sc2Device.LB to "LB", Sc2Device.RB to "RB", Sc2Device.VIEW to "Back",
        Sc2Device.MENU to "Start", Sc2Device.STEAM to "Guide", Sc2Device.L3 to "LS",
        Sc2Device.R3 to "RS", Sc2Device.DPAD_UP to "Up", Sc2Device.DPAD_DOWN to "Down",
        Sc2Device.DPAD_LEFT to "Left", Sc2Device.DPAD_RIGHT to "Right", Sc2Device.QAM to "Misc",
        Sc2Device.L4 to "L4", Sc2Device.R4 to "R4", Sc2Device.L5 to "L5", Sc2Device.R5 to "R5",
        Sc2Device.RPAD_CLICK to "Touchpad", Sc2Device.LPAD_CLICK to "LPad",
    )

    /**
     * `{"label", "pref", "pads": [...]}` — the controller chip's text (the driving pad's name),
     * the glyph style's pref byte, and one entry per connected pad for the settings rows and the
     * console's Connected-controllers screen. [extras] are appended, and the first one names the
     * chip when no `InputDevice` drives it. [body] is this device's own vibrator.
     *
     * [padAudio] says this client plays pad audio on a DualSense; those pads' rows carry
     * `audio`, which shows the per-controller audio rows.
     *
     * `detail`/`forwarded`/`rumble` come straight from [padInfoOf], the same reader the touch
     * Controllers screen renders from: the support answer a user gets must not depend on which
     * interface asked, and two readers of `InputDevice` would be two answers waiting to drift.
     *
     * [board] adds each pad's player number, its marks and the held numbers' cards. A captured
     * extra pad is the menu's Steam Controller, whose card waits until it reports.
     */
    fun pads(
        pads: List<InputDevice>,
        driving: InputDevice?,
        extras: List<ExtraPad> = emptyList(),
        body: Vibrator? = null,
        others: List<InputDevice> = emptyList(),
        padAudio: Boolean = false,
        board: PlayerNumbers.Board? = null,
    ): String {
        val arr = JSONArray()
        for (d in pads) {
            val info = padInfoOf(d, body)
            val entry = JSONObject()
                .put("name", d.name)
                .put("key", "${d.vendorId}:${d.productId}:${d.name}")
                .put("pref", Gamepad.prefFor(d))
                .put("steam_virtual", false)
                .put("detail", info.detail)
                .put("forwarded", info.forwarded)
                .put("rumble", info.canRumble)
            val battery = if (android.os.Build.VERSION.SDK_INT >= 31) {
                val b = d.batteryState
                // The kernel's PlayStation driver always says present, and writes 0 for a status
                // with no usable reading. A DualSense at its emptiest reads 5 %.
                if (b.isPresent && b.capacity > 0f) {
                    JSONObject()
                        .put("percent", (b.capacity * 100f).toInt().coerceIn(0, 100))
                        .put(
                            "charging",
                            b.status == android.os.BatteryManager.BATTERY_STATUS_CHARGING ||
                                b.status == android.os.BatteryManager.BATTERY_STATUS_FULL,
                        )
                } else null
            } else null
            if (padAudio && hasSpeaker(d)) entry.put("audio", true)
            entry.put("battery", battery ?: JSONObject.NULL)
            board?.let { numbered(entry, it, it.card(d.id), d.id.toString()) }
            arr.put(entry)
        }
        for (c in board?.cards.orEmpty().filter { it.pad == null }) {
            val held = JSONObject()
                .put("name", c.name)
                .put("key", "")
                .put("pref", 0)
                .put("forwarded", true)
                .put("held", c.held ?: 0)
            arr.put(numbered(held, board!!, c, c.id))
        }
        for (e in extras) {
            val entry = JSONObject()
                .put("name", e.name)
                .put("key", e.key)
                .put("pref", e.pref)
                .put("steam_virtual", false)
                .put("detail", e.detail)
                .put("forwarded", e.forwarded)
                .put("rumble", e.rumble)
                .put("battery", JSONObject.NULL)
            if (board != null && e.forwarded) {
                numbered(entry, board, board.card(PlayerNumbers.MENU_STEAM_PAD), e.key)
            }
            arr.put(entry)
        }
        val extra = extras.firstOrNull()
        val otherRows = JSONArray()
        for (d in others) {
            otherRows.put(JSONObject().put("name", d.name).put("kind", kindOf(d)).put("detail", deviceDetail(d)))
        }
        return JSONObject()
            .put("label", driving?.name ?: extra?.name ?: JSONObject.NULL)
            .put("pref", driving?.let { Gamepad.legendPref(it) } ?: extra?.pref ?: JSONObject.NULL)
            .put("pads", arr)
            .put("others", otherRows)
            .toString()
    }

    /** [entry] with [card]'s number and marks, named [id] for the console's commands. */
    internal fun numbered(
        entry: JSONObject,
        board: PlayerNumbers.Board,
        card: PlayerNumbers.Card?,
        id: String,
    ): JSONObject = entry.put("id", id)
            .put("number", card?.number ?: JSONObject.NULL)
            .put("placed", card?.placed == true)
            .put("acting", card?.acting == true)
            .put("left_out", card?.leftOut == true)
            .put("waits_on", board.waitsOn ?: JSONObject.NULL)

    /** A DualSense or Edge: the Sony pads with a speaker (the DualShock 4 has none). */
    private fun hasSpeaker(d: InputDevice): Boolean =
        d.vendorId == DsDevice.VID_SONY && DsDevice.modelFor(d.productId).let {
            it != null && it != DsDevice.Model.DUALSHOCK4
        }

    /** `pads[key].speaker_volume` of the saved document [base]; 100 (unscaled) without an entry. */
    fun padSpeakerVolume(base: JSONObject?, key: String): Int =
        base?.optJSONObject("pads")?.optJSONObject(key)?.optInt("speaker_volume", 100)?.coerceIn(0, 100) ?: 100

    /**
     * Real, plugged-in input devices that are not controllers — a pad Android misreads lands
     * here, so it is listed somewhere. Below API 29 there is no `isExternal`; all are listed.
     */
    fun otherInputs(): List<InputDevice> = InputDevice.getDeviceIds().toList()
        .mapNotNull { InputDevice.getDevice(it) }
        .filter { !it.isVirtual && !Gamepad.looksLikeController(it) }
        .filter { android.os.Build.VERSION.SDK_INT < 29 || it.isExternal }

    private fun kindOf(d: InputDevice): String = when {
        d.supportsSource(InputDevice.SOURCE_MOUSE) -> "mouse"
        d.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC -> "keyboard"
        d.supportsSource(InputDevice.SOURCE_DPAD) -> "remote"
        else -> "other"
    }

    // ---- settings (`trust::Settings`) -------------------------------------------------------

    /**
     * The console's settings document: [base] is the last snapshot the console saved (it owns
     * keys Android has no field for — `library_sort`, `library_view`, `reduce_motion`, …), and
     * every field Android DOES own is written over it from [s], so the touch UI's edits win.
     * `trust::Settings` is `#[serde(default)]`, so a partial document is fine.
     */
    fun settings(s: Settings, base: JSONObject?): JSONObject {
        val j = base?.let { JSONObject(it.toString()) } ?: JSONObject()
        // Every row, both shells' keys included: carrying `start_in`/`default_host` in `base`
        // alone would work until the touch UI wrote one, at which point the next push would
        // paste the console's older copy back over it. The `android.*` rows ride
        // `Settings::extra`, which is `#[serde(flatten)]` — TOP-LEVEL keys, never nested.
        SettingsFields.ALL.forEach { it.consoleWrite(j, s) }
        j.put("show_stats", s.statsVerbosity != StatsVerbosity.OFF)
        // A stale `extra` wrapper (from a store that nested these keys) is dropped: nothing
        // reads its copy of them.
        j.remove("extra")
        return j
    }

    /**
     * The console saved [j]: fold every key Android owns back into [s]. Unknown values snap to
     * the field's current value — a newer console's spelling must never corrupt the store.
     */
    fun applySettings(s: Settings, j: JSONObject): Settings =
        SettingsFields.ALL.fold(s) { acc, f -> f.consoleRead(j, acc) }
}
