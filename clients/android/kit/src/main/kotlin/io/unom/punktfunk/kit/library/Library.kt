package io.unom.punktfunk.kit.library

import android.util.Log
import io.unom.punktfunk.kit.HostText
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.Say
import io.unom.punktfunk.kit.SessionAccess
import io.unom.punktfunk.kit.say
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.HostPins
import io.unom.punktfunk.kit.security.MgmtCerts
import io.unom.punktfunk.kit.security.mgmtCerts
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.Interceptor
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.ResponseBody.Companion.asResponseBody
import okhttp3.ResponseBody.Companion.toResponseBody
import okio.Buffer
import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException
import java.text.NumberFormat
import java.util.Locale
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLPeerUnverifiedException

// Android game-library client — the mirror of the Apple client's LibraryClient.swift. Fetches a
// host's unified game library from its management REST API (`GET /api/v1/library/page`, else
// `GET /api/v1/library`) over **mTLS**: the paired client presents its persistent cert/key (the
// same identity the host paired over QUIC), and the host's own certificate is pinned. The TLS is
// core's ([NativeBridge.nativeHttpsRequest]): Android's has no ML-DSA-87 certificates, which a
// host's pin moves to. Reads the library and what is running; writes go through [mgmtCall].
// Mirrors the GameEntry/Artwork schema in crates/host/punktfunk-host/src/library.rs.

/** The management API's default port — matches `mgmt::DEFAULT_PORT` on the host and the Apple client. */
const val DEFAULT_MGMT_PORT = 47990

/**
 * `https://<address>:<port>` for the management API. An IPv6 literal goes in brackets, whether it
 * was saved bare or bracketed — the desktop's `base_url` and Apple's `baseURL`.
 */
fun mgmtBase(address: String, port: Int): String {
    val bare = address.removeSurrounding("[", "]")
    return if (':' in bare) "https://[$bare]:$port" else "https://$bare:$port"
}

/**
 * A title's pictures, by URL. Steam art arrives as host-relative proxy paths, resolved to absolute
 * by [LibraryClient]. [logo] is the title's name on a transparent background, so it is no poster.
 */
data class Artwork(val portrait: String?, val header: String?, val hero: String?, val logo: String? = null) {
    /** Poster preference for a 2:3 tile: portrait capsule → header → hero (near-universal fallbacks). */
    val posterCandidates: List<String> get() = listOfNotNull(portrait, header, hero)

    /** In the host's keys, each only when the host names that picture. */
    fun toJson(): JSONObject = JSONObject().apply {
        portrait?.let { put("portrait", it) }
        header?.let { put("header", it) }
        hero?.let { put("hero", it) }
        logo?.let { put("logo", it) }
    }
}

/** One title's play numbers, in the host's keys (`GameEntry.stats`). */
data class GameStats(
    val lastPlayedUnixMs: Long = 0,
    val playTimeMs: Long = 0,
    val lastRunMs: Long = 0,
    val launchCount: Int = 0,
) {
    fun toJson(): JSONObject = JSONObject()
        .put("last_played_unix_ms", lastPlayedUnixMs)
        .put("play_time_ms", playTimeMs)
        .put("last_run_ms", lastRunMs)
        .put("launch_count", launchCount)

    companion object {
        /** A missing number reads as zero: numbers are never worth an empty library. */
        fun from(o: JSONObject?): GameStats? = o?.let {
            GameStats(
                lastPlayedUnixMs = it.optLong("last_played_unix_ms"),
                playTimeMs = it.optLong("play_time_ms"),
                lastRunMs = it.optLong("last_run_ms"),
                launchCount = it.optInt("launch_count"),
            )
        }

        /**
         * The numbers a title of a host's answer shows [profile], the one the request named. The
         * host counts everyone's play in [stats], which a device that acts as nobody (null) shows,
         * and the profile's own in `stats.mine`, absent until that profile launches the title.
         * `clients/shared/play-number-vectors.json` pins this here, in Rust and in Swift.
         */
        fun of(stats: JSONObject?, profile: String?): GameStats? =
            from(if (profile == null) stats else stats?.optJSONObject("mine"))
    }
}

/**
 * One title in the unified library. [id] is store-qualified (`steam:<appid>` / `custom:<id>`).
 *
 * [role] is `"game"` (the default, and what an older host omits) or `"launcher"` — an entry that
 * opens the launcher itself (Steam Big Picture, Heroic) rather than a title. Kept a plain nullable
 * String on purpose: the host owns the vocabulary, and an unknown future value must degrade to a
 * game rather than break the decode (design D4).
 *
 * [icon] is the token for the entry's brand mark (`"steam"`, `"heroic"`) — never art, never a URL.
 * Null on every older host and on every ordinary title.
 */
