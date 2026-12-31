package io.unom.punktfunk.console

import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.NativeBridge.ConsolePush
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.Say
import io.unom.punktfunk.kit.library.Artwork
import io.unom.punktfunk.kit.library.GameEntry
import io.unom.punktfunk.kit.library.Hide
import io.unom.punktfunk.kit.library.HideOutcome
import io.unom.punktfunk.kit.library.InstallAction
import io.unom.punktfunk.kit.library.InstallOutcome
import io.unom.punktfunk.kit.library.LibraryCache
import io.unom.punktfunk.kit.library.LibraryClient
import io.unom.punktfunk.kit.library.LibraryResult
import io.unom.punktfunk.kit.library.LibraryWatch
import io.unom.punktfunk.kit.library.mgmtBase
import io.unom.punktfunk.kit.pictureUrl
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.posterHttp
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.Semaphore
import java.util.concurrent.atomic.AtomicLong
import kotlin.concurrent.thread
import okhttp3.CacheControl
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener

// The console's library pipeline, run by [SkiaConsole]: the shelf fetch and its posters, the
// title writes (end a game, change a download, hide or show one), and a profile's hidden list.

private val artPool = Executors.newFixedThreadPool(3) { r -> Thread(r, "pf-console-art").apply { isDaemon = true } }

/** The library fetch in flight (its generation; a newer one supersedes it). */
private val fetchGen = AtomicLong(0)

/** The profile the console's shelf is for, and its cached catalog's: a remembered pick only. */
internal fun consoleProfile(kh: KnownHost?): String? = kh?.asProfile?.takeIf { it.remember }?.id

/** End a title this device launched, say how it went, then re-read what the host runs. */
internal fun SkiaConsole.endGame(c: JSONObject) {
    val res = appContext?.resources ?: return
    val addr = c.optString("addr"); val mgmt = c.optInt("mgmt"); val fp = c.optString("fp_hex")
    val appId = c.optString("app_id"); val title = c.optString("title")
    val id = identity
    if (id == null) {
        notice(identities.blockedMessage())
        return
    }
    ioPool.execute {
        val outcome = LibraryClient.endGame(id, addr, mgmt, pins(fp), appId, streamPort(fp))
        state.launch {
            notice(outcome.notice(title).words(res))
            fetchLibrary(c, refreshOnly = true)
        }
    }
}

/**
 * Start, resume, pause or remove a title's download, say how it went, then re-read the host:
 * the whole catalog after a removal (the title's tile turns to "not installed"), else `/status`.
 */
internal fun SkiaConsole.changeInstall(c: JSONObject) {
    val res = appContext?.resources ?: return
    val addr = c.optString("addr"); val mgmt = c.optInt("mgmt"); val fp = c.optString("fp_hex")
    val appId = c.optString("app_id"); val title = c.optString("title")
    val action = runCatching { InstallAction.valueOf(c.optString("action")) }.getOrNull() ?: return
    val id = identity
    if (id == null) {
        notice(identities.blockedMessage())
        return
    }
    ioPool.execute {
        val outcome = LibraryClient.changeInstall(id, addr, mgmt, pins(fp), appId, action, streamPort(fp))
        state.launch {
            notice(outcome.notice(action, title).words(res))
            val removed = outcome == InstallOutcome.Done && action == InstallAction.Remove
            fetchLibrary(c, refreshOnly = !removed)
        }
    }
}

/**
 * The library pipeline (the desktop's `spawn_fetch`): cached shelf first, then
 * [LibraryClient.fetchAcrossWake], then the running set and the posters — each poster
 * fetched over the same mTLS client and pushed as bytes. The list and phase go up under the
 * command's `req`; a refetch this shell starts reuses the last one, and only for its host.
 * A wake takes the MACs of the record the pin names, else of the placeholder at `addr` and
 * `port`, the stream port ([io.unom.punktfunk.kit.security.KnownHostStore.resolve]).
 */
