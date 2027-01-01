package io.unom.punktfunk

import android.content.Context
import android.os.SystemClock
import android.util.Log
import io.unom.punktfunk.kit.HostText
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.discovery.DiscoveredHost
import io.unom.punktfunk.kit.discovery.HostAddr
import io.unom.punktfunk.kit.discovery.Presence
import io.unom.punktfunk.kit.discovery.PresenceTracker
import io.unom.punktfunk.kit.discovery.WakeLoop
import io.unom.punktfunk.kit.library.GameOverrides
import io.unom.punktfunk.kit.library.RunningGame
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.HostInvite
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.kit.security.KnownHostStore
import io.unom.punktfunk.kit.security.LearnedPin
import io.unom.punktfunk.kit.security.parsePaired
import io.unom.punktfunk.kit.security.parsePqPin
import io.unom.punktfunk.models.ActiveSession
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.async
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject

/**
 * What one dial asks for. [pinHex] is the pinned fingerprint (empty ⇒ TOFU); [launch] a
 * store-qualified library id to boot into, or `null` for the desktop; [dialer] names the shell
 * and path, for the log and the wire. [deliveryFlags] is [DELIVERY_PROBE_ONLY] for a network
 * check and [DELIVERY_PAD_ONLY] for a pad session ([asPadSession]); [profile] the host profile to
 * play as, `null` for none. [wakeSince] is when the host
 * first refused as still waking ([HostNative.elapsedMs]), `null` until it has. [promptsUnlock]:
 * the shell that dials shows the password prompt after a `profile-locked` refusal. [overrides]
 * are what the host sets for the [launch]ed game, applied over [settings] ([underHost]). [pqPin]
 * is the host's ML-DSA-87 pin and [pqConfirmed] whether a connect has run on it: the advert's or
 * the link's for a host with no saved record, else what [HostServices.open] reads from the record.
 * [invite] is the one to join through in place of [host], [port] and [pinHex]: a link's, or the
 * saved record's, which [HostServices.open] fills in too. [inviteName] is the name a record made
 * by that join starts with. [takeOver] is the player's yes to "Play on this device instead?": it
 * holds for this connect and no lost stream's redial.
 */
data class DialSpec(
    val settings: Settings,
    val identity: ClientIdentity,
    val host: String,
    val port: Int,
    val pinHex: String,
    val launch: String?,
    val dialer: String,
    val timeoutMs: Int = CONNECT_TIMEOUT_MS,
    val preset: StreamPreset? = null,
    val deliveryFlags: Int = 0,
    val profile: String? = null,
    val wakeSince: Long? = null,
    val promptsUnlock: Boolean = false,
    val overrides: GameOverrides? = null,
    val pqPin: String = "",
    val pqConfirmed: Boolean = false,
    val invite: HostInvite? = null,
    val inviteName: String = "",
    val takeOver: Boolean = false,
)

/** The calls [HostServices] makes below Kotlin: [JniHostNative] on device, a fake in the JVM tests. */
interface HostNative {
    /**
     * A session handle for [spec], or `0` with the cause in [lastError]. Never cancelled midway.
     * [unlock] rides this one dial and is wiped once the native call returns.
     */
    suspend fun connect(spec: DialSpec, unlock: Unlock?): Long

    /** Ends the dial or the access request this device waits on; `false` when there is none. */
    fun cancelDial(): Boolean = false

    /** The rejoin token and the host's own name after a join; `null` for any other connect. */
    fun joined(handle: Long): Pair<String, String>? = null

    /** The token of the last failed connect or pairing, cleared on read. */
    fun lastError(): String

    /** What the host said with the last refusal, cleared on read; empty when it said none. */
    fun lastSaid(): String = ""
    fun close(handle: Long)

    /** The fingerprint the host on [handle] presented; empty when none. */
    fun fingerprint(handle: Long): String

    /** The management port the host's Welcome named; `0` when it named none. */
    fun mgmtPort(handle: Long): Int

    /** The host's ML-DSA-87 pin this connect learned ([parsePqPin]'s input); `null` keeps what is saved. */
    fun pqPin(handle: Long): ByteArray? = null

    /** The fingerprint that answered at [address]:[port], or `null` when nothing did. Blocking. */
    fun probe(address: String, port: Int, timeoutMs: Int): String?
    fun wakeOnLan(macs: List<String>, lastIp: String)

