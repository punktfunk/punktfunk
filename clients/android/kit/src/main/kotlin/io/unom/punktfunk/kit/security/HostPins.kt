package io.unom.punktfunk.kit.security

/**
 * What this device holds of a host's identity (CONTEXT.md, Identity): its [name], the SHA-256 of
 * its first certificate, and the host's ML-DSA-87 pin [pq] once a connect learned it, both 64
 * hex. [pqConfirmed]: a connect ran on [pq], and the host is dialed on nothing else.
 */
data class HostPins(val name: String, val pq: String = "", val pqConfirmed: Boolean = false)

/**
 * The certificates a management call goes out with, and the pin it holds the host to. Mirrors
 * `pf_client_core::trust::mgmt_certs`: this device's ML-DSA-87 identity and the host's ML-DSA-87
 * pin once one is saved, confirmed or not, else the P-256 identity and the name. The host admits
 * no P-256 certificate from the moment it saw the ML-DSA-87 one.
 */
data class MgmtCerts(val certPem: String, val keyPem: String, val pinHex: String)

/** The certificates a management call to the host holding [pins] goes out with. */
fun ClientIdentity.mgmtCerts(pins: HostPins): MgmtCerts =
    if (pins.pq.isNotEmpty() && pqCertPem.isNotEmpty() && pqKeyPem.isNotEmpty()) {
        MgmtCerts(pqCertPem, pqKeyPem, pins.pq)
    } else {
        MgmtCerts(certPem, privateKeyPem, pins.name)
    }

/**
 * Whether two fingerprints name one host, without regard to case. Null when a side has none:
 * then they decide nothing, and only the address may. The rule of pf-client-core's `same_pin`.
 */
internal fun samePin(a: String?, b: String?): Boolean? =
    if (a.isNullOrEmpty() || b.isNullOrEmpty()) null else a.equals(b, ignoreCase = true)

/** The ML-DSA-87 pin a connect learned, 64 hex, and whether that connect ran on it. */
data class LearnedPin(val hex: String, val confirmed: Boolean)

/**
 * What a pairing gave: the host's fingerprint [fp], 64 hex, and its ML-DSA-87 pin [pq] when the
 * host answered this device's offer. Save both with the pairing.
 */
data class PairedHost(val fp: String, val pq: LearnedPin? = null)

/**
 * [io.unom.punktfunk.kit.NativeBridge.nativePair]'s answer: the fingerprint, then ` 1 ` or ` 2 `
 * and the pin when the host gave one. Null for `""`, a failed pairing. A pin of any other shape
 * is dropped, and the next connect offers again.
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