internal fun SkiaConsole.fetchLibrary(c: JSONObject, refreshOnly: Boolean) {
    val app = appContext ?: return
    val addr = c.optString("addr"); val mgmt = c.optInt("mgmt"); val fp = c.optString("fp_hex")
    val id = identity
    val kh = services.store.resolve(fp, addr, c.optInt("port"))
    val port = kh?.port ?: c.optInt("port")
    if (refreshOnly) {
        // Silent path — no notice, but blockedMessage() still re-kicks a failed identity load.
        if (id == null) { identities.blockedMessage(); return }
        // A newer fetch owns the shelf by the time a slow host answers: not its titles.
        val gen = fetchGen.get()
        ioPool.execute {
            val status = LibraryClient.fetchStatus(addr, mgmt, id, pins(fp), port)
            val games = status.games
            state.launch {
                if (handle == 0L) return@launch
                if (gen == fetchGen.get()) {
                    NativeBridge.nativeConsolePush(
                        handle,
                        ConsolePush.LIBRARY_DOWNLOADS,
                        ConsoleJson.downloads(status.downloads, status.grants),
                    )
                    NativeBridge.nativeConsolePush(handle, ConsolePush.LIBRARY_RUNNING, ConsoleJson.runningGames(games))
                }
                // The carousel behind the shelf shows the same fact from its own map; this
                // answer is fresher than anything its TTL would fetch.
                services.nowPlayingAt[fp] = android.os.SystemClock.elapsedRealtime()
                recordNowPlaying(fp, games)
            }
        }
        return
    }
    val req = state.now {
        c.optJSONObject("req")?.also { libraryReq = fp to it } ?: libraryReq?.takeIf { it.first == fp }?.second
    } ?: return // the console has moved off this host: no shelf to refill
    val gen = fetchGen.incrementAndGet()
    shelfWatch = null
    // The same host's titles stay on screen until this fetch answers, and their pages still ask.
    state.now { if (shelfArt?.fp != fp) shelfArt = null }
    NativeBridge.nativeConsolePush(handle, ConsolePush.LIBRARY_BEGIN, "{}")
    // The Running row stands from the shelf's first frame, before the host is asked.
    services.nowPlaying[fp]?.let {
        NativeBridge.nativeConsolePush(handle, ConsolePush.LIBRARY_RUNNING, ConsoleJson.runningGames(it))
    }
    if (id == null) {
        NativeBridge.nativeConsolePush(
            handle, ConsolePush.LIBRARY_PHASE, ConsoleJson.libraryError(req, app.getString(R.string.lib_load_failed), identities.blockedMessage(), true),
        )
        return
    }
    val cache = LibraryCache.standard(app.cacheDir)
    val cacheKey = LibraryCache.keyFor(kh, fp)
    // The console plays as a remembered pick only, so its shelf is that profile's.
    val profile = consoleProfile(kh)
    val autoWake = state.now { settings.autoWakeEnabled }
    ioPool.execute {
        val cached = cache.load(cacheKey, profile)?.games?.takeIf { it.isNotEmpty() }
        if (cached != null) {
            state.launch {
                if (gen != fetchGen.get()) return@launch
                shelfArt = ShelfArt(fp, id, addr, cached)
                NativeBridge.nativeConsolePush(handle, ConsolePush.LIBRARY_CACHED, ConsoleJson.libraryGames(req, cached))
            }
            // The covers the disk holds stand before the host is asked for its list.
            pumpArt(cached, gen, id, addr, fp, offline = true)
        }
        val result = LibraryClient.fetchAcrossWake(
            addr, mgmt, id, pins(fp),
            // No wake for a host no sweep has asked: Home fetches at start, and that is no wish to play.
            macs = kh?.takeIf { it.id in services.asked }?.mac.orEmpty(),
            autoWake = autoWake,
            profile = profile,
            streamPort = port,
            isCancelled = { gen != fetchGen.get() },
            onWaking = { state.launch { if (gen == fetchGen.get()) NativeBridge.nativeConsolePush(handle, ConsolePush.LIBRARY_STALE, "1") } },
        )
        if (gen != fetchGen.get()) return@execute
        when (val r = result) {
            is LibraryResult.Ok -> {
                val games = r.games
                cache.store(cacheKey, r.profile, games)
                val up = LibraryClient.fetchRunning(addr, mgmt, id, pins(fp), port)
                state.launch {
                    if (gen != fetchGen.get()) return@launch
                    shelfArt = ShelfArt(fp, id, addr, games)
                    NativeBridge.nativeConsolePush(handle, ConsolePush.LIBRARY_GAMES, ConsoleJson.libraryGames(req, games))
                    NativeBridge.nativeConsolePush(handle, ConsolePush.LIBRARY_STALE, "0")
                    NativeBridge.nativeConsolePush(handle, ConsolePush.LIBRARY_RUNNING, ConsoleJson.runningGames(up))
                }
                pumpArt(games, gen, id, addr, fp, offline = false)
                val since = r.seq ?: return@execute
                val known = games.mapTo(HashSet()) { it.id }
                watchShelf(ShelfWatch(req, gen, id, addr, mgmt, port, fp, profile, cache, cacheKey, since, known))
            }
            is LibraryResult.Unauthorized -> {
                state.launch {
                    if (gen != fetchGen.get()) return@launch
                    if (cached != null) NativeBridge.nativeConsolePush(handle, ConsolePush.LIBRARY_STALE, "2")
                    else NativeBridge.nativeConsolePush(
                        handle, ConsolePush.LIBRARY_PHASE, ConsoleJson.libraryError(req, app.getString(R.string.lib_load_not_paired), r.message.words(app.resources), canRetry = false, pair = true),
                    )
                }
            }
            is LibraryResult.Error -> {
                state.launch {
                    if (gen != fetchGen.get()) return@launch
                    if (cached != null) NativeBridge.nativeConsolePush(handle, ConsolePush.LIBRARY_STALE, "2")
                    else NativeBridge.nativeConsolePush(
                        handle, ConsolePush.LIBRARY_PHASE, ConsoleJson.libraryError(req, app.getString(R.string.lib_load_failed), r.message.words(app.resources), true),
                    )
                }
            }
            null -> {}
        }
    }
}