data class GameEntry(
    val id: String,
    val store: String,
    val title: String,
    val art: Artwork,
    val role: String? = null,
    val icon: String? = null,
    /**
     * The host's platform tag (`platform` in the catalog — a ROM manager's console name; Steam
     * sets none). What the console's Collections group by; carried through verbatim.
     */
    val platform: String? = null,
    /**
     * The rest of the host's `GameMeta` that a screen has room for. Every one is absent on an
     * older host, which simply shows less.
     */
    val developer: String? = null,
    val releaseYear: Int? = null,
    val genres: List<String> = emptyList(),
    /** What age boards gave the title, for the shelf's age filter. */
    val ageRatings: List<AgeRating> = emptyList(),
    /**
     * The play numbers of who the catalog was fetched as: the person's own, else everyone's
     * ([GameStats.of]). Null for a title they never launched.
     */
    val stats: GameStats? = null,
    /** A title a plugin installs. Null is installed, as every other title is. */
    val install: TitleInstall? = null,
    /** What the host sets for this game's stream; null from an older host or when it sets none. */
    val overrides: GameOverrides? = null,
) {
    val isCustom: Boolean get() = store == "custom"

    /** Whether this entry opens a launcher rather than a game. */
    val isLauncher: Boolean get() = role == "launcher"

    /** The synthetic desktop tile rather than one of the host's titles. */
    val isDesktop: Boolean get() = id == DESKTOP_ID

    companion object {
        /**
         * The desktop tile's id — the synthetic entry every shelf leads with, so the library is
         * never a dead end for the desktop-only user and a host with no plugins is still one tap
         * from streaming. The NUL prefix is the Rust console's (`DESKTOP_ID` in
         * `pf_client_core::library`): a host title id is a store reference, and none can start
         * with a NUL.
         *
         * Presentation only. Never persisted, never fetched, never grouped.
         */
        const val DESKTOP_ID = "\u0000desktop"

        /** The tile itself. [title] reads "Resume …" when the host already has something up. */
        fun desktop(title: String) = GameEntry(
            id = DESKTOP_ID,
            store = "",
            title = title,
            art = Artwork(portrait = null, header = null, hero = null),
        )
    }

    /**
     * The brand-icon token, re-validated rather than taken on trust.
     *
     * The host checks the shape on the way in, so this only fires for a host older than that
     * check or one that isn't ours. It costs a scan of a short string and means no consumer has
     * to wonder what it is about to look up.
     */
    val iconToken: String? get() = icon?.takeIf { t ->
        t.isNotEmpty() && t.length <= 32 && t[0] in 'a'..'z' &&
            t.all { it in 'a'..'z' || it in '0'..'9' || it == '-' }
    }

    /**
     * Display name for the store badge — the same table the other clients use
     * (`pf-console-ui::library::store_label`). A store's own name is shown as it is.
     */
    val storeLabel: Say get() = storeName ?: say(R.string.lib_store_other)

    /**
     * The poster badge. A `custom` entry names its [platform] where it has one: an emulator's ROM
     * reads "Wii", not "Custom". Every other store keeps [storeLabel]. Same rule as
     * `pf_client_core::library::badge_label`.
     */
    val badgeLabel: Say get() =
        platform?.trim()?.takeIf { store == "custom" && it.isNotEmpty() }?.let(Say::Text) ?: storeLabel

    /**
     * The line under a tile's title: "Launcher" or [badgeLabel], then [stat] where the sort or the
     * row has one for this title. The screen joins the parts with " · ". Same rule as
     * `pf_client_core::library_rows::tile_meta`.
     */
    fun tileMeta(stat: String?): List<Say> = listOfNotNull(
        if (isLauncher) say(R.string.lib_launcher) else badgeLabel,
        stat?.takeIf { it.isNotEmpty() }?.let(Say::Text),
    )

    /** Whether [store] is an id this build has a name for; an unknown one reads as "Game". */
    val hasStoreName: Boolean get() = storeName != null

    private val storeName: Say? get() = when (store) {
        "steam" -> Say.Text("Steam")
        "custom" -> say(R.string.lib_store_custom)
        "heroic" -> Say.Text("Heroic")
        "lutris" -> Say.Text("Lutris")
        "epic" -> Say.Text("Epic")
        "gog" -> Say.Text("GOG")
        "xbox" -> Say.Text("Xbox")
        else -> null
    }
}

/**
 * Design D4: launcher entries lead the shelf, keeping the host's title order within each group.
 * Applied once where the library is fetched, so no screen has to remember the rule — and a library
 * without launcher entries comes back untouched.
 */
fun List<GameEntry>.launchersFirst(): List<GameEntry> {
    val launchers = filter { it.isLauncher }
    return if (launchers.isEmpty()) this else launchers + filterNot { it.isLauncher }
}

/** Fetch outcome — three states so the UI can guide setup (the common case is "not paired yet"). */
sealed class LibraryResult {
    /**
     * [profile]: the one the catalog was fetched as, which its cache entry is filed under; null
     * the box's. [seq]: where a [LibraryWatch] starts, the first page's `event_seq`; null opens none.
     */
    data class Ok(val games: List<GameEntry>, val profile: String? = null, val seq: Long? = null) : LibraryResult()
    data class Unauthorized(val message: Say) : LibraryResult()

    /** [settled]: asking again gives the same answer. */
    data class Error(val message: Say, val settled: Boolean = false) : LibraryResult()

    /**
     * Is this the "can't reach it" failure — the only one worth waiting out?
     *
     * A rejected certificate does not become acceptable by retrying, and asking an unpaired host
     * [LibraryClient.WAKE_ATTEMPTS] times only delays telling the user what is actually wrong.
     * Lives here rather than at the call site so the retry loop and the error copy can never
     * disagree about which failures are transient.
     */
    val isTransient: Boolean get() = this is Error && !settled
}

/** `GET /api/v1/status`, the slice a client reads. */
data class HostStatus(
    val games: List<RunningGame> = emptyList(),
    val downloads: List<Download> = emptyList(),
    /** This device's live grants; null from a host that predates the field. */
    val grants: Int? = null,
)

/** A title's files on the host, from the library entry's `install`. */
data class TitleInstall(
    /** `installed` or `missing`; a word this build doesn't know reads as installed. */
    val state: String,
    /** The download size while missing, the size on disk once installed. */
    val sizeBytes: Long? = null,
    /** Free space where the download goes. */
    val freeBytes: Long? = null,
) {
    val missing: Boolean get() = state == "missing"

    /** The wire's shape, which the library cache stores too. */
    fun toJson(): JSONObject = JSONObject().put("state", state).apply {
        sizeBytes?.let { put("size_bytes", it) }
        freeBytes?.let { put("free_bytes", it) }
    }

    companion object {
        fun from(o: JSONObject?): TitleInstall? = o?.let {
            TitleInstall(
                state = it.optString("state"),
                sizeBytes = if (it.has("size_bytes")) it.optLong("size_bytes") else null,
                freeBytes = if (it.has("free_bytes")) it.optLong("free_bytes") else null,
            )
        }
    }
}

/**
 * What a title menu offers for a title's files; at most one applies. The rules and words are the
 * Rust client's (`pf_client_core::library::InstallAction`).
 */
enum class InstallAction {
    Install, Pause, Resume, Remove;

    /** The menu row: `Install · 26 GB (212 GB free)`, `Remove download · 26 GB`. */
    fun label(install: TitleInstall?): Say {
        val size = install?.sizeBytes?.let { humanBytes(it) }
        return when (this) {
            Install -> {
                val free = install?.freeBytes?.let { humanBytes(it) }
                when {
                    size != null && free != null -> say(R.string.lib_install_size_free, size, free)
                    size != null -> say(R.string.lib_install_size, size)
                    else -> say(R.string.lib_install)
                }
            }
            Pause -> say(R.string.lib_download_pause)
            Resume -> say(R.string.lib_download_resume)
            Remove ->
                if (size != null) say(R.string.lib_download_remove_size, size) else say(R.string.lib_download_remove)
        }
    }

