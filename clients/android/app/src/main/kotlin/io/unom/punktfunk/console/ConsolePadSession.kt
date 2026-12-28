package io.unom.punktfunk.console

import android.content.Context
import androidx.compose.runtime.snapshotFlow
import io.unom.punktfunk.ConnectErrors
import io.unom.punktfunk.DialSpec
import io.unom.punktfunk.HostServices
import io.unom.punktfunk.PAIR_AGAIN
import io.unom.punktfunk.ProfileChoice
import io.unom.punktfunk.ProfileRetry
import io.unom.punktfunk.SessionGate
import io.unom.punktfunk.Settings
import io.unom.punktfunk.StreamPreset
import io.unom.punktfunk.asPadSession
import io.unom.punktfunk.effectiveFor
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.NativeBridge.ConsolePush
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.leaveLine
import io.unom.punktfunk.leaving
import io.unom.punktfunk.padSessionShortcuts
import io.unom.punktfunk.stillListed
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.first
import org.json.JSONObject

/** The pad session a `PadSession` command asked for, from its dial to its end. Main thread. */
internal class ConsolePad(val req: JSONObject) {
    val ticket = HostServices.Ticket()

    /** The open session; 0 while the dial is out. */
    var handle = 0L

    /** Runs until the dial has returned and the session it opened is over. */
    var job: Job? = null

    /** Leaves on purpose, as Disconnect does. A dial still out ends, or closes what it opens. */
    fun leave() {
        ticket.cancel()
        if (handle == 0L) return
        NativeBridge.nativeDisconnectQuit(handle)
        SessionGate.owner.end(handle)
    }
}

/**
 * `ConsoleCmd::PadSession`: this device becomes a controller for the saved host the command's
 * fingerprint names. The console raised its card already, and each phase goes to that card under
 * the command's `req`; `null` drops it. A refusal is a notice in the touch home's words. An
 * earlier pad session ends first, and this dial waits until the earlier one's dial has returned:
 * the [SessionGate] refuses a second dial.
 */
internal fun SkiaConsole.startPadSession(c: JSONObject) {
    val app = appContext ?: return
    val req = c.optJSONObject("req") ?: return
    val before = state.now { padSession }
    before?.leave()
    val pad = ConsolePad(req)
    state.now { padSession = pad }
    pad.job = state.launch {
        before?.job?.join()
        val refused = if (pad.ticket.cancelled) null else holdPadSession(app, pad, c.optString("fp_hex"))
        if (padSession === pad) padSession = null
        pushPadPhase(req, null)
        refused?.let { notice(it) }
    }
}

/**
 * `ConsoleCmd::LeavePadSession`: the person left the card of `req`. Another one's changes nothing.
 * The pad session keeps its place in the state until its job ends, for the next one to wait on.
 */
internal fun SkiaConsole.leavePadSession(c: JSONObject) {
    val pad = state.now { padSession }?.takeIf { it.req.toString() == c.optJSONObject("req")?.toString() } ?: return
    pad.leave()
    resumeDiscovery()
}

private fun SkiaConsole.pushPadPhase(req: JSONObject, phase: Any?) {
    if (handle != 0L) NativeBridge.nativeConsolePush(handle, ConsolePush.PAD_SESSION, ConsoleJson.padSession(req, phase))
}

/**
 * Dials [pad]'s session, hands it to the app, whose own screen covers the console, and returns
 * once it is over. Answers why there was none, for the player; null for a session that ran, which
 * says its own end, and for a dial the player cancelled. A host that has to be paired again opens
 * its Pair screen under that answer.
 */
private suspend fun SkiaConsole.holdPadSession(app: Context, pad: ConsolePad, fp: String): String? {
    val kh = services.store.getByFp(fp) ?: return null
    val id = identity ?: return identities.blockedMessage()
    val spec = padSessionSpec(kh, id, state.now { settings }, presetStore.resolveFor(kh, null, null))
    pauseDiscovery()
    val watch = state.launch {
        showPendingCode()
        pushPadPhase(pad.req, "AwaitingApproval")
    }
    var dialed: HostServices.Dialed
    var redial = false
    while (true) {
        dialed = services.dial(spec, kh, kh.name, ticket = pad.ticket)
        val token = (dialed as? HostServices.Failed)?.token ?: break
        val again = ProfileRetry.afterRefusal(token, kh, ProfileChoice.Dial(spec.profile), redial, services.store) { h, p ->
            stillListed(id, h, p)
        }
        if (!again || pad.ticket.cancelled) break
        redial = true
    }
    watch.cancel()
    if (dialed is HostServices.Failed) {
        if (pad.ticket.cancelled) return null
        resumeDiscovery()
        hostsChanged() // [ProfileRetry] may have forgotten the host's saved profile
        if (dialed.token == PAIR_AGAIN) openPair(services.store.byId(kh.id) ?: kh)
        return dialed.said.ifEmpty { app.getString(ConnectErrors.connectMessage(dialed.token, requestAccess = false)) }
    }
    val session = (dialed as? HostServices.Connected)?.session ?: return null
    // With the console off the screen, nothing shows the session: it closes.
    val take = state.now { onConnected } ?: return null.also { SessionGate.close(session.handle) }
    pad.handle = session.handle
    take(session)
    val leave = session.settings.padSessionShortcuts().leaving()?.leaveLine()?.words(app.resources)
    pushPadPhase(pad.req, ConsoleJson.padLive(leave))
    snapshotFlow { SessionGate.owner.session?.handle }.first { it != session.handle }
    return null
}

/**
 * The dial of a pad session to [kh]: the host's bound [preset], and the profile the player has it
 * remember. The console asks for neither a profile nor a password here.
 */
internal fun padSessionSpec(kh: KnownHost, id: ClientIdentity, settings: Settings, preset: StreamPreset?): DialSpec =
    DialSpec(
        settings.effectiveFor(preset), id, kh.address, kh.port, kh.fpHex, launch = null,
        dialer = "console/controller", preset = preset, profile = consoleProfile(kh),
    ).asPadSession()