/** The shelf's library watch (its generation; a newer watch or a [watchWhile] ends it). */
private val watchGen = AtomicLong(0)

/** The open shelf's watch, which [watchWhile] starts again; null until a list fetch answers a seq. */
@Volatile private var shelfWatch: ShelfWatch? = null

/** Parked behind the touch UI or a stream, and the app in the background: no watch runs then. */
@Volatile private var parked = true
@Volatile private var backgrounded = false

/** The fetch a shelf's watch follows, and where it resumes: the [cursor] and the titles [known] of the list shown. */
private class ShelfWatch(
    val req: JSONObject,
    val gen: Long,
    val id: ClientIdentity,
    val addr: String,
    val mgmt: Int,
    val port: Int,
    val fp: String,
    val profile: String?,
    val cache: LibraryCache,
    val cacheKey: String,
    @Volatile var cursor: Long,
    @Volatile var known: Set<String>,
)

/**
 * The console was attached or parked ([attached]), the app started or stopped ([started]). The
 * running watch ends, and the open shelf's starts again where it stood once the console is
 * attached with the app started.
 */
internal fun SkiaConsole.watchWhile(attached: Boolean? = null, started: Boolean? = null) {
    attached?.let { parked = !it }
    started?.let { backgrounded = !it }
    watchGen.incrementAndGet()
    shelfWatch?.let { watchShelf(it) }
}

/**
 * Replaces the console's titles in place as the host's library changes, from [w]'s cursor, on a
 * thread of its own while [w]'s fetch owns the shelf, the console is attached and the app started:
 * no Begin, so the console keeps its place, and posters only for titles new to it. A fetch that
 * a newer one replaced starts nothing.
 */
private fun SkiaConsole.watchShelf(w: ShelfWatch) {
    if (w.gen != fetchGen.get()) return
    shelfWatch = w
    if (parked || backgrounded) return
    val mine = watchGen.incrementAndGet()
    val live = { w.gen == fetchGen.get() && mine == watchGen.get() && !parked && !backgrounded }
    thread(name = "pf-library-watch", isDaemon = true) {
        LibraryWatch.watch(
            w.addr, w.mgmt, w.port, w.id, pins(w.fp), w.profile, w.cursor, live,
        ) { catalog, cursor ->
            w.cache.store(w.cacheKey, catalog.profile, catalog.games)
            pumpArt(catalog.games.filter { it.id !in w.known }, w.gen, w.id, w.addr, w.fp, offline = false)
            // The cursor moves with the list the console shows, so a resume replays a list it dropped.
            state.launch {
                if (!live()) return@launch
                shelfArt = ShelfArt(w.fp, w.id, w.addr, catalog.games)
                NativeBridge.nativeConsolePush(handle, ConsolePush.LIBRARY_GAMES, ConsoleJson.libraryGames(w.req, catalog.games))
                w.cursor = cursor
                w.known = catalog.games.mapTo(HashSet()) { it.id }
            }
            true
        }
    }
}

/** The titles the last hidden list held: a title shown again joins the cached catalog as it had it. */
@Volatile private var lastHidden: List<GameEntry> = emptyList()

/**
 * `ConsoleCmd::SetHidden`: hide or show a title for the profile this device is the person of.
 * What the host took, the cached catalog follows at once; the console moves the title and shows
 * the answer's line.
 */
