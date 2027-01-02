package io.unom.punktfunk

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import io.unom.punktfunk.kit.link.DeepLink
import io.unom.punktfunk.kit.security.HostInvite
import io.unom.punktfunk.kit.security.IdentityHolder
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.kit.security.KnownHostStore
import io.unom.punktfunk.models.ActiveSession
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Who a join is for: [invite] from a link, or [host], a saved one that is joined through the
 * invite it keeps. [name] is what the prompts call the host. For a link that is the link's own
 * name, never a saved host's: only the join itself shows that the link leads there.
 */
data class JoinAsk(
    val name: String,
    val invite: HostInvite? = null,
    val host: KnownHost? = null,
    val preset: String? = null,
    val launch: String? = null,
)

/**
 * The way through an invite: the join screen, the wait for the host's operator, and the stream or
 * the reason why not. One per process ([shared]), over both shells and every activity, because the
 * friend leaves the app here to send the device's code: a new activity finds the wait as it was.
 * While the app is away the core keeps the place in the host's line. A join that failed then is
 * dialed again once the app is back, and one that got in is too: nobody was there to play.
 *
 * [prepare] builds the dial, `null` without an identity, for which [refused] has the words;
 * [pending] waits until the host asks its operator, and answers the code the operator sees;
 * [open] shows a session and [close] ends one. Main thread.
 */
class JoinFlow(
    private val scope: CoroutineScope,
    private val services: HostServices,
    private val prepare: suspend (JoinAsk) -> DialSpec?,
    private val refused: () -> String,
    private val pending: suspend () -> String,
    private val open: (ActiveSession) -> Unit,
    private val close: (Long) -> Unit,
) {
    sealed interface Stage {
        val ask: JoinAsk

        /** The join screen. Nothing has left this device. */
        data class Asking(override val ask: JoinAsk) : Stage
        data class Connecting(override val ask: JoinAsk) : Stage

        /** The host's operator decides. [code] is what the friend sends them. */
        data class Waiting(override val ask: JoinAsk, val code: String) : Stage

        /** [token] is the native cause; [said] outranks its sentence when not empty. */
        data class NotIn(override val ask: JoinAsk, val token: String, val said: String) : Stage
    }

    /** What the prompts show; `null` while no join is under way. */
    var stage by mutableStateOf<Stage?>(null)
        private set

    /** A link's join is under way. */
    val dialingLink: Boolean
        get() = stage.let { (it is Stage.Connecting || it is Stage.Waiting) && it.ask.invite != null }

    /** A link's join screen is up, and Join was not pressed yet. */
    val askingLink: Boolean
        get() = stage.let { it is Stage.Asking && it.ask.invite != null }

    private var ticket: HostServices.Ticket? = null
    private var job: Job? = null

    private val screens = MutableStateFlow(0)
    private var leaves = 0

    /** An activity came to the screen. */
    fun shown() {
        screens.value++
    }

    /** An activity left it. */
    fun hidden() {
        if (--screens.value == 0) leaves++
    }

    /** An invite link: the join screen, unless this very invite is being joined already. */
    fun ask(link: DeepLink) {
        val invite = link.invite ?: return
        if (dialingLink && stage?.ask?.invite == invite) return
        cancel()
        stage = Stage.Asking(JoinAsk(link.name ?: invite.pq.take(8), invite))
    }

    /**
     * An invite link the system ended with the process: its join screen, or its join when the
     * friend had [joined] before.
     */
    fun resume(link: DeepLink, joined: Boolean) {
        if (stage != null) return
        ask(link)
        if (joined) join()
    }

    /** Join on the join screen, and Retry after a failure. */
    fun join() {
        val ask = stage?.ask ?: return
        join(ask)
    }

    /** A saved host's card. Its operator approved this device before, so nothing is asked. */
    fun join(host: KnownHost, preset: String?, launch: String?) =
        join(JoinAsk(host.name, host = host, preset = preset, launch = launch))

    /** Cancel and Close. A join in flight ends without a trace. */
    fun cancel() {
        ticket?.cancel()
        ticket = null
        stage = null
    }

    private fun join(ask: JoinAsk) {
        cancel()
        val mine = HostServices.Ticket()
        val before = job
        ticket = mine
        stage = Stage.Connecting(ask)
        job = scope.launch {
            before?.join() // this device dials one host at a time
            while (!mine.cancelled) {
                val left = leaves
                val dialed = dial(ask, mine)
                if (mine.cancelled) return@launch
                val away = screens.value == 0
                if (dialed is HostServices.Connected && !away) {
                    stage = null
                    open(dialed.session)
                    return@launch
                }
                if (dialed is HostServices.Connected) {
                    close(dialed.session.handle)
                } else if (dialed is HostServices.Failed && (leaves == left || dialed.token !in LOST_AWAY)) {
                    stage = Stage.NotIn(ask, dialed.token, dialed.said)
                    return@launch
                }
                screens.first { it > 0 }
                if (!mine.cancelled) stage = Stage.Connecting(ask)
            }
        }
    }

    private suspend fun dial(ask: JoinAsk, mine: HostServices.Ticket): HostServices.Dialed {
        val spec = prepare(ask) ?: return HostServices.Failed("identity", refused())
        val watch = scope.launch {
            val code = pending()
            if (!mine.cancelled) stage = Stage.Waiting(ask, code)
        }
        return try {
            services.dial(spec, ask.host, ask.name, ticket = mine)
        } finally {
            watch.cancel()
        }
    }

    companion object {
        /**
         * What a phone does to a dial while the app is away: its network sleeps, or the ten
         * minutes the host keeps the place run out unseen.
         */
        private val LOST_AWAY =
            setOf("timeout", "io", "", "invite-server-unreachable", "invite-no-path", "approval-timeout")

        @Volatile private var shared: JoinFlow? = null

        /** The process's one flow. */
        fun shared(context: Context): JoinFlow = shared ?: synchronized(this) {
            shared ?: over(context.applicationContext).also { shared = it }
        }

        private fun over(app: Context): JoinFlow {
            val services = HostServices(KnownHostStore(app), JniHostNative(app))
            val identities = IdentityHolder.shared(app)
            return JoinFlow(
                MainScope(),
                services,
                prepare = { ask ->
                    withContext(Dispatchers.IO) {
                        identities.await()?.let { me ->
                            val saved = ask.host ?: ask.invite?.let(services.store::invited)
                            val preset = PresetStore(app).resolveFor(saved, ask.preset, ask.launch)
                            DialSpec(
                                SettingsStore(app).load().effectiveFor(preset), me, host = "", port = 0,
                                pinHex = ask.host?.fpHex.orEmpty(), launch = ask.launch, dialer = "touch/invite",
                                preset = preset, invite = ask.invite, inviteName = ask.name,
                            )
                        }
                    }
                },
                refused = identities::blockedMessage,
                pending = ::awaitPendingCode,
                open = SessionGate.owner::open,
                close = SessionGate::close,
            )
        }
    }
}