    /** The PIN ceremony: [parsePaired]'s input, `""` when it failed. Blocking. */
    fun pair(address: String, port: Int, identity: ClientIdentity, pin: String, deviceName: String): String

    /**
     * The no-PIN approval wait: [parsePaired]'s input, `""` when it failed. [pinHex] names the
     * host, and [pqPin] is its ML-DSA-87 pin, empty for none. Blocking.
     */
    fun requestAccess(
        address: String,
        port: Int,
        identity: ClientIdentity,
        pinHex: String,
        pqPin: String,
        deviceName: String,
    ): String

    /** Milliseconds before dialing again a host that refused with [token]; -1 = show it. */
    fun wakeRedialDelayMs(autoWake: Boolean, token: String, sinceFirstMs: Long): Long

    /** The same for the session on [handle], once it ended. */
    fun sessionWakeRedialDelayMs(handle: Long, autoWake: Boolean, sinceFirstMs: Long): Long

    /** The wake loop's clock, in milliseconds. */
    fun elapsedMs(): Long
    fun sleep(ms: Long)
}

/** [HostNative] over the JNI bridge. [context] resolves the dial's mode, HDR and device name. */
class JniHostNative(private val context: Context) : HostNative {
    override suspend fun connect(spec: DialSpec, unlock: Unlock?): Long = connectToHost(context, spec, unlock)
    override fun cancelDial() = NativeBridge.nativeCancelDial()
    override fun joined(handle: Long): Pair<String, String>? =
        NativeBridge.nativeJoined(handle).ifEmpty { null }?.let(::JSONObject)
            ?.let { it.getString("rejoin") to it.getString("host_name") }

    override fun lastError(): String = NativeBridge.nativeTakeLastError()
    override fun lastSaid(): String =
        HostText.message(NativeBridge.nativeTakeLastRefusal())?.words(context.resources).orEmpty()
    override fun close(handle: Long) = NativeBridge.nativeClose(handle)
    override fun fingerprint(handle: Long): String = NativeBridge.nativeHostFingerprint(handle)
    override fun mgmtPort(handle: Long): Int = NativeBridge.nativeHostMgmtPort(handle)
    override fun pqPin(handle: Long): ByteArray? = NativeBridge.nativePqPin(handle)
    override fun probe(address: String, port: Int, timeoutMs: Int): String? =
        NativeBridge.nativeProbe(address, port, timeoutMs)

    override fun wakeOnLan(macs: List<String>, lastIp: String) {
        NativeBridge.nativeWakeOnLan(macs.joinToString(","), lastIp)
    }

    override fun pair(address: String, port: Int, identity: ClientIdentity, pin: String, deviceName: String): String =
        NativeBridge.nativePair(
            address, port, identity.certPem, identity.privateKeyPem,
            identity.pqCertPem, identity.pqKeyPem, pin, deviceName,
        )

    override fun requestAccess(
        address: String,
        port: Int,
        identity: ClientIdentity,
        pinHex: String,
        pqPin: String,
        deviceName: String,
    ): String = NativeBridge.nativeRequestAccess(
        address, port, identity.certPem, identity.privateKeyPem,
        identity.pqCertPem, identity.pqKeyPem, pinHex, pqPin, deviceName,
    )

    override fun wakeRedialDelayMs(autoWake: Boolean, token: String, sinceFirstMs: Long): Long =
        NativeBridge.nativeWakeRedialDelayMs(autoWake, token, sinceFirstMs)

    override fun sessionWakeRedialDelayMs(handle: Long, autoWake: Boolean, sinceFirstMs: Long): Long =
        NativeBridge.nativeSessionWakeRedialDelayMs(handle, autoWake, sinceFirstMs)

    override fun elapsedMs(): Long = SystemClock.elapsedRealtime()
    override fun sleep(ms: Long) = Thread.sleep(ms)
}

/**
 * Dial, pin, wake and presence for both shells: the touch home, the touch shelf, the speed test
 * and the console all reach a host through one of these. [store] is where trust lands; the host
 * facts the console's rows show are kept here too.
 *
 * Plain Kotlin and thread-safe: a shell calls the suspending dial from its own main-thread
 * scope, so the cancel check and the session hand-over run on that thread, and the blocking
 * calls from its IO threads.
 */