    companion object {
        /** The one row, if any. Null [grants] (an older host) allows starting a download only. */
        fun forTitle(install: TitleInstall?, download: Download?, grants: Int?): InstallAction? {
            if (install == null) return null
            val launch = grants == null || grants and SessionAccess.LAUNCH != 0
            val manage = grants != null && grants and SessionAccess.MANAGE_GAMES != 0
            val action = when (download?.state) {
                "queued", "downloading" -> Pause
                "installing" -> return null
                "paused" -> Resume
                "done" -> Remove
                else -> if (install.missing) Install else Remove
            }
            val allowed = if (action == Install || action == Resume) launch else manage
            return action.takeIf { allowed }
        }
    }
}

/** A tile's mark for a title's files; an installed title has none. Same words as the Rust tiles. */
data class TileBadge(
    /** `download`, `pause` or `alert`; `host` marks the host's stream settings. */
    val icon: String,
    /** `42%`, `26 GB`, `Not installed`, `Queued`. */
    val text: Say,
) {
    companion object {
        fun forTitle(install: TitleInstall?, download: Download?): TileBadge? {
            val pct = { d: Download ->
                d.fraction?.let { say(R.string.lib_badge_percent, (it * 100).toInt()) }
                    ?: say(R.string.lib_badge_queued)
            }
            return when {
                download != null && download.live -> TileBadge("download", pct(download))
                download?.state == "paused" -> TileBadge("pause", pct(download))
                download?.state == "failed" -> TileBadge("alert", say(R.string.lib_badge_not_installed))
                install?.missing == true ->
                    TileBadge(
                        "download",
                        install.sizeBytes?.let { humanBytes(it) } ?: say(R.string.lib_badge_not_installed),
                    )
                else -> null
            }
        }
    }
}

/** What asking the host to change a title's files came to. The Rust client's `InstallOutcome`. */
sealed class InstallOutcome {
    data object Done : InstallOutcome()

    /** `403`/`404`/`409` with the host's own sentence. */
    data class Refused(val said: Say) : InstallOutcome()

    /** A host without the route. */
    data object Unsupported : InstallOutcome()
    data class Failed(val why: Say) : InstallOutcome()

    /** The player-facing line. */
    fun notice(action: InstallAction, title: String): Say = when (this) {
        Done -> when (action) {
            InstallAction.Install, InstallAction.Resume -> say(R.string.lib_install_started, title)
            InstallAction.Pause -> say(R.string.lib_download_paused_done, title)
            InstallAction.Remove -> say(R.string.lib_removed, title)
        }
        is Refused -> said
        Unsupported -> say(R.string.lib_install_unsupported)
        is Failed -> say(
            when (action) {
                InstallAction.Install -> R.string.lib_install_failed
                InstallAction.Resume -> R.string.lib_resume_failed
                InstallAction.Pause -> R.string.lib_pause_failed
                InstallAction.Remove -> R.string.lib_remove_failed
            },
            title, why,
        )
    }

    companion object {
        /** An answer: the host's sentence when it sent one, else the route is missing. */
        fun fromReply(code: Int, said: Say?): InstallOutcome = when {
            code in 200..299 -> Done
            said != null -> Refused(said)
            code == 401 || code == 404 || code == 405 -> Unsupported
            else -> Failed(say(R.string.error_mgmt_refused, code))
        }
    }
}

/**
 * One title's download, from `GET /api/v1/status` `downloads[]`. Its words match the Rust console
 * shell's (`pf_client_core::library::DownloadProgress`), so a report quotes one line either way.
 */
data class Download(
    val appId: String,
    /** `queued` | `downloading` | `paused` | `installing` | `done` | `failed` | `cancelled`. */
    val state: String,
    val doneBytes: Long = 0,
    val totalBytes: Long? = null,
    val rateBps: Long? = null,
    val etaS: Long? = null,
    val phase: String? = null,
    val error: String? = null,
) {
    /** Making progress, or expected to: a launch waits on it. */
    val live: Boolean get() = state == "queued" || state == "downloading" || state == "installing"

    /** 0–1 of the total, when the total is known. */
    val fraction: Float?
        get() = totalBytes?.takeIf { it > 0 }?.let { (doneBytes.toFloat() / it).coerceIn(0f, 1f) }

    /**
     * The segments of `12.3 GB of 26 GB · 48 MB/s · about 4 min left`, or `Installing…`: the
     * screen joins them with " · ".
     */
    fun line(): List<Say> {
        when (state) {
            "queued" -> return listOf(say(R.string.lib_download_queued))
            "installing" -> return listOf(phase?.let { Say.Text(it) } ?: say(R.string.lib_download_installing))
        }
        val total = totalBytes?.takeIf { it > 0 }
        val parts = mutableListOf(
            if (total != null) say(R.string.lib_download_progress, humanBytes(doneBytes), humanBytes(total))
            else say(R.string.lib_download_so_far, humanBytes(doneBytes)),
        )
        if (state == "downloading") {
            rateBps?.let { parts.add(say(R.string.lib_download_rate, humanBytes(it))) }
            etaS?.let {
                parts.add(
                    when {
                        it < 60 -> say(R.string.lib_download_eta_soon)
                        it < 3600 -> say(R.string.lib_download_eta_minutes, (it + 30) / 60)
                        else -> say(R.string.lib_download_eta_hours, it / 3600, (it % 3600) / 60)
                    },
                )
            }
        }
        return parts
    }

    /** Why a launch that waited on it didn't start the title; null while it may still. */
    fun stopped(title: String): Say? = when (state) {
        "failed" ->
            error?.let { say(R.string.launch_download_failed_reason, title, it) }
                ?: say(R.string.launch_download_failed, title)
        "cancelled" -> say(R.string.launch_download_cancelled, title)
        "paused" -> say(R.string.launch_download_paused, title)
        else -> null
    }
}

/**
 * Decimal units, as stores count: `12.3 GB`, `48 MB`, `512 kB`. The figure is written for
 * [locale]: no grouping, one decimal below 100.
 */
