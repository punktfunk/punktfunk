package io.unom.punktfunk.kit.library

import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.HostPins
import io.unom.punktfunk.kit.security.mgmtCerts

/**
 * One host's library as it changes, over its stream port ([NativeBridge.nativeLibraryWatchOpen]):
 * the twin of the desktop's `watch_shelf`. After a load, each change fetches the catalog again,
 * quietly: no cached step, no wake, and nothing on screen when it fails, which is tried again
 * [RETRY_MS] later. An empty answer keeps the shelf: that is a host between scans more often than
 * an empty library.
 */
object LibraryWatch {
    /** After a failed fetch that a change asked for. */
    internal const val RETRY_MS = 5_000L

    internal enum class Next { Changed, Idle, Unsupported }

    /**
     * Watches the host at [address]:[streamPort] as this device ([id], with the certificates it
     * sends to the host holding [pins]) from [since], the catalog's [LibraryResult.Ok.seq], fetching it again as [profile]
     * after each change. [each] gets the catalog and the cursor a watch opened later resumes from.
     * BLOCKING, on a thread of its own, until [live] turns false, [each] returns false, or the host
     * refuses the watch.
     */
    fun watch(
        address: String,
        mgmtPort: Int,
        streamPort: Int,
        id: ClientIdentity,
        pins: HostPins,
        profile: String?,
        since: Long,
        live: () -> Boolean,
        each: (catalog: LibraryResult.Ok, cursor: Long) -> Boolean,
    ) {
        val certs = id.mgmtCerts(pins)
        val handle = NativeBridge.nativeLibraryWatchOpen(
            address, streamPort, certs.certPem, certs.keyPem, certs.pinHex, since,
        )
        if (handle == 0L) return
        try {
            loop(
                next = {
                    when (NativeBridge.nativeLibraryWatchNext(handle, 1_000)) {
                        1 -> Next.Changed
                        0 -> Next.Idle
                        else -> Next.Unsupported
                    }
                },
                cursor = { NativeBridge.nativeLibraryWatchCursor(handle) },
                fetch = { LibraryClient.fetch(address, mgmtPort, id, pins, streamPort, profile) },
                live = live,
                each = each,
            )
        } finally {
            NativeBridge.nativeLibraryWatchClose(handle)
        }
    }

    /** [watch]'s loop over its calls. [each] gets [cursor] as it stood before the fetch. */
    internal fun loop(
        next: () -> Next,
        cursor: () -> Long,
        fetch: () -> LibraryResult,
        live: () -> Boolean,
        now: () -> Long = { System.nanoTime() / 1_000_000 },
        each: (LibraryResult.Ok, Long) -> Boolean,
    ) {
        // When the fetch a change asked for is due, in [now]'s milliseconds.
        var owed: Long? = null
        while (live()) {
            when (next()) {
                Next.Unsupported -> return
                Next.Changed -> owed = now()
                Next.Idle -> {}
            }
            val due = owed ?: continue
            if (now() < due) continue
            val at = cursor()
            when (val res = fetch()) {
                is LibraryResult.Ok -> {
                    owed = null
                    if (res.games.isNotEmpty() && (!live() || !each(res, at))) return
                }
                else -> owed = now() + RETRY_MS
            }
        }
    }
}