class HostServices(val store: KnownHostStore, private val native: HostNative) {
    /** A dial's Cancel. A dial cancelled while out closes the session it brings back unseen. */
    class Ticket {
        private val flag = AtomicBoolean(false)
        val cancelled: Boolean get() = flag.get()
        fun cancel() = flag.set(true)
    }

    /** The newest of one kind of request: [next] makes every earlier claim stale. */
    class Latest {
        private val gen = AtomicLong(0)
        fun next(): Long = gen.incrementAndGet()
        fun isCurrent(claim: Long): Boolean = gen.get() == claim
    }

    /** What [open] hands back. */
    sealed interface Opened

    /** What [dial] hands back. */
    sealed interface Dialed

    /**
     * [learned]: the ML-DSA-87 pin the connect ended on, `null` when it kept the saved one.
     * [joined]: the record a join saved, `null` for a connect at an address.
     */
    data class Open(val handle: Long, val learned: LearnedPin? = null, val joined: KnownHost? = null) : Opened

    /** [record] is the host's record after the dial; [pinned] when the dial saved it. */
    data class Connected(val session: ActiveSession, val record: KnownHost?, val pinned: Boolean) : Dialed

    /** No session: [token] is the native cause (`""` when none was given). */
    data class Failed(val token: String, val said: String = "") : Opened, Dialed {
        /** Nothing typed came back: the host may be asleep or off the path. */
        val unreachable: Boolean get() = token == "timeout" || token == "io" || token.isEmpty()

        /** A lost network looks like this too, so a redial goes on. */
        val passing: Boolean
            get() = unreachable || token == INVITE_GONE || token == "invite-server-unreachable" || token == "invite-no-path"
    }

    data object Cancelled : Opened, Dialed

    /**
     * The host's fingerprint and its ML-DSA-87 pin after a pairing, or the failure token and what
     * the host said, which outranks the token's sentence.
     */
    sealed interface Paired {
        data class Ok(val fp: String, val pq: LearnedPin? = null) : Paired
        data class Failed(val token: String, val said: String = "") : Paired {
            /**
             * A PIN gets this device in where the access request can't: from the internet, and at a
             * saved host whose ML-DSA-87 pin this device doesn't have.
             */
            val needsPin: Boolean get() = token == "not-armed" || token == PAIR_AGAIN
        }
    }

    /** What one presence sweep found: who answered, and whether that or a record moved. */
    data class Swept(val reachable: Set<String>, val changed: Boolean, val moved: Boolean)

    // ---- dial ---------------------------------------------------------------------------------

    /**
     * Opens a session as [spec] asks and hands back its handle, with no record kept: the speed
     * test's dial. A [ticket] cancelled while the dial was out closes the late session. [unlock]
     * goes with this dial only.
     *
     * The ML-DSA-87 pin goes in from the record saved under [spec]'s fingerprint, also when that
     * holds none: an advert is not proof, so it never completes a saved host. The pin the connect
     * ended on goes back to the record.
     * A spec or a record with an invite is joined through it. Nothing saved changes before that
     * join got in, except that an invite the join finds ended is marked as such.
     */
    suspend fun open(spec: DialSpec, ticket: Ticket? = null, unlock: Unlock? = null): Opened {
        if (spec.invite != null) {
            return join(spec, withContext(Dispatchers.IO) { store.withRejoin(spec.invite) }, ticket)
        }
        val saved = spec.pinHex.takeIf { it.isNotEmpty() }?.let(store::getByFp)
        if (saved?.invite != null) {
            val invite = try {
                saved.takeUnless { it.inviteEnded }?.let { withContext(Dispatchers.IO) { store.inviteOf(it) } }
            } catch (e: Exception) {
                // The cause alone: a parse error's message quotes the text, which holds secrets.
                Log.w(TAG, "saved invite not read: ${e.javaClass.simpleName}")
                return Failed("")
            }
            if (invite != null) return join(spec, invite, ticket)
            // Its secrets stayed on another phone, whose approval this device does not have.
            store.endInvite(saved)
            return Failed(INVITE_ENDED)
        }
        val handle = connect(saved?.let { spec.copy(pqPin = it.pqPin, pqConfirmed = it.pqConfirmed) } ?: spec, ticket, unlock)
        if (ticket?.cancelled == true) {
            if (handle != 0L) withContext(Dispatchers.IO) { native.close(handle) }
            return Cancelled
        }
        if (handle == 0L) return Failed(native.lastError(), native.lastSaid())
        val learned = parsePqPin(native.pqPin(handle))
        if (learned != null && saved != null) store.learnPqPin(saved, learned)
        return Open(handle, learned)
    }