fun humanBytes(n: Long, locale: Locale = Locale.getDefault()): Say {
    val (value, unit) = when {
        n >= 1_000_000_000L -> n / 1e9 to R.string.common_size_gb
        n >= 1_000_000L -> n / 1e6 to R.string.common_size_mb
        else -> n / 1e3 to R.string.common_size_kb
    }
    val rounded = Math.round(value * 10) / 10.0
    val whole = value >= 100 || rounded % 1.0 == 0.0
    val figure = NumberFormat.getNumberInstance(locale).apply {
        isGroupingUsed = false
        minimumFractionDigits = if (whole) 0 else 1
        maximumFractionDigits = if (whole) 0 else 1
    }
    return say(unit, if (whole) figure.format(Math.round(value)) else figure.format(rounded))
}

/**
 * One game the host currently has launched, from `GET /api/v1/status`.
 *
 * A deliberately partial mirror of the host's `ActiveGame`: only the fields a client can act on.
 * The web console's view of this payload carries more (the grace countdown, the seat), and none
 * of that is a player's business from the library shelf.
 */
data class RunningGame(
    /**
     * Store-qualified library id (`steam:570`) — the key that lines this up with a [GameEntry].
     * Null for an operator-typed GameStream command, which has no catalog entry behind it.
     */
    val appId: String?,
    val title: String,
    /**
     * `launching` | `running` | `window` | `exited` | `untracked` | `grace` | `detached`. A plain
     * String on purpose: the host owns the vocabulary and adds to it, so an unknown value must
     * never fail the decode of the whole list.
     */
    val state: String,
    /** `running`, and the host will report `window` once the game's window is up. */
    val awaitingWindow: Boolean = false,
    /** The live session streaming it; null for a game nobody streams. */
    val sessionId: Long? = null,
    /** This device may end it ([LibraryClient.endGame]): a game it launched. False from an older host. */
    val endable: Boolean = false,
    /** `native` | `gamestream` | `local`, the last for a game started on the host's own screen. */
    val plane: String = "",
) {
    /** A game this device launched that a live session streams: what an in-stream End game ends. */
    val streamedHere: Boolean get() = endable && sessionId != null && appId != null

    /**
     * Is this title *up on the host right now* — i.e. would picking it take the player back into
     * it rather than start it?
     *
     * `untracked` counts: the host cannot follow that process, but it did launch it and has no
     * evidence it stopped. `grace` counts too — its session is gone but the game is still running,
     * which is precisely the case where getting back in promptly matters most. Only a confirmed
     * `exited` does not.
     */
    val isUp: Boolean get() = state != "exited"

    /**
     * Would a launch of the title by this device take it back into this very game? The host hands
     * back the copy this device started; another device's game, or one started on the host's own
     * screen, it starts a second time.
     */
    val resumable: Boolean get() = isUp && endable && plane != "local" && appId != null
}

/** The first game up with a title to show: a host card's "Playing …". */
fun List<RunningGame>.nowPlaying(): String? = firstOrNull { it.isUp && it.title.isNotEmpty() }?.title

/** The game this device left running, for a host card's Resume. */
fun List<RunningGame>.toResume(): RunningGame? = firstOrNull { it.resumable && it.title.isNotEmpty() }

/**
 * What is up, by library id. Two sessions can have the same title up (the host admits concurrent
 * sessions); the endable one, sorted last, stands for it: it carries End game and Resume.
 */
fun List<RunningGame>.byTitle(): Map<String, RunningGame> =
    filter { it.isUp }.sortedBy { it.endable }.mapNotNull { g -> g.appId?.let { it to g } }.toMap()

/** What asking the host to end a game came to (`POST /api/v1/game/end`). The Rust client's `GameEnd`. */
sealed class GameEnd {
    data object Ended : GameEnd()
    /** 409: the host had nothing of this title left to end. */
    data object NotRunning : GameEnd()
    /** 401/404: a host that predates ending games from a device. */
    data object Unsupported : GameEnd()
    /** 403: this device's access to the host expired. */
    data object Expired : GameEnd()
    data class Failed(val why: Say) : GameEnd()

    /** The game is gone, so a stream that was playing it can end. */
    val gameGone: Boolean get() = this == Ended || this == NotRunning

    /** The player-facing line. The Rust, Swift and web clients use the same words. */
    fun notice(title: String): Say = when (this) {
        Ended -> say(R.string.lib_end_game_done, title)
        NotRunning -> say(R.string.lib_end_game_not_running, title)
        Unsupported -> say(R.string.lib_end_game_unsupported)
        Expired -> say(R.string.lib_end_game_expired)
        is Failed -> say(R.string.lib_end_game_failed, title, why)
    }

    companion object {
        fun fromStatus(code: Int): GameEnd = when (code) {
            in 200..299 -> Ended
            409 -> NotRunning
            401, 404 -> Unsupported
            403 -> Expired
            else -> Failed(say(R.string.error_mgmt_refused, code))
        }
    }
}

object LibraryClient {
    private const val TAG = "LibraryClient"

    /** Titles a request: the host's ceiling for one page. */
    internal const val PAGE_LIMIT = 200

    /** 500 pages of 200 is 100 000 titles. A host whose cursor never runs out stops here. */
    internal const val MAX_PAGES = 500

    /**
     * What walking the pages came to: the catalog and the first page's `event_seq` (the oldest of
     * the walk, so a watch from it misses no change made while later pages were read), or the
     * status that stopped it.
     */
    internal sealed class Walk {
        data class Done(val games: List<GameEntry>, val seq: Long? = null) : Walk()
        data class Refused(val code: Int) : Walk()
    }

    /** The request path of one page. The cursor is the host's own text, so it is encoded. */
    internal fun pagePath(cursor: String?): String =
        "/api/v1/library/page?limit=$PAGE_LIMIT" +
            (cursor?.let { "&cursor=" + java.net.URLEncoder.encode(it, "UTF-8") } ?: "")

    /**
     * The whole catalog, a page at a time, so no answer grows with the library. [get] takes the
     * cursor of the page before and answers one page's status and body, asked as [profile]. Only
     * rows [keep] takes are listed. Any page failing fails the walk: half a catalog is not one.
     */
    internal fun walkPages(
        base: String,
        profile: String? = null,
        keep: (JSONObject) -> Boolean = { true },
        get: (cursor: String?) -> Pair<Int, String>,
    ): Walk {
        val games = ArrayList<GameEntry>()
        var seq: Long? = null
        var cursor: String? = null
        repeat(MAX_PAGES) { at ->
            val (code, body) = get(cursor)
            if (code != 200) return Walk.Refused(code)
            val page = JSONObject(body)
            if (at == 0 && !page.isNull("event_seq")) seq = page.optLong("event_seq")
            games += parseItems(page.getJSONArray("items"), base, profile, keep)
            val next = str(page, "next_cursor")
            // A cursor that does not move would ask for the same page forever.
            if (next == null || next == cursor) return Walk.Done(games, seq)
            cursor = next
        }
        return Walk.Done(games, seq)
    }

