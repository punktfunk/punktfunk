package io.unom.punktfunk

import androidx.annotation.StringRes
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.R

/** The [ConnectErrors] token of a host this device has to be paired with again, by the host's PIN. */
const val PAIR_AGAIN = "pair-again"

/**
 * Cause-specific user-facing messages for failed pair/connect attempts, keyed on the stable
 * machine token from [NativeBridge.nativeTakeLastError]. One vocabulary for both the PIN
 * ceremony and the request-access (delegated approval) path, so a dead network path is never
 * reported as "wrong PIN" and an operator denial is never reported as a timeout. Each function
 * returns a message id for the caller to word.
 */
object ConnectErrors {
    /** Message for a failed SPAKE2 PIN ceremony ([NativeBridge.nativePair] returned `""`). */
    @StringRes
    fun pairMessage(token: String): Int = when (token) {
        "crypto" -> R.string.pair_wrong_pin
        else -> shared(token) ?: transport(token)
    }

    /**
     * Message for a failed connect / request-access ([NativeBridge.nativeConnect] returned `0`).
     * [requestAccess] tunes the fallback wording for the delegated-approval path.
     */
    @StringRes
    fun connectMessage(token: String, requestAccess: Boolean): Int =
        shared(token) ?: when (token) {
            "crypto" -> R.string.dial_fingerprint_changed
            "timeout", "io", "" ->
                if (requestAccess) R.string.error_request_failed else transport(token)
            else -> R.string.android_error_connect_check_address
        }

    /**
     * Message for a join that didn't get in. A join has no PIN to pair with, so where another
     * connect pairs again it needs a new invite.
     */
    @StringRes
    fun joinMessage(token: String): Int = when (token) {
        "crypto", PAIR_AGAIN -> R.string.join_identity_changed
        "timeout" -> transport(token)
        // A friend has no web console to approve this device in.
        "approval-timeout" -> R.string.join_not_approved
        // Nothing here has an address to check or a local network to be on.
        else -> shared(token) ?: R.string.join_host_away
    }

    /**
     * Whether another join with the same invite, app and server can end differently. A host
     * remembers for the whole invite that it declined this device.
     */
    fun joinsAgain(token: String): Boolean = token !in setOf(
        "denied", "invite-ended", "invite-app-outdated", "invite-server-outdated",
        "wire-version", "host-needs-update", "access-expired", PAIR_AGAIN, "crypto",
    )

    /**
     * The host's typed rejection reasons, and why an invite led to no host — identical wording
     * across every punktfunk client.
     */
    @StringRes
    private fun shared(token: String): Int? = when (token) {
        "not-armed" -> R.string.reject_not_armed
        "bound-other" -> R.string.reject_bound_other
        "rate-limited" -> R.string.reject_rate_limited
        "identity-required" -> R.string.reject_identity_required
        "denied" -> R.string.reject_denied
        "approval-timeout" -> R.string.reject_approval_timeout
        "superseded" -> R.string.reject_superseded
        "wire-version" -> R.string.reject_wire_version
        "profile-unknown" -> R.string.reject_profile_unknown
        "no-seat" -> R.string.reject_no_seat
        "seat-occupied" -> R.string.reject_seat_occupied
        "seat-unavailable" -> R.string.reject_seat_unavailable
        // Where no prompt follows: a redial, or a host whose profiles didn't list.
        "profile-locked" -> R.string.reject_profile_locked
        PAIR_AGAIN -> R.string.reject_pair_again
        "host-needs-update" -> R.string.reject_host_needs_update
        "taken-over" -> R.string.reject_taken_over
        "busy" -> R.string.reject_busy
        "access-expired" -> R.string.reject_access_expired
        "launch-not-permitted" -> R.string.reject_launch_not_permitted
        // A host power action ended the session on purpose: it is not a crash.
        "host-power" -> R.string.reject_host_power
        // The host accepted the connection, then could not bring the stream up: not a network fault.
        "setup-failed" -> R.string.reject_setup_failed
        "invite-server-unreachable" -> R.string.join_server_unreachable
        "invite-gone" -> R.string.join_host_away
        "invite-ended" -> R.string.join_ended
        "invite-too-many-waiting" -> R.string.join_too_many_waiting
        "invite-app-outdated" -> R.string.join_app_outdated
        "invite-server-outdated" -> R.string.join_server_outdated
        "invite-no-path" -> R.string.join_no_path
        else -> null
    }

    /** Transport-level causes (nothing typed arrived from the host). */
    @StringRes
    private fun transport(token: String): Int = when (token) {
        "timeout" -> R.string.error_host_timeout
        "io" -> R.string.error_host_unreachable
        else -> R.string.pair_failed
    }
}
