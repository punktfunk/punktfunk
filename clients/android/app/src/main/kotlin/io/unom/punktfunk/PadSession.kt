package io.unom.punktfunk

import android.content.Context
import android.view.KeyEvent
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.Say
import io.unom.punktfunk.kit.Shortcuts
import io.unom.punktfunk.kit.SlotId
import io.unom.punktfunk.kit.say
import io.unom.punktfunk.kit.security.KnownHostStore

/** `EXT_DELIVERY_PAD_ONLY`: a pad session. The host takes this device's controllers and streams nothing. */
const val DELIVERY_PAD_ONLY = 4

/** Whether this dials a pad session. */
val DialSpec.padOnly: Boolean get() = deliveryFlags and DELIVERY_PAD_ONLY != 0

/**
 * This dial as a pad session: the device is a controller for the host, with no picture and no
 * sound. Any shell starts one with [HostServices.dial] on this spec and [SessionOwner.open] on
 * the session it returns. [App] then shows [PadSessionScreen] until the session ends.
 *
 * It starts no game. [Settings.gamepadForwarding] is on whatever the player set: turned off, it
 * keeps out of a stream the controllers that reach the host another way, and a pad session
 * without controllers is nothing.
 */
fun DialSpec.asPadSession(): DialSpec = copy(
    settings = settings.copy(gamepadForwarding = true),
    launch = null,
    overrides = null,
    deliveryFlags = DELIVERY_PAD_ONLY,
)

private val LEAVE = Shortcuts.Action.Slot(SlotId.EndStream)

/** What a controller's shortcut can still do with no picture: leave, or press a button of its own pad. */
private val PAD_ACTIONS = setOf(LEAVE, Shortcuts.Action.Slot(SlotId.Guide), Shortcuts.Action.Slot(SlotId.Qam))

/**
 * The player's controller shortcuts that act in a pad session ([PAD_ACTIONS]). The presses of the
 * others reach the game. When no controller shortcut of the player's leaves, these are the
 * default ones: whoever holds a controller can leave with it.
 */
internal fun Settings.padSessionShortcuts(): List<Shortcuts.Binding> {
    fun acting(s: Settings) = s.shortcutBindings().bindings
        .filter { it.trigger.device == Shortcuts.Device.PAD && it.action in PAD_ACTIONS }
    return acting(this).takeIf { all -> all.any { it.action == LEAVE } } ?: acting(copy(shortcuts = ""))
}

/**
 * Whether a pad session's screen never sees a key that no wire pad took: a gamepad button, or any
 * key of a [steamPad] no capture claimed, which types. Meant for the game, it could press
 * Disconnect. A remote's and a keyboard's own keys reach the screen.
 */
internal fun strayPadKey(keyCode: Int, steamPad: Boolean): Boolean = steamPad || KeyEvent.isGamepadButton(keyCode)

/**
 * The line under a pad session's headline: why no input arrives, else how a controller leaves
 * ([leave], from [padSessionShortcuts]). [allowed] is the host's grant for controllers.
 */
internal fun padSessionStatus(allowed: Boolean, connected: Boolean, arming: Boolean, leave: Shortcuts.Trigger?): Say? =
    when {
        !allowed -> say(R.string.close_pad_not_allowed)
        !connected -> say(R.string.ring_no_controller)
        arming -> say(R.string.notice_exit_arming)
        else -> leave?.leaveLine()
    }

/** How this shortcut leaves a session, in one line. */
internal fun Shortcuts.Trigger.leaveLine(): Say = say(if (hold) R.string.notice_exit_hold else R.string.notice_exit_keys, chord())

/** The shortcut that leaves, of [padSessionShortcuts]. */
internal fun List<Shortcuts.Binding>.leaving(): Shortcuts.Trigger? = firstOrNull { it.action == LEAVE }?.trigger

/** Why nothing else can start now: a stream runs, or in a pad session ([padOnly]) this device is [hostId]'s controller. */
internal fun sessionRunningLine(context: Context, hostId: String?, padOnly: Boolean): String {
    val host = hostId?.takeIf { padOnly }?.let { KnownHostStore(context).byId(it) }
    return if (host != null) {
        context.getString(R.string.controller_connected, host.name)
    } else {
        context.getString(R.string.link_session_running)
    }
}