    /**
     * The catalog as [profile] plays it (`as=`), else the box's. [get] answers one path's status
     * and body. A host older than the paged route refuses it, so `GET /api/v1/library` answers
     * whole instead. A profile the host no longer holds (404 `profile_unknown`) is asked once more
     * as the box, and that answer stands, as the box's. The seq is the first page's `event_seq` in
     * the walk that stood. `clients/shared/library-profile-vectors.json` pins this here, in Rust
     * and in Swift. A refusal maps through [refused].
     */
    internal fun catalog(profile: String?, base: String, get: (path: String) -> Pair<Int, String>): LibraryResult {
        var gone = false
        fun walk(profile: String?): LibraryResult {
            val ask = { path: String ->
                val scoped = if (profile == null) path else
                    path + (if ('?' in path) "&as=" else "?as=") + java.net.URLEncoder.encode(profile, "UTF-8")
                get(scoped).also { (code, body) ->
                    gone = profile != null && code == 404 &&
                        runCatching { JSONObject(body).optString("code") }.getOrNull() == "profile_unknown"
                }
            }
            return when (val walked = walkPages(base, profile) { cursor -> ask(pagePath(cursor)) }) {
                is Walk.Done -> LibraryResult.Ok(walked.games.launchersFirst(), profile, walked.seq)
                is Walk.Refused -> if (walked.code in setOf(401, 403, 404) && !gone) {
                    val (code, body) = ask("/api/v1/library")
                    if (code == 200) LibraryResult.Ok(parse(body, base, profile), profile) else refused(code)
                } else {
                    refused(walked.code)
                }
            }
        }
        val first = walk(profile)
        return if (gone) walk(null) else first
    }

    /**
     * [catalog] over [mtlsHttpClient]'s lanes: [streamPort] first, then [mgmtBase] over HTTPS.
     * [pins] are the paired host's ([io.unom.punktfunk.kit.security.KnownHost.pins]); a host
     * with no name was never paired. BLOCKING — call from a background dispatcher.
     */
    fun fetch(
        address: String,
        mgmtPort: Int = DEFAULT_MGMT_PORT,
        id: ClientIdentity,
        pins: HostPins,
        streamPort: Int = 0,
        profile: String?,
    ): LibraryResult {
        if (pins.name.isBlank()) {
            return LibraryResult.Unauthorized(say(R.string.android_lib_error_unpaired_first))
        }
        val client = mtlsHttpClient(id, address, pins, streamPort)
        val base = mgmtBase(address, mgmtPort)
        val get = { path: String ->
            client.newCall(Request.Builder().url(base + path).build()).execute()
                .use { it.code to it.body.string() }
        }
        return try {
            catalog(profile, base, get)
        } catch (e: HostRefused) {
            e.result
        } catch (e: SSLPeerUnverifiedException) {
            Log.w(TAG, "library fetch from $base", e)
            LibraryResult.Error(say(R.string.android_lib_error_tls))
        } catch (e: Exception) {
            Log.w(TAG, "library fetch from $base", e)
            LibraryResult.Error(say(R.string.android_lib_error_unreachable))
        }
    }

    /**
     * What the host currently has running, from `GET /api/v1/status`.
     *
     * Same lane, same identity: `/status` is on the paired-certificate allowlist (the host's
     * `mgmt::auth::cert_may_access`) alongside `/library`.
     *
     * **Best-effort by contract**: an older host, an unreachable one, or a shape we don't recognize
     * yields an empty list rather than an error. Nothing here is worth failing a library screen
     * over — the worst case is a Resume badge that doesn't appear. BLOCKING; call from IO.
     */
    fun fetchRunning(
        address: String,
        mgmtPort: Int = DEFAULT_MGMT_PORT,
        id: ClientIdentity,
        pins: HostPins,
        streamPort: Int = 0,
    ): List<RunningGame> = fetchStatus(address, mgmtPort, id, pins, streamPort).games

    /**
     * `GET /api/v1/status`: the launched titles and the host's downloads, kept apart because a
     * launch the host declined over its download has no game row left to carry it. Best-effort,
     * as [fetchRunning]. BLOCKING; call from IO.
     */
    fun fetchStatus(
        address: String,
        mgmtPort: Int = DEFAULT_MGMT_PORT,
        id: ClientIdentity,
        pins: HostPins,
        streamPort: Int = 0,
    ): HostStatus = fetchStatusIfAnswered(address, mgmtPort, id, pins, streamPort) ?: HostStatus()

    /** [fetchStatus], or null when the host didn't answer it. BLOCKING; call from IO. */
    fun fetchStatusIfAnswered(
        address: String,
        mgmtPort: Int = DEFAULT_MGMT_PORT,
        id: ClientIdentity,
        pins: HostPins,
        streamPort: Int = 0,
    ): HostStatus? {
        if (pins.name.isBlank()) return null
        return try {
            val client = mtlsHttpClient(id, address, pins, streamPort)
            val req = Request.Builder().url("${mgmtBase(address, mgmtPort)}/api/v1/status").build()
            client.newCall(req).execute().use { resp ->
                if (resp.code != 200) return null
                parseStatus(resp.body.string())
            }
        } catch (_: Exception) {
            null
        }
    }

    /**
     * `POST /api/v1/game/end` for one title, live session included (`streaming`). The host ends it
     * only if this device launched it. BLOCKING; call from IO.
     */
    fun endGame(
        id: ClientIdentity,
        address: String,
        mgmtPort: Int,
        pins: HostPins,
        appId: String,
        streamPort: Int = 0,
    ): GameEnd {
        if (pins.name.isBlank() || appId.isBlank()) return GameEnd.Failed(say(R.string.android_lib_error_host_unpaired))
        val body = JSONObject().put("app_id", appId).put("streaming", true)
        return when (
            val reply = mgmtCall(id, address, mgmtPort, pins, streamPort = streamPort) { base ->
                Request.Builder().url("$base/api/v1/game/end")
                    .post(body.toString().toRequestBody("application/json".toMediaType()))
                    .build()
            }
        ) {
            is MgmtReply.Answer -> GameEnd.fromStatus(reply.code)
            is MgmtReply.Refused, MgmtReply.Unreachable -> GameEnd.Failed(reply.why)
        }
    }

