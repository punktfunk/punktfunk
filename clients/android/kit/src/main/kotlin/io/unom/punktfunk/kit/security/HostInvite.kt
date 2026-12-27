package io.unom.punktfunk.kit.security

import org.json.JSONObject

/** The invite server Punktfunk runs, as an invite link names it. */
private const val PUNKTFUNK_INVITE_SERVER = "invite.punktfunk.unom.io"

/**
 * What one join needs: the invite [server], `host[:port]`, the [code] of the invite's link, and
 * [pq], the SHA-256 of the host's ML-DSA-87 certificate, the only one a join dials. [rejoin] is
 * the token the host gave out at the last join, 32 hex, empty before the first.
 *
 * [code] and [rejoin] let their holder knock at the host, so [toString] leaves them out and no
 * log line may name them. A saved host keeps them in [InviteSecrets] and the rest in [SavedInvite].
 */
data class HostInvite(val server: String, val code: String, val pq: String, val rejoin: String = "") {
    /** The [KnownHost.fpHex] of the record this invite's join makes ([JOINED_KEY]). */
    val key: String get() = JOINED_KEY + pq

    override fun toString() = "HostInvite(server=$server)"
}

/**
 * The invite a saved host is joined through, without its secrets. [ended]: the last join found
 * that it has ended, and only a new one gets there. Mirrors the open half of the Rust `HostInvite`.
 */
data class SavedInvite(val server: String, val pq: String, val ended: Boolean = false)

/**
 * Starts the [KnownHost.fpHex] of a host this device has only ever joined. A join proves the
 * ML-DSA-87 key and no P-256 one, so the record holds no P-256 pin. With this in front its key is
 * no hex, so it equals no certificate's fingerprint. The Rust store writes the same key.
 */
const val JOINED_KEY = "pq:"

/** The characters of an invite's code. */
const val INVITE_CODE_LEN = 32

/** Whether [server], as an invite names it, is the one Punktfunk runs. */
fun isPunktfunkInviteServer(server: String): Boolean =
    server.removeSuffix(":9770").equals(PUNKTFUNK_INVITE_SERVER, ignoreCase = true)

/** One text kept where nothing but this app on this device can read it. */
interface SecretText {
    /** The text as last written, empty before that. Throws when it is there and can't be read. */
    fun read(): String
    fun write(text: String)
}

/**
 * The codes and rejoin tokens of the saved invites, by [KnownHost.id], over [text]. On a device
 * that is a file of [IdentityStore]'s, which no backup and no transfer to another phone takes
 * along: an approval is for one device. Each call reads or writes the Android Keystore, so only a
 * join, an ended invite and a removed host come here, and a list of hosts never does.
 */
class InviteSecrets(private val text: SecretText) {
    data class Secret(val code: String, val rejoin: String) {
        override fun toString() = "Secret"
    }

    /** Every saved secret. Throws when they can't be read. */
    fun all(): Map<String, Secret> = synchronized(LOCK) {
        val kept = text.read().ifEmpty { return emptyMap() }.let(::JSONObject)
        kept.keys().asSequence().associateWith { id ->
            kept.getJSONObject(id).let { Secret(it.getString("code"), it.getString("rejoin")) }
        }
    }

    /**
     * Keeps [secret] for the host [id]; null drops what is kept for it. A text that can't be read
     * is replaced: its invites are lost already, and keeping it would lose every later one.
     */
    fun put(id: String, secret: Secret?) = synchronized(LOCK) {
        val kept = runCatching { all() }.getOrDefault(emptyMap())
        val next = if (secret == null) kept - id else kept + (id to secret)
        val json = JSONObject()
        for ((host, s) in next) json.put(host, JSONObject().put("code", s.code).put("rejoin", s.rejoin))
        text.write(json.toString())
    }

    private companion object {
        /** Both shells hold a store of their own over the one file. */
        val LOCK = Any()
    }
}
