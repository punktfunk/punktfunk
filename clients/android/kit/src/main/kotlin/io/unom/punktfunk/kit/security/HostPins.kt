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
 * pin once a connect confirmed it, else the P-256 identity and the name.
 */
data class MgmtCerts(val certPem: String, val keyPem: String, val pinHex: String)

/** The certificates a management call to the host holding [pins] goes out with. */
fun ClientIdentity.mgmtCerts(pins: HostPins): MgmtCerts =
    if (pins.pqConfirmed && pins.pq.isNotEmpty() && pqCertPem.isNotEmpty() && pqKeyPem.isNotEmpty()) {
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
 * [io.unom.punktfunk.kit.NativeBridge.nativePqPin]'s answer: a state byte, `1` pending or `2`
 * confirmed, then the 32-byte pin. Null for no answer or any other shape.
 */
fun parsePqPin(reply: ByteArray?): LearnedPin? {
    if (reply == null || reply.size != 33 || reply[0].toInt() !in 1..2) return null
    val hex = reply.drop(1).joinToString("") { "%02x".format(it) }
    return LearnedPin(hex, confirmed = reply[0].toInt() == 2)
}