    /**
     * Start, resume, pause or remove a title's download (`/api/v1/library/install/{id}`). A
     * refusal carries the host's own sentence. BLOCKING; call from IO.
     */
    fun changeInstall(
        id: ClientIdentity,
        address: String,
        mgmtPort: Int,
        pins: HostPins,
        appId: String,
        action: InstallAction,
        streamPort: Int = 0,
    ): InstallOutcome {
        if (pins.name.isBlank() || appId.isBlank()) {
            return InstallOutcome.Failed(say(R.string.android_lib_error_host_unpaired))
        }
        val path = "/api/v1/library/install/" + pathSegment(appId)
        val empty = ByteArray(0).toRequestBody(null)
        return when (
            val reply = mgmtCall(id, address, mgmtPort, pins, streamPort = streamPort) { base ->
                when (action) {
                    InstallAction.Install, InstallAction.Resume -> Request.Builder().url(base + path).post(empty)
                    InstallAction.Pause -> Request.Builder().url("$base$path/pause").post(empty)
                    InstallAction.Remove -> Request.Builder().url(base + path).delete()
                }.build()
            }
        ) {
            is MgmtReply.Answer -> InstallOutcome.fromReply(reply.code, reply.apiError)
            is MgmtReply.Refused, MgmtReply.Unreachable -> InstallOutcome.Failed(reply.why)
        }
    }

    /** Title [id] as one path segment: `:` stays, a space is `%20`, `/` and `?` are escaped. */
    internal fun pathSegment(id: String): String =
        java.net.URLEncoder.encode(id, "UTF-8").replace("+", "%20").replace("%3A", ":")

    /** A non-200 answer. 401 and 403 both mean "not paired", as on desktop and Apple. */
    internal fun refused(code: Int): LibraryResult =
        if (code == 401 || code == 403) {
            LibraryResult.Unauthorized(say(R.string.error_mgmt_not_paired))
        } else {
            LibraryResult.Error(say(R.string.error_mgmt_refused, code))
        }

    /** Tries per wake: a cold box takes 20–60 s to serve, and 12 × 5 s covers that. */
    internal const val WAKE_ATTEMPTS = 12
    internal const val WAKE_RETRY_MS = 5_000L

    /** Re-send the magic packet every other attempt: one packet can be missed. */
    internal const val WAKE_RESEND_EVERY = 2

    /**
     * [fetch] across a host's boot window, for both Android shells (the desktop's `spawn_fetch`),
     * as [profile] plays the library.
     *
     * With [autoWake] on and a MAC to send to, a magic packet goes out first, [onWaking] runs
     * once, and the fetch is retried [WAKE_ATTEMPTS] times while it stays transient, resending
     * the packet on the way. Otherwise it is one plain fetch and no packet. Null only when
     * [isCancelled] stopped it before an answer. BLOCKING.
     */
    fun fetchAcrossWake(
        address: String,
        mgmtPort: Int,
        id: ClientIdentity,
        pins: HostPins,
        macs: List<String>,
        autoWake: Boolean,
        profile: String?,
        streamPort: Int = 0,
        isCancelled: () -> Boolean = { false },
        onWaking: () -> Unit = {},
    ): LibraryResult? = acrossWake(
        waking = autoWake && macs.isNotEmpty(),
        fetch = { fetch(address, mgmtPort, id, pins, streamPort, profile) },
        wake = { NativeBridge.nativeWakeOnLan(macs.joinToString(","), address) },
        isCancelled = isCancelled,
        onWaking = onWaking,
        sleep = { Thread.sleep(it) },
    )

    /** [fetchAcrossWake] with its effects passed in, so the cadence is testable off-device. */
    internal fun acrossWake(
        waking: Boolean,
        fetch: () -> LibraryResult,
        wake: () -> Unit,
        isCancelled: () -> Boolean,
        onWaking: () -> Unit,
        sleep: (Long) -> Unit,
    ): LibraryResult? {
        if (waking) {
            wake()
            onWaking()
        }
        val attempts = if (waking) WAKE_ATTEMPTS else 1
        var last: LibraryResult? = null
        for (attempt in 0 until attempts) {
            if (isCancelled()) break
            val res = fetch()
            last = res
            if (!res.isTransient || attempt + 1 >= attempts) break
            if (attempt % WAKE_RESEND_EVERY == WAKE_RESEND_EVERY - 1) wake()
            sleep(WAKE_RETRY_MS)
        }
        return last
    }

    /** The `games[]`, `downloads[]` and `grants` of `/status`; the rest is the console's. */
    internal fun parseStatus(json: String): HostStatus {
        val root = JSONObject(json)
        val downloads = root.optJSONArray("downloads") ?: JSONArray()
        val out = ArrayList<Download>(downloads.length())
        for (i in 0 until downloads.length()) {
            val o = downloads.optJSONObject(i) ?: continue
            out.add(
                Download(
                    appId = o.optString("app_id"),
                    state = o.optString("state"),
                    doneBytes = o.optLong("done_bytes"),
                    totalBytes = if (o.has("total_bytes")) o.optLong("total_bytes") else null,
                    rateBps = if (o.has("rate_bps")) o.optLong("rate_bps") else null,
                    etaS = if (o.has("eta_s")) o.optLong("eta_s") else null,
                    phase = str(o, "phase"),
                    error = str(o, "error"),
                ),
            )
        }
        val grants = if (root.has("grants") && !root.isNull("grants")) root.optInt("grants") else null
        return HostStatus(parseRunning(json), out, grants)
    }

    internal fun parseRunning(json: String): List<RunningGame> {
        val arr = JSONObject(json).optJSONArray("games") ?: return emptyList()
        val out = ArrayList<RunningGame>(arr.length())
        for (i in 0 until arr.length()) {
            val o = arr.optJSONObject(i) ?: continue
            out.add(
                RunningGame(
                    appId = str(o, "app_id"),
                    title = o.optString("title"),
                    state = o.optString("state"),
                    awaitingWindow = o.optBoolean("awaiting_window"),
                    sessionId = if (o.isNull("session_id")) null else o.optLong("session_id"),
                    endable = o.optBoolean("endable"),
                    plane = o.optString("plane"),
                ),
            )
        }
        return out
    }

