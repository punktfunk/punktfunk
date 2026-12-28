package io.unom.punktfunk.kit.security

/**
 * What this device holds of a host's identity (CONTEXT.md, Identity): its [name], the SHA-256 of
 * its first certificate, and the host's ML-DSA-87 pin [pq], both 64 hex. Without [pq] the host
 * has to be paired again. [pqConfirmed]: a connect ran on [pq].
 */
data class HostPins(val name: String, val pq: String = "", val pqConfirmed: Boolean = false) {
    /**
     * The fingerprint of the certificate a connection holds the host to. A screen that shows a
     * fingerprint to compare with the host's own shows this one: anyone can advertise a [name].
     */
    val heldTo: String get() = pq.ifEmpty { name }
}

/**
 * The certificate a management call goes out with, and the pin it holds the host to.
 * [pqPinned]: that pin is the host's ML-DSA-87 one.
 */
data class MgmtCerts(val certPem: String, val keyPem: String, val pinHex: String, val pqPinned: Boolean)

/**
 * This device's ML-DSA-87 identity, the only one it shows a host, and what the host holding
 * [pins] must show: its ML-DSA-87 pin, else its name. A name matches no ML-DSA-87 certificate,
 * so a call to a host that has one then ends as "pair again" ([pqPinned][MgmtCerts.pqPinned]).
 */
fun ClientIdentity.mgmtCerts(pins: HostPins): MgmtCerts =
    MgmtCerts(pqCertPem, pqKeyPem, pins.heldTo, pqPinned = pins.pq.isNotEmpty())

/**
 * Whether two fingerprints name one host, without regard to case. Null when a side has none:
 * then they decide nothing, and only the address may. The rule of pf-client-core's `same_pin`.
 */
internal fun samePin(a: String?, b: String?): Boolean? =
    if (a.isNullOrEmpty() || b.isNullOrEmpty()) null else a.equals(b, ignoreCase = true)

/** The host's ML-DSA-87 pin as a connect or a pairing gave it, 64 hex, and whether that ran on it. */
data class LearnedPin(val hex: String, val confirmed: Boolean)

/** What a pairing gave: the host's fingerprint [fp], 64 hex, and its ML-DSA-87 pin [pq]. Save both. */
data class PairedHost(val fp: String, val pq: LearnedPin? = null)

/**
 * [io.unom.punktfunk.kit.NativeBridge.nativePair]'s answer: the fingerprint, then ` 1 ` or ` 2 `
 * and the pin when the host gave one. Null for `""`, a failed pairing. A pin of any other shape
 * is dropped, and the next connect then asks for a new pairing.
 */
fun parsePaired(reply: String): PairedHost? {
    val parts = reply.split(' ')
    val fp = parts[0].ifEmpty { return null }
    val state = parts.getOrNull(1)?.toIntOrNull()
    val pin = parts.getOrNull(2)?.takeIf { it.length == 64 && state in 1..2 }
    return PairedHost(fp, pin?.let { LearnedPin(it, confirmed = state == 2) })
}

/**
 * [io.unom.punktfunk.kit.NativeBridge.nativePqPin]'s answer: a state byte, `1` pending or `2`
 * confirmed, then the 32-byte pin. Null for no answer or any other shape.
 */
fun parsePqPin(reply: ByteArray?): LearnedPin? {
    if (reply == null || reply.size != 33 || reply[0].toInt() !in 1..2) return null
    val hex = reply.drop(1).joinToString("") { "%02x".format(it) }
    return LearnedPin(hex, confirmed = reply[0].toInt() == 2)
}
