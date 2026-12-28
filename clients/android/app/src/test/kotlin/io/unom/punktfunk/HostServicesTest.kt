package io.unom.punktfunk

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.discovery.DiscoveredHost
import io.unom.punktfunk.kit.discovery.WakeLoop
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.HostPins
import io.unom.punktfunk.kit.security.KnownHostStore
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Both shells dial, pin and wake through [HostServices]; here it runs over a fake native layer. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36]) // Robolectric has no SDK 37 image yet; the app targets 37
class HostServicesTest {
    private val context: Context get() = ApplicationProvider.getApplicationContext()
    private val store by lazy { KnownHostStore(context) }
    private val native = FakeNative()
    private val services by lazy { HostServices(store, native) }
    private val me = ClientIdentity("cert", "key")

    @After
    fun releaseTheGate() = SessionGate.release()

    private fun spec(pin: String = "") = DialSpec(Settings(), me, ADDR, PORT, pin, launch = null, dialer = "test")

    @Test
    fun a_dial_that_lands_hands_over_the_session() = runBlocking<Unit> {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true)
        native.handles += 7L
        native.mgmtPort = 47991
        val dialed = services.dial(spec(FP), kh, "Desk") as HostServices.Connected
        assertEquals(7L, dialed.session.handle)
        assertEquals(kh.id, dialed.session.hostId)
        assertFalse(dialed.pinned)
        assertEquals(47991, store.byId(kh.id)?.mgmtPort)
        // A first dial to a host never saved keeps what it presented, unpaired.
        native.handles += 8L
        native.fingerprint = OTHER
        val first = services.dial(spec(), null, "Sofa") as HostServices.Connected
        assertTrue(first.pinned)
        assertEquals("Sofa", first.record?.name)
        assertFalse(store.getByFp(OTHER)!!.paired)
    }

    /** A pad session's dial says so, and its session holds nothing a redial or a resume could start. */
    @Test
    fun a_pad_session_is_never_dialled_again_as_a_stream() = runBlocking<Unit> {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true).copy(clipboardSync = true)
        native.handles += listOf(7L, 8L)
        val pads = (services.dial(spec(FP).asPadSession(), kh, "Desk") as HostServices.Connected).session
        assertTrue(native.specs.last().padOnly)
        assertTrue(pads.padOnly)
        assertEquals(null, pads.redial)
        assertFalse(pads.clipboardSync)
        assertEquals(null, services.wakeRedial(pads))
        // The same host's stream keeps both.
        val stream = (services.dial(spec(FP), kh, "Desk") as HostServices.Connected).session
        assertFalse(stream.padOnly)
        assertTrue(stream.clipboardSync)
        assertEquals(native.specs.last(), stream.redial)
    }

    /** A host that knows no pad sessions refuses, and the player reads that it needs an update. */
    @Test
    fun an_older_host_refuses_a_pad_session_in_words() = runBlocking<Unit> {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true)
        native.handles += 0L
        native.tokens += "host-needs-update"
        val refused = services.dial(spec(FP).asPadSession(), kh, "Desk") as HostServices.Failed
        assertFalse(refused.unreachable)
        assertEquals(1, native.connects)
        assertEquals(R.string.reject_host_needs_update, ConnectErrors.connectMessage(refused.token, false))
    }

    /** The ML-DSA-87 pin a connect ended on goes to the record, and the next connect dials on it. */
    @Test
    fun a_dial_keeps_the_mldsa87_pin_it_learned_and_offers_it_next() = runBlocking<Unit> {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true)
        val hex = "0b".repeat(32)
        val pin = ByteArray(32) { 0x0b }
        native.handles += listOf(7L, 8L, 9L, 0L, 10L, 11L)
        native.pq = byteArrayOf(1) + pin
        val first = services.dial(spec(FP), kh, "Desk") as HostServices.Connected
        assertEquals("", native.specs.last().pqPin)
        assertEquals(HostPins(FP, hex, false), store.byId(kh.id)!!.pins)
        assertEquals(HostPins(FP, hex, false), first.record!!.pins)
        // The next connect dials with the pending pin and ends on it confirmed.
        native.pq = byteArrayOf(2) + pin
        services.dial(spec(FP), first.record, "Desk")
        assertEquals(hex, native.specs.last().pqPin)
        assertFalse(native.specs.last().pqConfirmed)
        assertEquals(HostPins(FP, hex, true), store.byId(kh.id)!!.pins)
        // No answer from the native layer keeps what is saved, and so does a failed connect.
        native.pq = null
        services.dial(spec(FP), store.byId(kh.id), "Desk")
        assertTrue(native.specs.last().pqConfirmed)
        native.tokens += "io"
        assertTrue(services.dial(spec(FP), store.byId(kh.id), "Desk") is HostServices.Failed)
        assertEquals(HostPins(FP, hex, true), store.byId(kh.id)!!.pins)
        // A pairing that gave no pin drops the saved one with the pairing it came from.
        services.trustPaired(ADDR, PORT, "Desk", HostServices.Paired.Ok(FP))
        assertEquals(HostPins(FP), store.byId(kh.id)!!.pins)
        services.dial(spec(FP), store.byId(kh.id), "Desk")
        assertEquals("", native.specs.last().pqPin)
        assertFalse(native.specs.last().pqConfirmed)
        // A pairing that gave the host's pin saves it, and the next connect dials it.
        native.pairAnswer = "$FP 2 $hex"
        val again = services.pair(ADDR, PORT, me, "1234", "Phone") as HostServices.Paired.Ok
        services.trustPaired(ADDR, PORT, "Desk", again)
        assertEquals(HostPins(FP, hex, true), store.byId(kh.id)!!.pins)
        services.dial(spec(FP), store.byId(kh.id), "Desk")
        assertEquals(hex, native.specs.last().pqPin)
        assertTrue(native.specs.last().pqConfirmed)
    }

    /** Trust on first use keeps the ML-DSA-87 pin too: without it the next connect would be refused. */
    @Test
    fun a_host_trusted_on_first_use_reconnects_on_its_mldsa87_pin() = runBlocking<Unit> {
        native.handles += listOf(7L, 8L)
        native.fingerprint = OTHER
        native.pq = byteArrayOf(2) + ByteArray(32) { 0x0b }
        val first = services.dial(spec(), null, "Sofa") as HostServices.Connected
        assertFalse(first.record!!.paired)
        services.dial(spec(OTHER), store.getByFp(OTHER), "Sofa")
        assertEquals("0b".repeat(32), native.specs.last().pqPin)
    }

    /** An advert is not proof: only a host with no record is dialed or asked on the pin it advertises. */
    @Test
    fun an_advertised_mldsa87_pin_never_completes_a_saved_host() = runBlocking<Unit> {
        val advertised = "0d".repeat(32)
        native.handles += listOf(0L, 0L)
        services.dial(spec(OTHER).copy(pqPin = advertised), null, "Sofa")
        assertEquals(advertised, native.specs.last().pqPin)
        services.requestAccess(ADDR, PORT, me, OTHER, advertised, "Phone")
        assertEquals(OTHER to advertised, native.asked.last())

        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true)
        services.dial(spec(FP).copy(pqPin = advertised), kh, "Desk")
        assertEquals("", native.specs.last().pqPin)
        services.requestAccess(ADDR, PORT, me, FP, advertised, "Phone")
        assertEquals(FP to "", native.asked.last())
    }

    /** A saved host with only its P-256 pin is refused in words, and its PIN is the way back in. */
    @Test
    fun a_host_to_pair_again_says_so_and_takes_the_pin() = runBlocking<Unit> {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true)
        native.handles += 0L
        native.tokens += PAIR_AGAIN
        val refused = services.dial(spec(FP), kh, "Desk") as HostServices.Failed
        assertFalse(refused.unreachable)
        assertEquals(R.string.reject_pair_again, ConnectErrors.connectMessage(refused.token, requestAccess = false))
        native.tokens += PAIR_AGAIN
        assertTrue((services.requestAccess(ADDR, PORT, me, FP, "", "Phone") as HostServices.Paired.Failed).needsPin)
        // Nothing is dropped: the host stays, and the pairing gives the same record its new pin.
        val hex = "0b".repeat(32)
        native.pairAnswer = "$FP 2 $hex"
        val paired = services.pair(ADDR, PORT, me, "1234", "Phone") as HostServices.Paired.Ok
        assertEquals(kh.id, services.trustPaired(ADDR, PORT, "Desk", paired).id)
        assertEquals(HostPins(FP, hex, true), store.byId(kh.id)!!.pins)
    }

    @Test
    fun a_host_that_asks_for_a_pin_refuses_the_dial_until_paired() = runBlocking<Unit> {
        native.handles += 0L
        native.tokens += "identity-required"
        native.fingerprint = FP
        val refused = services.dial(spec(), null, "Desk") as HostServices.Failed
        assertEquals("identity-required", refused.token)
        // A typed refusal means the host is awake: no wake for it.
        assertFalse(refused.unreachable)
        assertTrue(store.all().isEmpty())
        native.pairAnswer = FP
        val paired = services.pair(ADDR, PORT, me, "1234", "Phone") as HostServices.Paired.Ok
        assertTrue(services.trustPaired(ADDR, PORT, "Desk", paired).paired)
        assertTrue(store.getByFp(FP)!!.paired)
    }

    @Test
    fun a_rejected_trust_saves_nothing() = runBlocking<Unit> {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true)
        native.handles += 0L
        native.tokens += "crypto"
        native.fingerprint = OTHER
        val refused = services.dial(spec(FP), kh, "Desk") as HostServices.Failed
        assertEquals("crypto", refused.token)
        assertFalse(refused.unreachable)
        // An operator's no for a request is the same: nothing pinned.
        native.tokens += "denied"
        assertEquals(HostServices.Paired.Failed("denied"), services.requestAccess(ADDR, PORT, me, "", "", "Phone"))
        assertEquals(1, store.all().size)
        assertEquals(FP, store.byId(kh.id)?.fpHex)
        // A host that takes a PIN instead: its words come along, and the shell opens the PIN.
        native.tokens += "not-armed"
        native.said = "Get a PIN for this device."
        val listed = services.requestAccess(ADDR, PORT, me, "", "", "Phone") as HostServices.Paired.Failed
        assertTrue(listed.needsPin)
        assertEquals("Get a PIN for this device.", listed.said)
    }

    @Test
    fun a_wake_that_answers_stops_waiting() {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true).copy(mac = listOf(MAC))
        native.answers = { n -> if (n >= 3) FP else null }
        val ticks = mutableListOf<Triple<Int, Boolean, Boolean>>()
        val up = services.wake(services.wakes.next(), kh.mac, kh.address, isOnline = { services.find(kh) }) { s, t, o ->
            ticks += Triple(s, t, o)
        }
        assertTrue(up)
        assertEquals(listOf(Triple(0, false, false), Triple(1, false, false), Triple(2, false, true)), ticks)
        assertEquals(1, native.packets)
        assertEquals(listOf("$ADDR:$PORT"), native.probed.distinct())
    }

    @Test
    fun a_wake_that_times_out_gives_up_at_the_budget() {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true).copy(mac = listOf(MAC))
        var last: Triple<Int, Boolean, Boolean>? = null
        val up = services.wake(services.wakes.next(), kh.mac, kh.address, isOnline = { services.find(kh) }) { s, t, o ->
            last = Triple(s, t, o)
        }
        assertFalse(up)
        assertEquals(Triple(WakeLoop.TIMEOUT_S, true, false), last)
        assertEquals(15, native.packets)
        // A newer wake, or the console's CancelWake, stops an older one before it sends.
        val older = services.wakes.next()
        services.wakes.next()
        assertFalse(services.wake(older, kh.mac, kh.address, isOnline = { false }) { _, _, _ -> error("ticked") })
        assertEquals(15, native.packets)
    }

    /** Away from home a woken host answers at an address it left, and the dial goes there. */
    @Test
    fun a_wake_finds_the_host_at_another_address_and_moves_the_record() {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true).copy(prevAddresses = listOf(VPN))
        store.save(kh)
        native.up = setOf(VPN)
        assertTrue(services.find(kh))
        assertEquals(VPN, store.byId(kh.id)!!.address)
    }

    /** Away from home with a link: the dial at the silent address ends once another one answers. */
    @Test
    fun a_dial_goes_where_the_host_answers_when_its_saved_address_is_silent() = runBlocking<Unit> {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true).copy(prevAddresses = listOf(VPN))
        store.save(kh)
        native.up = setOf(VPN)
        native.handles += listOf(0L, 7L)
        native.tokens += "timeout"
        native.holdNextConnect()
        val dialed = services.dial(spec(FP), kh, "Desk") as HostServices.Connected
        assertEquals(listOf(ADDR, VPN), native.specs.map { it.host })
        assertEquals(1, native.cancels)
        assertEquals(VPN, dialed.record!!.address)
        assertEquals(VPN, dialed.session.redial!!.host)
        assertEquals(listOf(VPN, ADDR), store.byId(kh.id)!!.let { listOf(it.address) + it.prevAddresses })
    }

    /** A dial is left alone while the saved address answers too, and where that address is kept. */
    @Test
    fun a_dial_stays_at_the_saved_address_while_it_answers_or_is_kept() = runBlocking<Unit> {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true).copy(prevAddresses = listOf(VPN))
        store.save(kh)
        native.up = setOf(ADDR, VPN)
        native.handles += listOf(0L, 0L)
        native.tokens += listOf("timeout", "timeout")
        assertTrue(services.dial(spec(FP), kh, "Desk") is HostServices.Failed)
        val kept = kh.copy(keepAddress = true)
        store.save(kept)
        native.up = setOf(VPN)
        assertTrue(services.dial(spec(FP), kept, "Desk") is HostServices.Failed)
        assertEquals(listOf(ADDR, ADDR), native.specs.map { it.host })
        assertEquals(0, native.cancels)
        assertEquals(ADDR, store.byId(kh.id)!!.address)
    }

    /** A kept address is probed alone and stays saved, whatever the advert says or answers. */
    @Test
    fun a_kept_address_ignores_the_advert_in_a_wake_and_a_sweep() {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true).copy(keepAddress = true)
        store.save(kh)
        val advert = DiscoveredHost(key = "id", name = "Desk", host = "10.0.0.5", port = PORT, fingerprint = FP)
        services.discovered = listOf(advert)
        assertFalse(services.find(kh))
        assertEquals(listOf("$ADDR:$PORT"), native.probed)
        native.probed.clear()
        native.answers = { FP }
        services.sweep(listOf(kh)) { advert }
        assertEquals(listOf("$ADDR:$PORT"), native.probed)
        assertEquals(ADDR, store.byId(kh.id)!!.address)
    }

    @Test
    fun a_dial_cancelled_mid_flight_closes_its_late_session() = runBlocking<Unit> {
        native.fingerprint = FP
        native.handles += 9L
        val wire = native.holdNextConnect()
        val ticket = HostServices.Ticket()
        val dialing = async(Dispatchers.Default) { services.dial(spec(), null, "Desk", ticket = ticket) }
        native.awaitOnWire()
        ticket.cancel()
        wire.countDown()
        assertEquals(HostServices.Cancelled, dialing.await())
        assertEquals(listOf(9L), native.closed)
        // Nothing pinned, and the gate is free for the next dial.
        assertTrue(store.all().isEmpty())
        assertTrue(SessionGate.take())
    }

    /** A host that waits for its operator holds the call: a cancel ends it there. */
    @Test
    fun a_cancel_ends_the_call_that_waits_for_the_operator() = runBlocking<Unit> {
        native.handles += 0L
        native.holdNextConnect()
        val dial = HostServices.Ticket()
        val dialing = async(Dispatchers.Default) { services.dial(spec(), null, "Desk", ticket = dial) }
        native.awaitOnWire()
        assertEquals(0, native.cancels)
        dial.cancel()
        assertEquals(HostServices.Cancelled, dialing.await())
        assertEquals(1, native.cancels)

        val request = HostServices.Ticket()
        native.askWaits = CountDownLatch(1)
        val asking = async(Dispatchers.IO) { services.requestAccess(ADDR, PORT, me, OTHER, "", "Phone", request) }
        request.cancel()
        assertEquals(HostServices.Paired.Failed(""), asking.await())
        assertEquals("the cancel ended it, not the test's own limit", 0L, native.askWaits!!.count)
    }

    @Test
    fun two_dials_in_a_row_open_one_session_at_a_time() = runBlocking<Unit> {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true)
        native.handles += listOf(10L, 11L)
        val wire = native.holdNextConnect()
        val first = async(Dispatchers.Default) { services.dial(spec(FP), kh, "Desk") }
        native.awaitOnWire()
        // A second dial while the first is out never reaches the host.
        val second = services.dial(spec(FP), kh, "Desk") as HostServices.Failed
        assertTrue(second.unreachable)
        assertEquals(1, native.connects)
        wire.countDown()
        assertEquals(10L, (first.await() as HostServices.Connected).session.handle)
        // Once it is back, the next dial goes out.
        assertEquals(11L, (services.dial(spec(FP), kh, "Desk") as HostServices.Connected).session.handle)
        assertEquals(2, native.connects)
    }

    @Test
    fun a_woken_host_that_refuses_setup_is_dialed_again() = runBlocking<Unit> {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true)
        native.sleep(500)
        native.handles += listOf(0L, 0L, 12L)
        native.tokens += listOf("setup-failed", "setup-failed")
        native.wakeWaits += listOf(1L, 1L)
        val dialed = services.dial(spec(FP), kh, "Desk") as HostServices.Connected
        assertEquals(12L, dialed.session.handle)
        assertEquals(3, native.connects)
        // The window runs from the first refusal and rides into the session's redial.
        assertEquals(listOf(-1L, 0L), native.wakeAsks)
        assertEquals(500L, dialed.session.redial?.wakeSince)
        native.wakeWaits += 2L
        assertEquals(2L, services.wakeRedial(dialed.session)?.second)
        // Once the core says the window shut, the refusal shows.
        native.handles += 0L
        native.tokens += "setup-failed"
        assertEquals("setup-failed", (services.dial(spec(FP), kh, "Desk") as HostServices.Failed).token)
    }

    @Test
    fun an_unlock_rides_only_the_first_dial_of_a_woken_host() = runBlocking<Unit> {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true)
        native.handles += listOf(0L, 13L)
        native.tokens += "setup-failed"
        native.wakeWaits += 1L
        val unlock = Unlock(UNLOCK_PASSWORD, byteArrayOf(1, 2, 3))
        services.dial(spec(FP), kh, "Desk", unlock = unlock) as HostServices.Connected
        assertEquals(listOf(listOf<Byte>(1, 2, 3), null), native.unlocks.map { it?.toList() })
        // A dial the gate refuses never reaches the host, and its secret is gone.
        assertTrue(SessionGate.take())
        val refused = Unlock(UNLOCK_PASSWORD, byteArrayOf(4, 5))
        services.dial(spec(FP), kh, "Desk", unlock = refused) as HostServices.Failed
        assertEquals(2, native.connects)
        assertTrue(refused.secret.all { it == 0.toByte() })
    }

    /** The native layer, scripted: each connect takes the next of [handles]. */
    private class FakeNative : HostNative {
        val handles = ArrayDeque<Long>()
        val tokens = ArrayDeque<String>()
        var fingerprint = ""
        var mgmtPort = 0
        var pairAnswer = ""

        /** What each connect was asked for, and the pin reply the next ones end on (`null` keeps what is saved). */
        val specs = mutableListOf<DialSpec>()
        var pq: ByteArray? = null

        /** The fingerprint the [n]th probe hears, counted from 1. */
        var answers: (Int) -> String? = { null }
        val probed = mutableListOf<String>()

        /** Addresses that answer every probe as [FP]. */
        var up = emptySet<String>()
        val closed = mutableListOf<Long>()

        @Volatile var connects = 0
        var packets = 0
        private var clock = 0L
        private var wire: CountDownLatch? = null
        @Volatile private var held: CountDownLatch? = null
        private val onWire = CountDownLatch(1)

        /** The next connect waits on the returned latch: the dial is out until it counts down. */
        fun holdNextConnect() = CountDownLatch(1).also { wire = it; held = it }

        fun awaitOnWire() = assertTrue(onWire.await(5, TimeUnit.SECONDS))

        /** The dials ended from outside: one that is held returns at once. */
        @Volatile var cancels = 0
        override fun cancelDial(): Boolean {
            val waits = listOfNotNull(held, askWaits).filter { it.count > 0 }
            if (waits.isEmpty()) return false
            cancels++
            waits.forEach { it.countDown() }
            return true
        }

        /** What each connect carried; a copy of the secret, taken before the dial wipes it. */
        val unlocks = mutableListOf<ByteArray?>()

        override suspend fun connect(spec: DialSpec, unlock: Unlock?): Long {
            connects++
            specs += spec
            unlocks += unlock?.secret?.copyOf()
            wire?.let { held ->
                wire = null
                onWire.countDown()
                withContext(Dispatchers.IO) { held.await(5, TimeUnit.SECONDS) }
            }
            return handles.removeFirst()
        }

        override fun lastError(): String = tokens.removeFirstOrNull() ?: ""
        var said = ""
        override fun lastSaid(): String = said
        override fun close(handle: Long) {
            closed += handle
        }

        override fun fingerprint(handle: Long): String = fingerprint
        override fun mgmtPort(handle: Long): Int = mgmtPort
        override fun pqPin(handle: Long): ByteArray? = pq
        override fun probe(address: String, port: Int, timeoutMs: Int): String? {
            synchronized(probed) { probed += "$address:$port" }
            return if (address in up) FP else answers(probed.size)
        }

        override fun wakeOnLan(macs: List<String>, lastIp: String) {
            packets++
        }

        override fun pair(address: String, port: Int, identity: ClientIdentity, pin: String, deviceName: String) =
            pairAnswer

        override fun requestAccess(
            address: String,
            port: Int,
            identity: ClientIdentity,
            pinHex: String,
            pqPin: String,
            deviceName: String,
        ): String {
            asked += pinHex to pqPin
            askWaits?.await(5, TimeUnit.SECONDS)
            return ""
        }

        /** The pins each access request was held to, and what holds the next one until it is cancelled. */
        val asked = mutableListOf<Pair<String, String>>()
        @Volatile var askWaits: CountDownLatch? = null

        /** The core's woken-host answers, in order; -1 once spent. */
        val wakeWaits = ArrayDeque<Long>()
        val wakeAsks = mutableListOf<Long>()
        override fun wakeRedialDelayMs(autoWake: Boolean, token: String, sinceFirstMs: Long): Long {
            wakeAsks += sinceFirstMs
            return wakeWaits.removeFirstOrNull() ?: -1
        }

        override fun sessionWakeRedialDelayMs(handle: Long, autoWake: Boolean, sinceFirstMs: Long) =
            wakeRedialDelayMs(autoWake, "", sinceFirstMs)

        override fun elapsedMs(): Long = clock
        override fun sleep(ms: Long) {
            clock += ms
        }
    }

    private companion object {
        const val ADDR = "192.168.1.9"
        const val VPN = "100.64.0.7"
        const val PORT = 9777
        const val MAC = "aa:bb:cc:dd:ee:ff"
        val FP = "ab".repeat(32)
        val OTHER = "cd".repeat(32)
    }
}