    /**
     * Ends the native call in flight once [over] says so. It tries until it ended one, since a
     * call takes a moment to reach the native layer, and never twice: the second would hit the
     * next call. The caller cancels it when the call returns.
     */
    private fun endsWhen(over: () -> Boolean): Job = CoroutineScope(Dispatchers.IO).launch {
        while (!(over() && native.cancelDial())) delay(PENDING_POLL_MS)
    }

    /**
     * [open] through [invite], for which its pin is the whole identity of the host. An invite its
     * server knows no host behind has ended when the host answers at the address it was paired at.
     */
    private suspend fun join(spec: DialSpec, invite: HostInvite, ticket: Ticket?): Opened {
        val joining = spec.copy(invite = invite, pqPin = invite.pq, pqConfirmed = true, promptsUnlock = false)
        val handle = connect(joining, ticket, null)
        if (ticket?.cancelled == true) {
            if (handle != 0L) withContext(Dispatchers.IO) { native.close(handle) }
            return Cancelled
        }
        // NonCancellable: a session this drops would stay open with nobody to close it.
        return withContext(Dispatchers.IO + NonCancellable) {
            if (handle == 0L) {
                val over = when (native.lastError()) {
                    INVITE_ENDED -> true
                    INVITE_GONE -> store.pairedBeside(invite)?.let(::locate) != null
                    else -> false
                }
                if (over) store.inviteEnded(invite)
                Failed(if (over) INVITE_ENDED else native.lastError(), native.lastSaid())
            } else {
                val (rejoin, hostName) = native.joined(handle) ?: ("" to "")
                Open(handle, joined = store.joined(invite, spec.inviteName, rejoin, hostName))
            }
        }
    }

    /**
     * [open] at the address [spec] names, then at another one [record]'s host is known by when
     * that one is silent. All of them are asked beside the dial, so a player away from home waits
     * for one probe and not for the dial's whole budget. The record moves to the address that
     * answered. Hands back the spec that was dialed last. [unlock] rides the first dial only.
     */
    private suspend fun openWhereItAnswers(
        spec: DialSpec,
        record: KnownHost?,
        ticket: Ticket?,
        unlock: Unlock?,
    ): Pair<DialSpec, Opened> {
        val here = HostAddr(spec.host, spec.port)
        val elsewhere = record != null && record.invite == null && spec.invite == null &&
            here == HostAddr(record.address, record.port) && Presence.rounds(record, advertOf(record)).flatten().size > 1
        if (!elsewhere) return spec to open(spec, ticket, unlock)
        val dialing = AtomicBoolean(true)
        // Its own scope: a dial that lands does not wait for the addresses still silent.
        val asked = CoroutineScope(Dispatchers.IO).async {
            locate(record).takeIf { it != here }?.also { if (dialing.get()) native.cancelDial() }
        }
        val opened = try {
            open(spec, ticket, unlock)
        } finally {
            dialing.set(false)
        }
        if (opened !is Failed || !opened.unreachable) return spec to opened
        val at = asked.await() ?: return spec to opened
        if (ticket?.cancelled == true) return spec to Cancelled
        Log.i(TAG, "host silent at its saved address — dialing where it answered")
        store.learnAddress(record.fpHex, at.address, at.port)
        val there = spec.copy(host = at.address, port = at.port)
        return there to open(there, ticket)
    }