internal fun SkiaConsole.setHidden(c: JSONObject) {
    val app = appContext ?: return
    val addr = c.optString("addr"); val mgmt = c.optInt("mgmt"); val fp = c.optString("fp_hex")
    val profile = c.optString("profile"); val name = c.optString("name")
    val appId = c.optString("app_id"); val title = c.optString("title"); val hidden = c.optBoolean("hidden")
    val id = identity
    ioPool.execute {
        val outcome = if (id == null) HideOutcome.Failed(Say.Text(identities.blockedMessage()))
        else Hide.set(id, addr, mgmt, pins(fp), profile, appId, hidden, streamPort(fp))
        val done = outcome == HideOutcome.Done
        if (done) {
            val back = lastHidden.firstOrNull { it.id == appId }.takeIf { !hidden }
            val key = LibraryCache.keyFor(services.store.getByFp(fp), fp)
            LibraryCache.standard(app.cacheDir).noteHidden(key, profile, appId, back)
        }
        val json = ConsoleJson.hideAnswer(fp, profile, appId, hidden, done, outcome.notice(hidden, title, name).words(app.resources))
        state.launch { if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.HIDE, json) }
    }
}

/** `ConsoleCmd::FetchHidden`: what a profile hides, for the console's hidden shelf, then their posters. */
internal fun SkiaConsole.fetchHidden(c: JSONObject) {
    val app = appContext ?: return
    val addr = c.optString("addr"); val mgmt = c.optInt("mgmt"); val fp = c.optString("fp_hex")
    val profile = c.optString("profile")
    val id = identity
    val gen = fetchGen.get()
    ioPool.execute {
        val result = if (id == null) null else Hide.fetch(id, addr, mgmt, pins(fp), profile, streamPort(fp))
        val answer = when (result) {
            is LibraryResult.Ok -> ConsoleJson.hiddenAnswer(result.games.also { lastHidden = it })
            is LibraryResult.Unauthorized -> ConsoleJson.hiddenAnswer(null, result.message.words(app.resources))
            is LibraryResult.Error -> ConsoleJson.hiddenAnswer(null, result.message.words(app.resources))
            null -> ConsoleJson.hiddenAnswer(null, identities.blockedMessage())
        }
        val json = JSONObject().put("fp_hex", fp).put("profile", profile)
            .put("answer", JSONTokener(answer).nextValue()).toString()
        state.launch { if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.HIDDEN, json) }
        if (id != null && result is LibraryResult.Ok) pumpArt(result.games, gen, id, addr, fp, offline = false)
    }
}

/** The covers that fetch [gen] read from disk: each title's id and the URL its cover came from. */
private class FromDisk(val gen: Long) {
    val urls = ConcurrentHashMap<String, String>()
}

@Volatile private var fromDisk = FromDisk(0)

/**
 * The covers read and not yet with the console: six, two for each thread of [artPool]. A shelf
 * on disk is read faster than the main thread hands it on, and a cover is up to 16 MiB.
 */
private val handingOver = Semaphore(6)

/**
 * Every poster on this shelf, one job each, over the touch shelf's client and cache
 * ([posterHttp]). The console gets encoded bytes because Skia decodes them itself.
 *
 * [offline] reads the disk alone, for the shelf drawn from the library cache: its covers are on
 * disk too, and they stand before the host answers, or when it does not. The pass that follows
 * under the same [gen] with the host's list skips a title whose first poster the disk gave, and
 * fetches the rest.
 */
private fun SkiaConsole.pumpArt(
    games: List<GameEntry>,
    gen: Long,
    id: ClientIdentity,
    addr: String,
    fp: String,
    offline: Boolean,
) {
    val http = artHttp(id, addr, fp) ?: return
    val disk = if (offline) FromDisk(gen).also { fromDisk = it } else fromDisk.takeIf { it.gen == gen }
    for (g in games) {
        val candidates = g.art.posterCandidates
        if (candidates.isEmpty()) continue
        artPool.execute {
            if (gen != fetchGen.get()) return@execute
            handingOver.acquire()
            val sent = runCatching {
                cover(g.id, candidates, http, offline, disk?.urls)?.let { bytes ->
                    state.launch { if (gen == fetchGen.get() && handle != 0L) NativeBridge.nativeConsoleLibraryArt(handle, g.id, bytes) }
                }
            }.getOrNull()
            if (sent == null) handingOver.release() else sent.invokeOnCompletion { handingOver.release() }
        }
    }
}

