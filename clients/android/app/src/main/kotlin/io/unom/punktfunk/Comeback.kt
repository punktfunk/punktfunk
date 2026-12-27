package io.unom.punktfunk

import android.content.Context
import io.unom.punktfunk.kit.library.LibraryCache
import io.unom.punktfunk.kit.library.LibraryClient
import io.unom.punktfunk.kit.library.RunningGame
import io.unom.punktfunk.kit.security.KnownHost
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

/** Where the player lands who comes back to a stream that leaving the app ended. */
internal enum class Comeback {
    /** Dial it again: its game still runs, or it launched none. */
    STREAM,

    /** Its game quit meanwhile, and a dial would start it anew. */
    GAME_GONE,

    /** The host never said. */
    NO_ANSWER,
}

/**
 * How long after that stream ended coming back to the app resumes it: 30 minutes, a short break.
 * After a longer one the player may be here for something else, and a stream can turn the host's
 * monitors off.
 */
internal const val COMEBACK_LIMIT_MS = 30 * 60_000L

/**
 * The [Comeback] of a stream that launched [launch]. A null launch is the desktop. A [launcher]
 * tile's program is never tracked, and opening it again is harmless. For a game the host is asked
 * through [games], null for no answer, after each wait of [nextWaitMs] until that runs out.
 */
internal suspend fun comeback(
    launch: String?,
    launcher: Boolean,
    nextWaitMs: () -> Long?,
    games: suspend () -> List<RunningGame>?,
): Comeback {
    if (launch == null || launcher) return Comeback.STREAM
    while (true) {
        delay(nextWaitMs() ?: return Comeback.NO_ANSWER)
        val up = games() ?: continue
        return if (up.any { it.appId == launch && it.resumable }) Comeback.STREAM else Comeback.GAME_GONE
    }
}

/** [comeback] for the dial [spec] to the saved host [record]. */
internal suspend fun comeback(context: Context, spec: DialSpec, record: KnownHost, nextWaitMs: () -> Long?): Comeback {
    val launch = spec.launch
    val launcher = launch != null && withContext(Dispatchers.IO) {
        LibraryCache.standard(context.cacheDir).load(LibraryCache.keyFor(record, record.fpHex), spec.profile)
    }?.games?.firstOrNull { it.id == launch }?.isLauncher == true
    return comeback(launch, launcher, nextWaitMs) {
        withContext(Dispatchers.IO) {
            LibraryClient.fetchStatusIfAnswered(
                record.address, record.effectiveMgmtPort, spec.identity, record.pins, record.port,
            )
        }?.games
    }
}