    /**
     * Dials to stream. [record] is the host's saved record, or `null` for a host not saved yet;
     * [name] labels the record a first dial saves. A host with no record, or one a request-access
     * approval just let in ([requestAccess]), is saved with the identity it presented, paired
     * when it was approved or already paired, so the next dial is silent. A host silent at its
     * saved address is dialed where it answers ([openWhereItAnswers]). A woken host that refuses
     * before it can stream is dialed again ([wakeRedial]) under the same overlay.
     * [unlock] rides the first dial only; a redial sends none. A join saves its record itself
     * ([open]) and wakes nothing.
     */
    suspend fun dial(
        spec: DialSpec,
        record: KnownHost?,
        name: String,
        requestAccess: Boolean = false,
        ticket: Ticket? = null,
        unlock: Unlock? = null,
    ): Dialed {
        var (dialing, opened) = openWhereItAnswers(spec, record, ticket, unlock)
        while (opened is Failed && !requestAccess && spec.invite == null && record?.invite == null) {
            val token = opened.token
            val (next, wait) = wakeRedial(dialing) { autoWake, since ->
                native.wakeRedialDelayMs(autoWake, token, since)
            } ?: break
            Log.i(TAG, "host not ready to stream — dialing again in $wait ms")
            delay(wait)
            if (ticket?.cancelled == true) return Cancelled
            dialing = next
            opened = open(dialing, ticket)
        }
        val handle = when (opened) {
            is Open -> opened.handle
            is Failed -> return opened
            Cancelled -> return Cancelled
        }
        val learned = (opened as Open).learned
        val joined = opened.joined
        var dialed = joined ?: record
        var pinned = joined != null && record == null
        if (joined != null) {
            // The redial below finds the invite, with the token this join gave, by the record's key.
            dialing = dialing.copy(invite = null, pinHex = joined.fpHex)
        } else if (record == null || (requestAccess && !record.paired)) {
            native.fingerprint(handle).takeIf { it.isNotEmpty() }?.let { fp ->
                val paired = requestAccess || record?.paired == true
                val trusted = store.trust(spec.host, spec.port, record?.name ?: name, fp, paired)
                dialed = trusted
                pinned = true
                learned?.let { store.learnPqPin(trusted, it) }
            }
        }
        // The record the dial leaves carries the pin or the address it learned.
        if (learned != null || dialing.host != spec.host || dialing.port != spec.port) {
            dialed = dialed?.let { store.byId(it.id) ?: it }
        }
        // A redial is pinned to the identity this session proved. A pad session keeps none.
        val redial = dialing.copy(pinHex = dialing.pinHex.ifEmpty { native.fingerprint(handle) })
        val session = SessionFactory.afterDial(
            handle, dialed, spec.settings.underHost(spec.overrides), spec.preset, store, native.mgmtPort(handle), redial,
        )
        return Connected(session, dialed, pinned)
    }

    /**
     * One launch, one session: every shell's dial lands here, so the refusal lives here too. A
     * refused dial returns `0` without touching the host. A dial cancelled through [ticket] or
     * with its coroutine may be waiting for the host's operator, so it is ended rather than left to
     * finish: until it ends, no other dial starts. A session it still brought back to a cancelled
     * coroutine has nobody to go to, so it closes here. [unlock] is wiped either way.
     */
    private suspend fun connect(spec: DialSpec, ticket: Ticket?, unlock: Unlock?): Long {
        if (!SessionGate.take()) {
            unlock?.wipe()
            Log.w(TAG, "dial refused (${spec.dialer}): this device already has a session or a dial in hand")
            return 0L
        }
        val asking = currentCoroutineContext()
        val watch = endsWhen { ticket?.cancelled == true || !asking.isActive }
        try {
            val handle = native.connect(spec, unlock)
            if (handle != 0L && !currentCoroutineContext().isActive) {
                withContext(Dispatchers.IO + NonCancellable) { native.close(handle) }
            }
            currentCoroutineContext().ensureActive()
            return handle
        } finally {
            watch.cancel()
            SessionGate.release()
        }
    }

    /**
     * The spec and wait for dialing [spec]'s host again after a refusal, or `null` to show it.
     * [delayMs] is the core's woken-host rule for that refusal, given auto-wake and the time
     * since the first one (-1: none yet).
     */
    private fun wakeRedial(spec: DialSpec, delayMs: (Boolean, Long) -> Long): Pair<DialSpec, Long>? {
        val now = native.elapsedMs()
        val wait = delayMs(spec.settings.autoWakeEnabled, spec.wakeSince?.let { now - it } ?: -1)
        return if (wait < 0) null else spec.copy(wakeSince = spec.wakeSince ?: now) to wait
    }

    /** [wakeRedial] for a [session] that ended, asked before it closes. */
    fun wakeRedial(session: ActiveSession): Pair<DialSpec, Long>? {
        val spec = session.redial ?: return null
        return wakeRedial(spec) { autoWake, since -> native.sessionWakeRedialDelayMs(session.handle, autoWake, since) }
    }

