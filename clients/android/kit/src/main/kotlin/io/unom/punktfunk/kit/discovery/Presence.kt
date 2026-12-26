package io.unom.punktfunk.kit.discovery

import io.unom.punktfunk.kit.security.KnownHost
import java.util.concurrent.Callable
import java.util.concurrent.Executors

/** Where a host can be asked: an address and its port. */
data class HostAddr(val address: String, val port: Int)

/** What a swept host answered: where, and as which certificate. */
data class Answer(val at: HostAddr, val fp: String)

/**
 * The reachability sweep behind every "online" pip on Android — the touch home and the console
 * share it, so both answer the same way. Presence is the QUIC probe alone: an mDNS advert is a
 * cache entry a suspending host sends no goodbye for.
 *
 * A host lives at more than one address — its LAN lease at home, a Tailscale address anywhere.
 * [rounds] says where each is asked. The sweep reports WHICH answered, so the caller re-points
 * the record there: the LAN wins at home even with the VPN on, and Tailscale takes over on
 * mobile data. A record that keeps its address ([KnownHost.keepAddress]) is asked there alone.
 */
object Presence {
    /**
     * The probe's budget per address. A LAN host answers in milliseconds. Over a VPN the first
     * packets can be lost, and QUIC sends them again after a second.
     */
    const val PROBE_MS = 3_000

    /** How long a typed address is given to say who it is before it is saved as typed. */
    const val ADD_PROBE_MS = 1_500

    internal val pool = Executors.newCachedThreadPool { r ->
        Thread(r, "pf-presence").apply { isDaemon = true }
    }

    /**
     * Where a host is asked, in rounds. The first: the address it advertises on this network,
     * then the saved one. The second, asked only when the first is silent: the addresses the
     * player gave ([KnownHost.addedAddresses]), then the ones it left. In a round the earliest
     * that answers is where the host is. A host saved by address alone is named by it, and one
     * that keeps its address is pinned to it, so each is asked there only.
     */
    fun rounds(saved: KnownHost, live: DiscoveredHost?): List<List<HostAddr>> {
        val stored = HostAddr(saved.address, saved.port)
        if (saved.fpHex.isEmpty() || saved.keepAddress) return listOf(listOf(stored))
        val first = (listOfNotNull(live?.let { HostAddr(it.host, it.port) }) + stored).distinct()
        val left = saved.prevAddresses.map { HostAddr(it, saved.port) }
        return listOf(first, (saved.addedAddresses + left).distinct() - first.toSet())
    }

    /**
     * Is [answered] — the fingerprint that replied to a probe, or `null` when nothing did —
     * [saved] itself?
     *
     * An address is not an identity. Whoever inherits a sleeping host's DHCP lease answers at
     * it, and counting that as the host lights the pip and, since wake is gated on `!online`,
     * silences Wake-on-LAN for exactly the machine that needs it; both OS installs of a
     * dual-boot box share one lease the same way. A record saved by address alone carries no
     * pin and has nothing to compare, so any answer is the host it names.
     */
    fun isSelf(pinHex: String, answered: String?): Boolean =
        answered != null && (pinHex.isEmpty() || pinHex.equals(answered, ignoreCase = true))

    /** [isSelf] for a saved record, which carries its own pin. */
    fun isSelf(saved: KnownHost, answered: String?): Boolean = isSelf(saved.fpHex, answered)

    /**
     * Where [saved] answers as itself: at its saved address when that one does, else at the first
     * of its others in the order of [rounds]. All are asked at once, so a silent saved address
     * costs one probe budget. The advert alone never counts. Blocking.
     */
    fun locate(saved: KnownHost, live: DiscoveredHost?, probe: (String, Int) -> String?): HostAddr? {
        val stored = HostAddr(saved.address, saved.port)
        return rounds(saved, live).flatten().sortedBy { it != stored }
            .map { at -> at to pool.submit(Callable { probe(at.address, at.port) }) }
            .firstOrNull { (_, asked) -> isSelf(saved, runCatching { asked.get() }.getOrNull()) }
            ?.first
    }

    /**
     * Probe every host in [saved] and return where each one answered AS ITSELF, and as which
     * certificate, keyed by record id. Hosts run in parallel, and a round of [rounds] is asked
     * together, so a sweep costs at most two probe budgets, not one per address. Blocking — call
     * off the main thread.
     */
    fun sweep(
        saved: List<KnownHost>,
        liveFor: (KnownHost) -> DiscoveredHost?,
        probe: (String, Int) -> String?,
    ): Map<String, Answer> {
        if (saved.isEmpty()) return emptyMap()
        val tasks = saved.map { kh ->
            Callable {
                rounds(kh, liveFor(kh)).firstNotNullOfOrNull { round ->
                    val asked = pool.invokeAll(round.map { a -> Callable { probe(a.address, a.port) } })
                        .map { runCatching { it.get() }.getOrNull() }
                    round.zip(asked).firstOrNull { (_, fp) -> isSelf(kh, fp) }
                        ?.let { (at, fp) -> kh.id to Answer(at, fp.orEmpty()) }
                }
            }
        }
        return pool.invokeAll(tasks).mapNotNull { runCatching { it.get() }.getOrNull() }.toMap()
    }
}

/**
 * The online set with one sweep of grace: a host joins on its first answer and leaves after two
 * consecutive misses. One missed probe is not proof of anything — the host may still be tearing
 * down the session this device just left — and a pip that flickers grey between two green sweeps
 * hides the Wake row and reads as a broken network.
 */
class PresenceTracker {
    private val misses = mutableMapOf<String, Int>()

    /** Ids in the online set after this sweep. [probed] is every id asked; [answered] who replied. */
    var online: Set<String> = emptySet()
        private set

    fun apply(probed: Set<String>, answered: Set<String>): Set<String> {
        val next = mutableSetOf<String>()
        for (id in probed) {
            if (id in answered) {
                misses.remove(id)
                next += id
                continue
            }
            val n = (misses[id] ?: 0) + 1
            misses[id] = n
            if (id in online && n < 2) next += id
        }
        misses.keys.retainAll(probed)
        online = next
        return next
    }
}
