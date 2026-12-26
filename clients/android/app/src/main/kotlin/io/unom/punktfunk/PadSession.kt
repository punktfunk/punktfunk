package io.unom.punktfunk

/** `EXT_DELIVERY_PAD_ONLY`: a pad session. The host takes this device's controllers and streams nothing. */
const val DELIVERY_PAD_ONLY = 4

/** Whether this dials a pad session. */
val DialSpec.padOnly: Boolean get() = deliveryFlags and DELIVERY_PAD_ONLY != 0

/**
 * This dial as a pad session: the device is a controller for the host, with no picture and no
 * sound. Any shell starts one with [HostServices.dial] on this spec and [SessionOwner.open] on
 * the session it returns ([io.unom.punktfunk.models.ActiveSession.padOnly]).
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