    private fun parse(json: String, base: String, profile: String?): List<GameEntry> =
        parseItems(JSONArray(json), base, profile).launchersFirst()

    /** The titles of one answer to [profile] that [keep] takes, in the host's order. */
    private fun parseItems(
        arr: JSONArray,
        base: String,
        profile: String?,
        keep: (JSONObject) -> Boolean = { true },
    ): List<GameEntry> {
        val out = ArrayList<GameEntry>(arr.length())
        for (i in 0 until arr.length()) {
            val o = arr.getJSONObject(i)
            if (!keep(o)) continue
            val art = o.optJSONObject("art") ?: JSONObject()
            out.add(
                GameEntry(
                    id = o.optString("id"),
                    store = o.optString("store"),
                    title = o.optString("title"),
                    art = Artwork(
                        portrait = resolveArt(str(art, "portrait"), base),
                        header = resolveArt(str(art, "header"), base),
                        hero = resolveArt(str(art, "hero"), base),
                        logo = resolveArt(str(art, "logo"), base),
                    ),
                    role = str(o, "role"),
                    icon = str(o, "icon"),
                    platform = str(o, "platform"),
                    developer = str(o, "developer"),
                    releaseYear = o.optInt("release_year").takeIf { it > 0 },
                    genres = o.optJSONArray("genres")?.let { g ->
                        (0 until g.length()).mapNotNull { g.optString(it).ifBlank { null } }
                    } ?: emptyList(),
                    ageRatings = AgeRating.from(o.optJSONArray("age_ratings")),
                    stats = GameStats.of(o.optJSONObject("stats"), profile),
                    install = TitleInstall.from(o.optJSONObject("install")),
                    overrides = GameOverrides.from(o.optJSONObject("overrides")),
                ),
            )
        }
        return out
    }

    /** A present, non-null, non-blank JSON string field, else null. */
    private fun str(o: JSONObject, key: String): String? =
        if (o.has(key) && !o.isNull(key)) o.optString(key).ifBlank { null } else null

    /** Host-relative art path (`/api/v1/library/art/...`) → absolute against the host; else unchanged. */
    private fun resolveArt(s: String?, base: String): String? =
        if (s != null && s.startsWith("/")) base + s else s
}

/** What one management-API call came to. */
sealed interface MgmtReply {
    /** Why it is not a success, in the user register: the host's own sentence, else its status. */
    val why: Say

    /**
     * The host answered. [apiError] is the sentence of the `ApiError` envelope, when it sent
     * one: its message by code ([HostText]), else its English.
     */
    data class Answer(val code: Int, val body: String, val apiError: Say?) : MgmtReply {
        val ok: Boolean get() = code in 200..299
        override val why: Say get() = apiError ?: say(R.string.error_mgmt_refused, code)

        companion object {
            fun of(code: Int, body: String) = Answer(code, body, HostText.apiError(body))
        }
    }

    /** The host and this device don't fit each other: [why] names the next move ([HostRefused]). */
    data class Refused(override val why: Say) : MgmtReply

    /** No answer: the connection, the TLS pin or the request itself failed. The cause is logged. */
    data object Unreachable : MgmtReply {
        override val why: Say get() = say(R.string.android_mgmt_unreachable)
    }
}

/**
 * One request to a paired host's management API over [mtlsHttpClient], [streamPort] first. [build]
 * gets the [mgmtBase] URL. [callTimeoutMs] caps the whole call; zero leaves the client's own
 * timeouts. The exception behind [MgmtReply.Unreachable] goes to the log, never to a person.
 * BLOCKING.
 */
fun mgmtCall(
    id: ClientIdentity,
    addr: String,
    mgmtPort: Int,
    pins: HostPins,
    callTimeoutMs: Long = 0,
    streamPort: Int = 0,
    build: (base: String) -> Request,
): MgmtReply = try {
    var client = mtlsHttpClient(id, addr, pins, streamPort)
    if (callTimeoutMs > 0) client = client.newBuilder().callTimeout(callTimeoutMs, TimeUnit.MILLISECONDS).build()
    client.newCall(build(mgmtBase(addr, mgmtPort))).execute().use { MgmtReply.Answer.of(it.code, it.body.string()) }
} catch (e: HostRefused) {
    MgmtReply.Refused(e.why)
} catch (e: Exception) {
    Log.w("pf.mgmt", "mgmt call to $addr", e)
    MgmtReply.Unreachable
}

/**
 * A request ended at the certificates, and only the player can change that. [NeedsUpdate]: the
 * host has no ML-DSA-87 certificate. [PairAgain]: it has one, and this device holds no pin for it.
 */
internal sealed class HostRefused(val why: Say) : IOException("host refused at the certificates") {
    /** This refusal as a library's outcome. A device to pair again is not paired. */
    abstract val result: LibraryResult

    class NeedsUpdate : HostRefused(say(R.string.reject_host_needs_update)) {
        override val result get() = LibraryResult.Error(why, settled = true)
    }

    class PairAgain : HostRefused(say(R.string.reject_pair_again)) {
        override val result get() = LibraryResult.Unauthorized(why)
    }
}

/**
 * An OkHttpClient for [host], used for BOTH the library fetch and the cover-art loads (so a paired
 * client reaches the host's own art proxy). A request to [host] goes through core's pinned TLS
 * ([HostLanes]) with the certificates [id] sends to the host holding [pins] ([mgmtCerts]): only
 * the host's own certificate is accepted, and Android's TLS, which has no ML-DSA-87 certificates,
 * is not involved.
 * Any other origin (an external CDN art URL) takes OkHttp's own TLS on the system's trust and is
 * shown no identity.
 *
 * [streamPort] > 0: every request to [host] tries the host's stream port first, which needs no
 * TCP 47990.
 *
 * A reply past [MAX_REPLY_BYTES] fails the call ([CapReply]), on either route.
 *
 * Core keeps the connections to a host, and runs four requests to it at once. The clients share
 * one pool for the CDNs, so a pool per call does not leave a connection idle for five minutes.
 */
