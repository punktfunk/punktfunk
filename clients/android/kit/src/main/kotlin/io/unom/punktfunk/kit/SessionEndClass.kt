package io.unom.punktfunk.kit

/**
 * What a session's end means to the player: the core's `PunktfunkEndClass`, read with
 * [NativeBridge.nativeEndClass]. The core reads the end reason and the typed close together, the
 * typed close first. [UNKNOWN] through [HOST_ENDED] are clean ends.
 *
 * Ordinals are the JNI bytes (`clients/shared/session-end-vectors.json`): append only.
 */
enum class SessionEndClass {
    /** Not ended, or the close raced the read. Also the value for a byte this build doesn't know. */
    UNKNOWN,

    /** This client closed it: the player left the stream. */
    LOCAL,

    /** The host's launched game exited. A launch from a library goes back to that library. */
    GAME_EXITED,

    /** The host ended the session. */
    HOST_ENDED,

    /** The host closed with a failure it did not name. */
    HOST_ERROR,

    /** The link died: the only class that redials, on a [RedialBudget]. */
    LOST,

    /** This device's access to the host ran out. */
    ACCESS_EXPIRED,

    /** The host named another reason ([NativeBridge.nativeEndReject]), maybe in its own sentence. */
    REJECTED;

    companion object {
        fun fromNative(v: Int): SessionEndClass = entries.getOrNull(v) ?: UNKNOWN
    }
}

/**
 * The core's redial budget for one chain of redials: the wait before dialing a lost session's
 * host again. A redial that connects carries it on; a dial the player starts takes a new one.
 * After [close] it reads as spent.
 */
class RedialBudget : AutoCloseable {
    private val key = NativeBridge.nativeRedialNew()

    /** Milliseconds before the next dial; null once the budget is spent: the connection is lost. */
    fun nextMs(): Long? = NativeBridge.nativeRedialNextMs(key).takeIf { it >= 0 }

    /** A redial connected and its stream is up. A minute of streaming fills the budget again. */
    fun streamed() = NativeBridge.nativeRedialStreamed(key)

    override fun close() = NativeBridge.nativeRedialFree(key)
}
