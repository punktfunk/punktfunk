package io.unom.punktfunk

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import io.unom.punktfunk.components.HostLine
import io.unom.punktfunk.components.HostTileState
import io.unom.punktfunk.console.ConsoleJson
import io.unom.punktfunk.console.dialEnd
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.discovery.DiscoveredHost
import io.unom.punktfunk.kit.link.DeepLink
import io.unom.punktfunk.kit.link.LinkRoute
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.HostInvite
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.kit.security.KnownHostStore
import io.unom.punktfunk.kit.security.LearnedPin
import io.unom.punktfunk.kit.security.SecretText
import io.unom.punktfunk.kit.security.isPunktfunkInviteServer
import io.unom.punktfunk.models.ActiveSession
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Joining through an invite: what it dials, what it saves and when, and what the shells offer after. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class JoinTest {
    private val context: Context get() = ApplicationProvider.getApplicationContext()

    /** The secrets' file, in the clear: the JVM has no Android Keystore. */
    private val secrets = object : SecretText {
        var text = ""
        override fun read() = text
        override fun write(text: String) {
            this.text = text
        }
    }
    private val store by lazy { KnownHostStore(context, secrets) }
    private val native = FakeNative()
    private val services by lazy { HostServices(store, native) }
    private val me = ClientIdentity(pem("p256"), "key", pem("mldsa87"), "pq key")

    @After
    fun releaseTheGate() = SessionGate.release()

    private fun link(pq: String = PQ, server: String = SERVER, code: String = CODE, name: String = "Her PC") =
        DeepLink(LinkRoute.INVITE, hostRef = "", pq = pq, name = name, invite = HostInvite(server, code, pq))

    private fun spec(invite: HostInvite?, pin: String = "", name: String = "Her PC") = DialSpec(
        Settings(), me, "", 0, pin, launch = null, dialer = "test", invite = invite, inviteName = name,
    )

    private suspend fun join(invite: HostInvite) = services.dial(spec(invite), null, "Her PC")

    /** A paired host at an address, holding [PQ] as the rollover left it. */
    private fun savedHost(confirmed: Boolean = false): KnownHost {
        val kh = store.trust(ADDR, PORT, "Desk", FP, paired = true)
        store.learnPqPin(kh, LearnedPin(PQ, confirmed))
        return store.byId(kh.id)!!
    }

    // ---- the store rules ----------------------------------------------------------------------

    @Test
    fun a_link_to_a_host_not_saved_makes_one_new_record_and_only_once_in() = runBlocking<Unit> {
        savedHost()
        val before = store.all()
        val invite = link(pq = OTHER_PQ).invite!!
        native.fail("invite-no-path")
        assertTrue(join(invite) is HostServices.Failed)
        assertEquals(before, store.all())
        assertEquals("", secrets.text)

        native.land("Living Room")
        val joined = join(invite) as HostServices.Connected
        assertTrue(joined.pinned)
        val made = store.all().single { it.id != before.single().id }
        assertEquals("pq:$OTHER_PQ", made.fpHex)
        assertEquals("", made.p256Pin)
        assertEquals("", made.address)
        assertEquals("Living Room", made.name)
        assertEquals(LearnedPin(OTHER_PQ, true), LearnedPin(made.pqPin, made.pqConfirmed))
        assertTrue(made.paired)
        assertFalse(made.answers)
        assertEquals(before.single(), store.byId(before.single().id))
        // Joining it again renews that record.
        native.land("Living Room")
        join(invite)
        assertEquals(2, store.all().size)
        assertEquals(REJOIN, native.specs.last().invite!!.rejoin)
    }

    /** Its name on the wire is the link's while the host gives none. */
    @Test
    fun a_host_that_gives_no_name_keeps_the_links() = runBlocking<Unit> {
        native.land("")
        assertEquals("Her PC", (join(link().invite!!) as HostServices.Connected).record!!.name)
    }

    @Test
    fun a_link_with_a_saved_hosts_pin_changes_that_host_only_once_in() = runBlocking<Unit> {
        val kh = savedHost()
        native.land("Desk")
        join(link().invite!!)
        val first = store.byId(kh.id)!!
        assertEquals(SERVER, first.invite!!.server)
        assertTrue(first.pqConfirmed)
        assertEquals(FP, first.p256Pin)

        val second = link(server = "other.example", code = OTHER_CODE, name = "Trust me")
        val flow = flow()
        flow.ask(second)
        // The link's own name: nothing yet shows that it leads to Desk.
        assertEquals("Trust me", flow.stage!!.ask.name)
        flow.cancel()
        native.fail("timeout")
        join(second.invite!!)
        assertEquals(first, store.byId(kh.id))
        assertEquals(CODE, store.inviteOf(first)!!.code)

        native.land("Desk")
        join(second.invite!!)
        assertEquals("other.example", store.byId(kh.id)!!.invite!!.server)
        assertEquals(OTHER_CODE, store.inviteOf(store.byId(kh.id)!!)!!.code)
        assertEquals(1, store.all().size)
    }

    @Test
    fun the_token_goes_only_with_the_invite_that_gave_it_out() = runBlocking<Unit> {
        native.land("Desk")
        join(link().invite!!)
        native.fail("denied")
        for (other in listOf(link(server = "other.example"), link(code = OTHER_CODE), link(pq = OTHER_PQ))) {
            join(other.invite!!)
            assertEquals("", native.specs.last().invite!!.rejoin)
        }
        join(link().invite!!)
        assertEquals(REJOIN, native.specs.last().invite!!.rejoin)
    }

    @Test
    fun ended_ends_the_saved_invite_it_names_and_no_other() = runBlocking<Unit> {
        native.land("Sofa")
        join(link().invite!!)
        val sofa = store.all().single()
        for (stranger in listOf(link(code = OTHER_CODE), link(server = "other.example"))) {
            native.fail("invite-ended")
            join(stranger.invite!!)
            assertEquals(sofa, store.byId(sofa.id))
        }
        // The host away, or the server silent, says nothing about the invite.
        for (token in listOf("invite-gone", "invite-server-unreachable", "invite-app-outdated", "denied")) {
            native.fail(token)
            services.dial(spec(null, sofa.fpHex), sofa, sofa.name)
            assertFalse(token, store.byId(sofa.id)!!.inviteEnded)
        }
        native.fail("invite-ended")
        services.dial(spec(null, sofa.fpHex), sofa, sofa.name)
        assertTrue(store.byId(sofa.id)!!.inviteEnded)
        // Nothing dials an ended invite; the link of a new one does.
        val dials = native.specs.size
        assertTrue(services.dial(spec(null, sofa.fpHex), sofa, sofa.name) is HostServices.Failed)
        assertEquals(dials, native.specs.size)
        native.land("Sofa")
        join(link(code = OTHER_CODE).invite!!)
        assertFalse(store.byId(sofa.id)!!.inviteEnded)
    }

    @Test
    fun a_host_with_an_address_dials_it_again_once_the_invite_ended() = runBlocking<Unit> {
        val kh = savedHost(confirmed = true)
        native.land("Desk")
        join(link().invite!!)
        native.fail("invite-ended")
        services.dial(spec(null, FP), store.byId(kh.id), "Desk")
        assertNull(store.byId(kh.id)!!.invite)
        assertTrue(store.byId(kh.id)!!.answers)
        assertFalse(CODE in secrets.text)
    }

    /** The invite's server knows no host behind it: over when the paired host is up, else open. */
    @Test
    fun an_invite_no_host_stands_behind_is_over_once_the_host_answers() = runBlocking<Unit> {
        val kh = savedHost(confirmed = true)
        native.land("Desk")
        join(link().invite!!)
        native.fail("invite-gone")
        for (stranger in listOf(null, "bb".repeat(32))) {
            native.answers = stranger
            val failed = services.dial(spec(null, FP), store.byId(kh.id), "Desk") as HostServices.Failed
            assertEquals("invite-gone", failed.token)
            assertTrue("a redial goes on", failed.passing)
            assertFalse(store.byId(kh.id)!!.answers)
        }
        native.answers = FP
        val failed = services.dial(spec(null, FP), store.byId(kh.id), "Desk") as HostServices.Failed
        assertEquals("invite-ended", failed.token)
        assertFalse(failed.passing)
        assertTrue(store.byId(kh.id)!!.answers)
    }

    @Test
    fun no_advert_and_no_address_selects_a_joined_host() = runBlocking<Unit> {
        native.land("Sofa")
        join(link().invite!!)
        val made = store.all().single()
        val advert = DiscoveredHost("k", "Sofa", ADDR, made.port, FP, pq = PQ)
        assertFalse(made.matches(advert))
        assertEquals(false, made.names(FP, PQ))
        assertNull(store.get(made.address, made.port))
        assertNull(store.resolve(FP, made.address, made.port))
        // A host met at an address stays a record of its own.
        store.trust("", made.port, "Desk", FP, paired = true)
        assertEquals(2, store.all().size)
    }

    // ---- the store and its secrets ------------------------------------------------------------

    @Test
    fun a_saved_invite_reads_back_and_its_secrets_stay_out_of_the_records() = runBlocking<Unit> {
        native.land("Sofa")
        join(link().invite!!)
        val kh = store.all().single()
        assertEquals(HostInvite(SERVER, CODE, PQ, REJOIN), KnownHostStore(context, secrets).inviteOf(kh))
        val records = context.getSharedPreferences("punktfunk_hosts", Context.MODE_PRIVATE).all.toString()
        for (said in listOf(records, "$kh", "${store.inviteOf(kh)}", "${native.specs.last()}", "${link().invite}")) {
            assertFalse(CODE in said)
            assertFalse(REJOIN in said)
        }
        store.remove(kh)
        assertEquals("{}", secrets.text)
    }

    /** A phone transfer takes the records along and leaves the secrets: that phone was not approved. */
    @Test
    fun a_record_without_its_secrets_reads_as_ended() = runBlocking<Unit> {
        native.land("Sofa")
        join(link().invite!!)
        secrets.text = ""
        val kh = store.all().single()
        val failed = services.dial(spec(null, kh.fpHex), kh, kh.name) as HostServices.Failed
        assertEquals("invite-ended", failed.token)
        assertTrue(store.all().single().inviteEnded)
    }

    /** Saved when a code had 16 characters: the card asks for a new invite, and nothing is dialed. */
    @Test
    fun a_saved_code_no_link_carries_reads_as_ended() = runBlocking<Unit> {
        native.land("Sofa")
        join(link().invite!!)
        secrets.text = secrets.text.replace(CODE, CODE.take(16))
        val dials = native.specs.size
        val kh = store.all().single()
        val failed = services.dial(spec(null, kh.fpHex), kh, kh.name) as HostServices.Failed
        assertEquals("invite-ended", failed.token)
        assertEquals(dials, native.specs.size)
        assertTrue(store.all().single().inviteEnded)
    }

    // ---- the dial -----------------------------------------------------------------------------

    /** A saved host is joined on its ML-DSA-87 pin, and a lost stream joins it the same way. */
    @Test
    fun a_saved_host_and_its_redial_go_through_the_invite() = runBlocking<Unit> {
        native.land("Sofa")
        val first = join(link().invite!!) as HostServices.Connected
        native.land("Sofa")
        services.dial(first.session.redial!!, first.record, "Sofa")
        val again = native.specs.last()
        assertEquals(HostInvite(SERVER, CODE, PQ, REJOIN), again.invite)
        assertEquals(PQ, again.pqPin)
        assertTrue(again.pqConfirmed)
    }

    @Test
    fun cancel_ends_the_wait_and_leaves_no_trace() = runBlocking<Unit> {
        val ticket = HostServices.Ticket()
        native.waits = true
        val dial = async(Dispatchers.IO) { services.dial(spec(link().invite), null, "Her PC", ticket = ticket) }
        native.waiting.await(5, TimeUnit.SECONDS)
        ticket.cancel()
        withTimeout(5_000) { assertEquals(HostServices.Cancelled, dial.await()) }
        assertTrue(store.all().isEmpty())
        assertTrue(SessionGate.take())
    }

    // ---- the flow -----------------------------------------------------------------------------

    private val scope = CoroutineScope(Dispatchers.Unconfined)
    private val opened = mutableListOf<ActiveSession>()
    private val closed = mutableListOf<Long>()

    @After
    fun stopTheFlow() = scope.cancel()

    private fun flow() = JoinFlow(
        scope, services,
        prepare = { ask -> spec(ask.invite, ask.host?.fpHex.orEmpty(), ask.name) },
        refused = { "" },
        pending = {
            while (!native.waits) delay(10)
            SHOWN
        },
        open = opened::add,
        close = closed::add,
    )

    private suspend fun until(what: () -> Boolean) = withTimeout(5_000) { while (!what()) delay(10) }

    @Test
    fun the_wait_shows_the_code_the_native_layer_reports() = runBlocking<Unit> {
        val flow = flow().apply { shown() }
        flow.ask(link())
        assertTrue("nothing is sent before Join", native.specs.isEmpty())
        native.waits = true
        flow.join()
        until { flow.stage is JoinFlow.Stage.Waiting }
        assertEquals(SHOWN, (flow.stage as JoinFlow.Stage.Waiting).code)
        assertTrue(flow.dialingLink)
        // The same link again, from the messenger, finds the wait as it was.
        flow.ask(link())
        assertTrue(flow.stage is JoinFlow.Stage.Waiting)
        native.land("Sofa")
        native.waits = false
        until { opened.size == 1 }
        assertNull(flow.stage)
    }

    /** The system ended the app: the join screen asks again, and a join that ran goes on. */
    @Test
    fun a_restored_link_asks_or_goes_on() = runBlocking<Unit> {
        val asked = flow().apply { shown() }
        asked.resume(link(), joined = false)
        assertTrue(asked.askingLink)
        assertFalse(asked.dialingLink)
        asked.cancel()
        native.waits = true
        asked.resume(link(), joined = true)
        until { asked.stage is JoinFlow.Stage.Waiting }
        assertFalse(asked.askingLink)
        asked.cancel()
    }

    @Test
    fun a_failure_says_why_and_changes_nothing() = runBlocking<Unit> {
        val flow = flow().apply { shown() }
        flow.ask(link())
        native.fail("denied")
        flow.join()
        until { flow.stage is JoinFlow.Stage.NotIn }
        assertEquals("denied", (flow.stage as JoinFlow.Stage.NotIn).token)
        assertTrue(store.all().isEmpty())
        flow.cancel()
        assertNull(flow.stage)
    }

    /** The friend is in the messenger: a wait that broke or ended meanwhile starts again on return. */
    @Test
    fun a_wait_the_app_left_goes_on_when_it_returns() = runBlocking<Unit> {
        val flow = flow().apply { shown() }
        flow.ask(link())
        native.waits = true
        flow.join()
        until { flow.stage is JoinFlow.Stage.Waiting }
        flow.hidden()
        native.fail("timeout")
        native.waits = false
        delay(300)
        assertEquals("no dial while away", 1, native.specs.size)
        assertFalse(flow.stage is JoinFlow.Stage.NotIn)
        native.land("Sofa")
        flow.shown()
        until { opened.size == 1 }
        assertEquals(2, native.specs.size)
    }

    @Test
    fun a_host_that_let_an_absent_friend_in_streams_once_they_return() = runBlocking<Unit> {
        val flow = flow().apply { shown() }
        flow.ask(link())
        native.waits = true
        flow.join()
        until { flow.stage is JoinFlow.Stage.Waiting }
        flow.hidden()
        native.land("Sofa")
        native.waits = false
        until { closed.size == 1 }
        assertTrue(opened.isEmpty())
        native.land("Sofa")
        flow.shown()
        until { opened.size == 1 }
        assertEquals("the approval holds", REJOIN, native.specs.last().invite!!.rejoin)
    }

    // ---- what the shells show -----------------------------------------------------------------

    @Test
    fun a_card_offers_only_the_join_and_its_page() {
        val dials = KnownHost(ADDR, PORT, "Desk", FP, paired = true, mac = listOf("aa:bb:cc:dd:ee:ff"))
        val invite = io.unom.punktfunk.kit.security.SavedInvite(SERVER, PQ)
        fun acts(kh: KnownHost, pinned: Boolean = false, online: Boolean = false) =
            cardActs(kh, pinned, online, resumes = true, switches = true)
        assertEquals(
            listOf(
                CardAct.LIBRARY, CardAct.WAKE, CardAct.SWITCH_PROFILE,
                CardAct.COPY_LINK, CardAct.DETAILS, CardAct.CONNECT_WITH,
            ),
            acts(dials),
        )
        assertTrue(CardAct.RESUME in acts(dials, online = true))
        assertEquals(listOf(CardAct.DETAILS, CardAct.CONNECT_WITH), acts(dials.copy(invite = invite)))
        assertEquals(listOf(CardAct.UNPIN), acts(dials.copy(invite = invite), pinned = true))
        assertEquals(listOf(CardAct.DETAILS), acts(dials.copy(invite = invite.copy(ended = true))))
        assertFalse(dials.copy(invite = invite).answers)
    }

    @Test
    fun a_card_says_how_the_host_is_reached_and_not_whether_it_is_on() {
        for (online in listOf(true, false)) {
            val line = { ended: Boolean? -> HostLine.of(true, online, false, "Hades", true, ended) }
            assertEquals(HostLine.ByInvite, line(false))
            assertEquals(HostLine.InviteEnded, line(true))
        }
        assertEquals(HostTileState.Outline, HostLine.ByInvite.tile(paired = true))
        assertEquals(HostTileState.Asleep, HostLine.InviteEnded.tile(paired = true))
    }

    @Test
    fun a_console_row_names_the_invite_and_nothing_that_needs_an_address() = runBlocking<Unit> {
        val kh = savedHost()
        fun row() = JSONArray(
            ConsoleJson.hostRows(store.all(), emptyList(), setOf(kh.id), emptyList(), autoWake = true),
        ).getJSONObject(0)
        assertFalse(row().has("invite_ended"))
        native.land("Desk")
        join(link().invite!!)
        assertFalse(row().getBoolean("invite_ended"))
        assertFalse(row().getBoolean("online"))
        store.inviteEnded(link().invite!!)
        // It has an address and a P-256 pin, so it is dialed there again.
        assertFalse(row().has("invite_ended"))
        // The console goes on to a PIN or a password after these, and a joined host takes neither.
        for (token in listOf("crypto", "profile-locked", "pair-again")) {
            assertEquals(setOf("msg"), JSONObject(dialEnd(token, "", context.resources, true)).keys().asSequence().toSet())
        }
    }

    @Test
    fun every_ending_has_its_sentence_and_only_a_hopeless_one_no_retry() {
        val sentences = mapOf(
            "invite-server-unreachable" to R.string.join_server_unreachable,
            "invite-gone" to R.string.join_host_away,
            "invite-ended" to R.string.join_ended,
            "invite-too-many-waiting" to R.string.join_too_many_waiting,
            "invite-app-outdated" to R.string.join_app_outdated,
            "invite-server-outdated" to R.string.join_server_outdated,
            "invite-no-path" to R.string.join_no_path,
            "denied" to R.string.reject_denied,
            "approval-timeout" to R.string.join_not_approved,
            "pair-again" to R.string.join_identity_changed,
            "crypto" to R.string.join_identity_changed,
            "timeout" to R.string.error_host_timeout,
        )
        for ((token, message) in sentences) assertEquals(token, message, ConnectErrors.joinMessage(token))
        // Another connect's failure words the invite tokens alike.
        assertEquals(R.string.join_ended, ConnectErrors.connectMessage("invite-ended", requestAccess = false))
        val hopeless = setOf("denied", "invite-ended", "invite-app-outdated", "invite-server-outdated", "pair-again", "crypto")
        assertEquals(hopeless, sentences.keys.filterNot(ConnectErrors::joinsAgain).toSet())
    }

    @Test
    fun only_punktfunks_own_server_is_called_that() {
        for (ours in listOf("invite.punktfunk.unom.io", "Invite.Punktfunk.unom.io:9770")) {
            assertTrue(ours, isPunktfunkInviteServer(ours))
        }
        for (other in listOf("invite.punktfunk.unom.io:443", "invite.punktfunk.unom.io.example", "example")) {
            assertFalse(other, isPunktfunkInviteServer(other))
        }
    }

    private class FakeNative : HostNative {
        val specs = mutableListOf<DialSpec>()
        val waiting = CountDownLatch(1)

        /** The host's operator has not decided: a connect stays out until this falls or it is cancelled. */
        @Volatile var waits = false
        @Volatile private var cancelled = false

        /** The certificate that answers a probe, at any address. */
        @Volatile var answers: String? = null
        @Volatile private var token: String? = null
        @Volatile private var name = ""
        private var handles = 0L

        /** The next connect gets in, to a host that calls itself [name]. */
        fun land(name: String) {
            token = null
            this.name = name
        }

        fun fail(token: String) {
            this.token = token
        }

        override suspend fun connect(spec: DialSpec, unlock: Unlock?): Long {
            specs += spec
            cancelled = false
            withContext(Dispatchers.IO) {
                while (waits && !cancelled) {
                    waiting.countDown()
                    delay(10)
                }
            }
            if (cancelled) token = "timeout"
            return if (token == null) ++handles else 0L
        }

        override fun cancelDial(): Boolean {
            cancelled = true
            return true
        }

        override fun joined(handle: Long) = REJOIN to name
        override fun lastError(): String = token.orEmpty()
        override fun close(handle: Long) {}
        override fun fingerprint(handle: Long): String = "00".repeat(32)
        override fun mgmtPort(handle: Long): Int = 0
        override fun pqPin(handle: Long): ByteArray? = byteArrayOf(2) + ByteArray(32) { 0x0c }
        override fun probe(address: String, port: Int, timeoutMs: Int): String? = answers
        override fun wakeOnLan(macs: List<String>, lastIp: String) {}
        override fun pair(a: String, p: Int, i: ClientIdentity, pin: String, d: String): String = ""
        override fun requestAccess(a: String, p: Int, i: ClientIdentity, pin: String, pq: String, d: String) = ""
        override fun wakeRedialDelayMs(autoWake: Boolean, token: String, sinceFirstMs: Long): Long =
            error("a join wakes nothing")
        override fun sessionWakeRedialDelayMs(handle: Long, autoWake: Boolean, sinceFirstMs: Long): Long = -1
        override fun elapsedMs(): Long = 0
        override fun sleep(ms: Long) {}
    }

    private companion object {
        const val ADDR = "192.168.1.50"
        const val PORT = 9777
        const val SERVER = "invite.example.net"
        const val CODE = "0123456789abcdefghjkmnpqrstvwxyz"
        const val OTHER_CODE = "abcdefghjkmnpqrstvwxyz0123456789"
        const val SHOWN = "AB12-CD34"
        const val REJOIN = "0f1e2d3c4b5a69780f1e2d3c4b5a6978"
        val FP = "ab".repeat(32)
        val PQ = "cd".repeat(32)
        val OTHER_PQ = "ef".repeat(32)

        fun pem(what: String) = "-----BEGIN CERTIFICATE-----\n" +
            java.util.Base64.getEncoder().encodeToString(what.toByteArray()) + "\n-----END CERTIFICATE-----\n"
    }
}