fun mtlsHttpClient(id: ClientIdentity, host: String, pins: HostPins, streamPort: Int = 0): OkHttpClient =
    publicClient.newBuilder().addInterceptor(HostLanes(host, streamPort, id.mgmtCerts(pins))).build()

/** What every [mtlsHttpClient] grows from, so the one connection pool is theirs together. */
private val publicClient: OkHttpClient = OkHttpClient.Builder()
    .addInterceptor(CapReply)
    .connectTimeout(8, TimeUnit.SECONDS)
    .readTimeout(15, TimeUnit.SECONDS)
    .build()

/** How long a dial over the stream port waits before HTTPS takes over. */
internal const val STREAM_WAIT_MS = 3_000

/** The native call behind a route: [NativeBridge.nativeMgmtRequest]'s arguments and reply. */
internal typealias Wire = (
    host: String,
    port: Int,
    certPem: String,
    keyPem: String,
    pinHex: String,
    method: String,
    path: String,
    contentType: String,
    body: ByteArray,
    timeoutMs: Int,
) -> ByteArray?

/**
 * Sends each request to the pinned [host] with [certs]: over its stream port ([tunnel]) when
 * [streamPort] > 0, then over HTTPS to its management port ([https]). The stream port's answer
 * stands, except 401, 403 and 405: a stream port that doesn't stamp the client certificate
 * refuses the paired certificate, and one without PUT or PATCH answers 405. That refusal stands
 * only when HTTPS can't be reached either.
 * A host this device can't talk to until the player acts fails the call with [HostRefused], and
 * HTTPS is not asked after the stream port said so. Another host than the pinned one fails it
 * with an [SSLPeerUnverifiedException]. Any other origin passes straight through.
 */
internal class HostLanes(
    private val host: String,
    private val streamPort: Int,
    private val certs: MgmtCerts,
    private val tunnel: Wire = NativeBridge::nativeMgmtRequest,
    private val https: Wire = NativeBridge::nativeHttpsRequest,
) : Interceptor {
    private val pinnedHost = urlHost(host)

    override fun intercept(chain: Interceptor.Chain): Response {
        val req = chain.request()
        if (req.url.host != pinnedHost) return chain.proceed(req)
        val body = Buffer().also { req.body?.writeTo(it) }.readByteArray()
        val path = req.url.encodedPath + (req.url.encodedQuery?.let { "?$it" } ?: "")
        val contentType = req.body?.contentType()?.toString().orEmpty()
        fun send(wire: Wire, port: Int, wait: Int) =
            wire(host, port, certs.certPem, certs.keyPem, certs.pinHex, req.method, path, contentType, body, wait)
                ?.let(::nativeReply)?.also { (code, _) -> refusal(code)?.let { throw it } }
        val tunnelled = if (streamPort > 0) {
            send(tunnel, streamPort, STREAM_WAIT_MS)?.let { (code, bytes) -> answer(req, code, bytes) }
        } else {
            null
        }
        if (tunnelled != null && tunnelled.code !in setOf(401, 403, 405)) return tunnelled
        val reply = send(https, req.url.port, dialMs(chain))
            ?: return tunnelled ?: throw IOException("no answer from the host")
        tunnelled?.close()
        return answer(req, reply.first, reply.second)
    }

    /**
     * What core's two statuses below HTTP's own mean: `1` is a host with no ML-DSA-87
     * certificate, `0` one that is not what [certs] pins. Pinned by its name alone, that is every
     * host with an ML-DSA-87 certificate.
     */
    private fun refusal(code: Int): IOException? = when {
        code == HOST_NEEDS_UPDATE -> HostRefused.NeedsUpdate()
        code != NOT_THE_PINNED_HOST -> null
        certs.pqPinned -> SSLPeerUnverifiedException("not the host this device pinned")
        else -> HostRefused.PairAgain()
    }

    /** The connect timeout, or the whole call's when that is shorter. */
    private fun dialMs(chain: Interceptor.Chain): Int {
        val call = TimeUnit.NANOSECONDS.toMillis(chain.call().timeout().timeoutNanos())
        val connect = chain.connectTimeoutMillis()
        return if (call > 0 && call < connect) call.toInt() else connect
    }

    private fun answer(req: Request, code: Int, body: ByteArray): Response =
        Response.Builder().request(req).protocol(Protocol.HTTP_1_1).code(code).message("")
            .body(body.toResponseBody()).build()
}

/**
 * A [NativeBridge.nativeMgmtRequest] or [NativeBridge.nativeHttpsRequest] reply: two bytes of
 * big-endian status, then the body. Two statuses are core's own: [NOT_THE_PINNED_HOST] and
 * [HOST_NEEDS_UPDATE].
 */
internal fun nativeReply(reply: ByteArray): Pair<Int, ByteArray>? =
    if (reply.size < 2) null
    else (((reply[0].toInt() and 0xff) shl 8) or (reply[1].toInt() and 0xff)) to reply.copyOfRange(2, reply.size)

/** A [nativeReply] status: the host's certificate is not the pinned one. */
private const val NOT_THE_PINNED_HOST = 0

/** A [nativeReply] status: the host has no ML-DSA-87 certificate. */
private const val HOST_NEEDS_UPDATE = 1

/** 16 MiB, the reply cap of the Rust and Apple management clients. */
internal const val MAX_REPLY_BYTES = 16L shl 20

/**
 * Reads each reply into memory before any caller sees it. A body that states or reaches more than
 * [MAX_REPLY_BYTES] fails the call with an IOException, read no further than one 8 KiB segment past
 * the cap. It sees the body after OkHttp has gunzipped it, so it counts decoded bytes. A caller
 * that streams a body needs another client.
 */
internal object CapReply : Interceptor {
    override fun intercept(chain: Interceptor.Chain): Response = chain.proceed(chain.request()).use { resp ->
        val source = resp.body.source()
        if (resp.body.contentLength() > MAX_REPLY_BYTES || source.request(MAX_REPLY_BYTES + 1)) {
            throw IOException("reply over $MAX_REPLY_BYTES bytes")
        }
        val whole = Buffer().apply { writeAll(source) }
        resp.newBuilder().body(whole.asResponseBody(resp.body.contentType(), whole.size)).build()
    }
}

/** [address] as OkHttp names a request URL's host: lowercased, IPv6 unbracketed. */
internal fun urlHost(address: String): String =
    mgmtBase(address, DEFAULT_MGMT_PORT).toHttpUrlOrNull()?.host ?: address