    // ---- pin ----------------------------------------------------------------------------------

    /** The SPAKE2 PIN ceremony with the host at [address]:[port]. Blocking. */
    fun pair(address: String, port: Int, identity: ClientIdentity, pin: String, deviceName: String): Paired =
        paired { native.pair(address, port, identity, pin, deviceName) }

    /**
     * Asks for access with no PIN and waits for the host's operator, pinned to [pinHex]. An empty
     * [pinHex] fails at once: a host with no fingerprint pairs by PIN. [pqPin] is the ML-DSA-87
     * pin of the same advert or link, for a host not saved yet: a record under [pinHex] gives its
     * own, or none. Never streams. Blocking, up to ~185 s; a cancelled [ticket] withdraws the
     * request, so its host stops asking.
     */
    fun requestAccess(
        address: String,
        port: Int,
        identity: ClientIdentity,
        pinHex: String,
        pqPin: String,
        deviceName: String,
        ticket: Ticket? = null,
    ): Paired = paired {
        val pq = store.getByFp(pinHex)?.pqPin ?: pqPin
        val watch = endsWhen { ticket?.cancelled == true }
        try {
            native.requestAccess(address, port, identity, pinHex, pq, deviceName)
        } finally {
            watch.cancel()
        }
    }

    /** The ML-DSA-87 pin the host named [fp] advertises, empty for none: for a host with no record. */
    fun advertisedPq(fp: String): String =
        discovered.firstOrNull { fp.isNotEmpty() && it.fingerprint.equals(fp, ignoreCase = true) }?.pq.orEmpty()

    /** Save the host a pairing answered as, paired, under [name], with the ML-DSA-87 pin it gave. */
    fun trustPaired(address: String, port: Int, name: String, paired: Paired.Ok): KnownHost {
        val host = store.trust(address, port, name, paired.fp, paired = true)
        val pq = paired.pq ?: return host
        store.learnPqPin(host, pq)
        return store.byId(host.id) ?: host
    }

    /** The latest pairing: an older one's answer is stale once another starts. */
    val pairings = Latest()

    private fun paired(ask: () -> String): Paired {
        val host = parsePaired(runCatching(ask).getOrDefault(""))
        return if (host != null) Paired.Ok(host.fp, host.pq) else Paired.Failed(native.lastError(), native.lastSaid())
    }

    // ---- wake ---------------------------------------------------------------------------------

    /** One wake at a time: a newer claim, or a bare [Latest.next], stops the older wait. */
    val wakes = Latest()

    /** One magic packet to [macs], now. A host that is up ignores it. */
    fun sendWake(macs: List<String>, lastIp: String) = native.wakeOnLan(macs, lastIp)

    /**
     * A person typed [address]:[port]: asks who answers there, for up to [Presence.ADD_PROBE_MS], and
     * joins the address to the saved host that does ([KnownHostStore.join]). The handshake
     * proves the answerer holds the certificate it shows, so that host needs no pairing there.
     * `null` when nothing answers or no saved host holds the certificate. Blocking.
     */
    fun joinTyped(address: String, port: Int): KnownHost? =
        native.probe(address, port, Presence.ADD_PROBE_MS)?.let { store.join(it, address, port) }

    /** Whether [kh] answers as itself at its saved address. Blocking, up to [timeoutMs]. */
    fun answers(kh: KnownHost, timeoutMs: Int): Boolean =
        Presence.isSelf(kh, native.probe(kh.address, kh.port, timeoutMs))

    /**
     * Whether [kh]'s host answers as itself at any address it is known by ([Presence.locate]).
     * The record moves to the one that did, so the next dial goes there. Blocking.
     */
    fun find(kh: KnownHost): Boolean {
        // Read again: a presence sweep can move the record while a caller waits on it.
        val at = locate(store.byId(kh.id) ?: kh) ?: return false
        store.learnAddress(kh.fpHex, at.address, at.port)
        return true
    }

    private fun advertOf(kh: KnownHost): DiscoveredHost? = discovered.firstOrNull { kh.matches(it) }

    private fun locate(kh: KnownHost): HostAddr? =
        Presence.locate(kh, advertOf(kh)) { address, port ->
            native.probe(address, port, Presence.PROBE_MS)
        }