/**
 * Title [id]'s cover for [pumpArt], null when there is none to push. [offline] reads the disk
 * alone, the first poster only, and notes it in [disk]: a later poster on disk may be the wide
 * picture a page asked for, and the console keeps the first cover it gets. With the host, a
 * title whose first poster [disk] names is skipped: the console has it.
 */
internal fun cover(
    id: String,
    candidates: List<String>,
    client: OkHttpClient,
    offline: Boolean,
    disk: MutableMap<String, String>?,
): ByteArray? {
    val first = candidates.first()
    if (!offline) return if (disk?.get(id) == first) null else fetchArt(candidates, client, offline = false)
    return fetchArt(listOf(first), client, offline = true)?.also { disk?.put(id, first) }
}

/** [posterHttp] for the host [fp] at [addr], null when it can't be built. Call it off the main thread. */
private fun SkiaConsole.artHttp(id: ClientIdentity, addr: String, fp: String): OkHttpClient? {
    val app = appContext ?: return null
    return runCatching { posterHttp(app, id, addr, pins(fp), streamPort(fp)) }.getOrNull()
}

/** The art of the [games] that the console lists, and the host [fp] at [addr] that it comes from. */
internal class ShelfArt(val fp: String, val id: ClientIdentity, val addr: String, games: List<GameEntry>) {
    val titles: Map<String, Artwork> = games.associate { it.id to it.art }
}

/**
 * Answers a `pictures` event from [ConsoleState.shelfArt], each ask on a thread of its own: a slow
 * one holds up no other, and none waits behind the covers in [artPool]. A newer list fetch drops
 * the answers: the console asks again under it.
 */
internal fun SkiaConsole.answerPictureAsks(asks: JSONArray) {
    val gen = fetchGen.get()
    val shelf = state.now { shelfArt }
    val http by lazy { shelf?.let { artHttp(it.id, it.addr, it.fp) } }
    for (i in 0 until asks.length()) {
        val ask = asks.getJSONObject(i)
        val title = ask.getString("id"); val kind = ask.getString("kind")
        ioPool.execute {
            val bytes = fetchPicture(shelf?.titles?.get(title), kind, http)
            state.launch { if (gen == fetchGen.get() && handle != 0L) NativeBridge.nativeConsolePicture(handle, title, kind, bytes) }
        }
    }
}

/**
 * The picture of [kind] that [art] names, encoded. Empty when the title is not on the shelf, names
 * no such picture, or its picture did not load.
 */
internal fun fetchPicture(art: Artwork?, kind: String, client: OkHttpClient?): ByteArray {
    val url = when (kind) {
        "hero" -> art?.hero
        "header" -> art?.header
        "logo" -> art?.logo
        else -> null
    }
    if (url == null || client == null) return ByteArray(0)
    return fetchArt(listOf(url), client, offline = false) ?: ByteArray(0)
}

/** `ConsoleCmd::FetchAvatar`: a profile's picture, over the poster client and its cache. */
internal fun SkiaConsole.fetchAvatar(c: JSONObject) {
    val addr = c.optString("addr"); val fp = c.optString("fp_hex"); val path = c.optString("url")
    val id = identity ?: return
    val url = pictureUrl(mgmtBase(addr, c.optInt("mgmt")), path) ?: return
    artPool.execute {
        val http = artHttp(id, addr, fp) ?: return@execute
        val bytes = fetchArt(listOf(url), http, offline = false) ?: return@execute
        state.launch { if (handle != 0L) NativeBridge.nativeConsoleAvatar(handle, path, bytes) }
    }
}

/**
 * One poster: the candidates in order, first success wins. Any failure, a malformed URL
 * included, moves on to the next candidate; none left is no cover. [client] bounds the body:
 * [posterHttp] fails a reply past 16 MiB.
 */
internal fun fetchArt(candidates: List<String>, client: OkHttpClient, offline: Boolean): ByteArray? {
    for (url in candidates) {
        val bytes = runCatching {
            val req = Request.Builder().url(url)
            // With the host down the cache is the only answer there is. Left to itself OkHttp
            // honours the proxy's `max-age`, goes to revalidate once it lapses, fails to
            // connect, and reports a miss on bytes that are sitting on disk.
            if (offline) req.cacheControl(CacheControl.FORCE_CACHE)
            client.newCall(req.build()).execute().use { resp ->
                if (resp.code == 200) resp.body.bytes().takeIf { it.isNotEmpty() } else null
            }
        }.getOrNull()
        if (bytes != null) return bytes
    }
    return null
}