    /**
     * Wakes [macs] at [lastIp] and waits for [isOnline] ([WakeLoop]) while [claim] is the latest
     * of [wakes] and nothing [cancelled] it. True when the host came up. Blocking.
     */
    fun wake(
        claim: Long,
        macs: List<String>,
        lastIp: String,
        isOnline: () -> Boolean,
        cancelled: () -> Boolean = { false },
        onTick: (seconds: Int, timedOut: Boolean, online: Boolean) -> Unit,
    ): Boolean = WakeLoop.run(
        send = { native.wakeOnLan(macs, lastIp) },
        isOnline = isOnline,
        cancelled = { !wakes.isCurrent(claim) || cancelled() },
        onTick = onTick,
        now = native::elapsedMs,
        sleep = native::sleep,
    )

    // ---- presence -----------------------------------------------------------------------------

    /** The live adverts, as the shell's browse last delivered them. */
    @Volatile var discovered: List<DiscoveredHost> = emptyList()

    /** Record ids that answered the last sweeps ([PresenceTracker]'s grace included). */
    @Volatile var reachable: Set<String> = emptySet()
        private set

    /** Record ids a finished sweep has asked, up or down. One not in it is not known to be asleep. */
    @Volatile var asked: Set<String> = emptySet()
        private set

    private val tracker = PresenceTracker()

    /**
     * Probes every host in [hosts] ([Presence.sweep]) at its address and at [liveFor]'s advert,
     * follows a pinned host that answered somewhere else (unless it keeps its address), and folds
     * the answers into [reachable]. A host with an invite is left out: it is reached through the
     * invite, so an answer on this network says nothing. A card saved by address alone that a
     * saved host's certificate answers is that host: it folds into the host's card
     * ([KnownHostStore.foldAnswered]). Blocking.
     */
    fun sweep(hosts: List<KnownHost>, liveFor: (KnownHost) -> DiscoveredHost?): Swept {
        val saved = hosts.filter { it.invite == null }
        val up = Presence.sweep(saved, liveFor) { addr, port -> native.probe(addr, port, Presence.PROBE_MS) }
            .toMutableMap()
        var moved = false
        for (kh in saved) {
            val answer = up[kh.id] ?: continue
            if (kh.fpHex.isNotEmpty()) {
                moved = store.learnAddress(kh.fpHex, answer.at.address, answer.at.port) || moved
                continue
            }
            val same = saved.firstOrNull { it.fpHex.isNotEmpty() && it.fpHex.equals(answer.fp, true) } ?: continue
            store.foldAnswered(answer.fp, kh.address, kh.port, moveThere = same.id !in up)
            up.remove(kh.id)
            up.getOrPut(same.id) { answer }
            moved = true
        }
        synchronized(tracker) {
            val ids = saved.map { it.id }.toSet()
            val next = tracker.apply(ids, up.keys)
            // A first answer of "down" changes a row too.
            val changed = next != reachable || !asked.containsAll(ids)
            reachable = next
            asked = asked + ids
            return Swept(next, changed, moved)
        }
    }

    // ---- host facts ---------------------------------------------------------------------------

    /** What each paired host last said this device may do TO it, by fingerprint. */
    val hostActions = ConcurrentHashMap<String, List<HostActions.Action>>()

    /** What each paired host has up, by fingerprint. */
    val nowPlaying = ConcurrentHashMap<String, List<RunningGame>>()

    /** The screens each paired host offers this device and its pick, by fingerprint. Absent = no Screen section. */
    val screens = ConcurrentHashMap<String, DisplayTargets.Targets>()

    /** When [hostActions], [nowPlaying] and [screens] were last asked, by fingerprint: their TTLs run from here. */
    val hostActionsAt = ConcurrentHashMap<String, Long>()
    val nowPlayingAt = ConcurrentHashMap<String, Long>()
    val screensAt = ConcurrentHashMap<String, Long>()

    private companion object {
        const val TAG = "punktfunk"

        /** The one failure that says an invite is over; every other leaves it as it was. */
        const val INVITE_ENDED = "invite-ended"

        /** The invite's server knows no host behind it: the invite is over, or the host is off. */
        const val INVITE_GONE = "invite-gone"
    }
}
