// The client's persistent identity + the SPAKE2 PIN pairing ceremony — the trust
// bootstrap that precedes any pinned PunktfunkConnection.

import CryptoKit
import Foundation
import PunktfunkCore

/// This client's persistent self-signed identity. Generate ONCE with `generateIdentity()`,
/// store both PEMs (Keychain), present on every connect — the certificate's fingerprint is
/// how hosts recognize this client after pairing.
public struct ClientIdentity: Sendable {
    public let certPEM: String
    public let keyPEM: String
    public init(certPEM: String, keyPEM: String) {
        self.certPEM = certPEM
        self.keyPEM = keyPEM
    }

    /// SHA-256 of the certificate's DER: the fingerprint a host knows this device by.
    public var fingerprint: Data? {
        certificateDER.map { Data(SHA256.hash(data: $0)) }
    }

    /// The first CERTIFICATE block of `certPEM`, as DER bytes.
    private var certificateDER: Data? {
        guard let start = certPEM.range(of: "-----BEGIN CERTIFICATE-----"),
              let end = certPEM.range(
                of: "-----END CERTIFICATE-----", range: start.upperBound..<certPEM.endIndex)
        else { return nil }
        let b64 = certPEM[start.upperBound..<end.lowerBound]
            .components(separatedBy: .whitespacesAndNewlines).joined()
        return Data(base64Encoded: b64)
    }

    /// The code this device shows while it waits for approval, and the host's web console
    /// shows beside the request: the fingerprint's first 16 hex digits, upper case, in fours.
    public var deviceCode: String? {
        fingerprint.map { Self.deviceCode(of: $0) }
    }

    static func deviceCode(of fingerprint: Data) -> String {
        let hex = fingerprint.prefix(8).map { String(format: "%02X", $0) }
        return stride(from: 0, to: hex.count, by: 2)
            .map { hex[$0...].prefix(2).joined() }
            .joined(separator: " ")
    }
}

/// What a connect needs of the rollover to ML-DSA-87: this device's ML-DSA-87 identity, offered
/// on every connect, and the host's ML-DSA-87 pin once one is saved.
public struct PQTrust: Sendable {
    public let identity: ClientIdentity
    public let hostPin: PQPin?

    public init(identity: ClientIdentity, hostPin: PQPin? = nil) {
        self.identity = identity
        self.hostPin = hostPin
    }
}

/// Generate a fresh client identity (self-signed cert + key, PEM).
public func generateIdentity() throws -> ClientIdentity {
    try mint(punktfunk_generate_identity, capacity: 4096)
}

/// Generate this device's ML-DSA-87 identity, kept beside the P-256 one and offered with it on
/// every connect and pairing. The P-256 identity still names this device to a host.
public func generateIdentityMLDSA87() throws -> ClientIdentity {
    try mint(punktfunk_generate_identity_mldsa87, capacity: 16384)
}

/// One identity from `make`, into buffers of `capacity` bytes.
private func mint(
    _ make: (UnsafeMutablePointer<CChar>?, UInt, UnsafeMutablePointer<CChar>?, UInt) -> Int32,
    capacity: Int
) throws -> ClientIdentity {
    var cert = [CChar](repeating: 0, count: capacity)
    var key = [CChar](repeating: 0, count: capacity)
    let rc = make(&cert, UInt(cert.count), &key, UInt(key.count))
    guard rc == PUNKTFUNK_STATUS_OK.rawValue else {
        throw PunktfunkClientError.status(rc)
    }
    return ClientIdentity(certPEM: String(cString: cert), keyPEM: String(cString: key))
}

/// What pairing gave this device: the host's fingerprint, which names the host, and the host's
/// ML-DSA-87 pin when this device offered its own identity. Save both with the pairing.
public struct PairedHost: Sendable {
    public let fingerprint: Data
    public let pqPin: PQPin?
}

/// One pairing call with both identities, and what it gave. `pq` nil pairs on P-256 alone.
private func paired(
    identity: ClientIdentity, pq: ClientIdentity?,
    _ call: (UnsafePointer<PunktfunkPairIdentity>, UnsafeMutablePointer<UInt8>,
             UnsafeMutablePointer<UInt8>, UnsafeMutablePointer<UInt8>) -> Int32
) -> (status: Int32, host: PairedHost) {
    var observed = [UInt8](repeating: 0, count: 32)
    var state = UInt8(PUNKTFUNK_PQ_PIN_NONE)
    var pqPin = [UInt8](repeating: 0, count: 32)
    let rc = identity.certPEM.withCString { cert in
        identity.keyPEM.withCString { key in
            withOptionalCString(pq?.certPEM) { pqCert in
                withOptionalCString(pq?.keyPEM) { pqKey in
                    var both = PunktfunkPairIdentity(
                        cert_pem: cert, key_pem: key, pq_cert_pem: pqCert, pq_key_pem: pqKey)
                    return call(&both, &observed, &state, &pqPin)
                }
            }
        }
    }
    let pin = state == UInt8(PUNKTFUNK_PQ_PIN_NONE)
        ? nil
        : PQPin(sha256: Data(pqPin), confirmed: state == UInt8(PUNKTFUNK_PQ_PIN_CONFIRMED))
    return (rc, PairedHost(fingerprint: Data(observed), pqPin: pin))
}

/// What the host said with the call it just refused, read on the thread that made the call. The
/// wire caps it at 853 bytes with the separators. Nil when it said nothing.
func hostRefusalText() -> String? {
    var said = [CChar](repeating: 0, count: 1024)
    let rc = punktfunk_connect_refusal_message(&said, UInt(said.count))
    guard rc == PUNKTFUNK_STATUS_OK.rawValue else { return nil }
    return HostText.message(lines: String(cString: said))
}

/// Run the PIN pairing ceremony: the host displays a 4-digit PIN (its log/UI), the user
/// types it here. On success the host stores this client's identity and the returned
/// fingerprint is the host's now-VERIFIED identity — persist it and pass it as `pinSHA256`
/// to every later connect. `pq` is this device's ML-DSA-87 identity: the host moves this device
/// to it within the ceremony and answers with its own pin. Throws `.wrongPIN` when the proof is
/// rejected.
public func pair(
    host: String, port: UInt16 = 9777,
    identity: ClientIdentity, pq: ClientIdentity? = nil, pin: String, name: String,
    timeoutMs: UInt32 = 90_000
) throws -> PairedHost {
    // The C header types PunktfunkStatus as a bare int32 (C17, no enum import), so the ABI
    // functions return Int32 directly — compare against the enum constants' rawValue, the
    // same bridging the connection methods use (statusOK etc.).
    let (rc, result) = paired(identity: identity, pq: pq) { both, observed, state, pqPin in
        host.withCString { cs in
            pin.withCString { p in
                name.withCString { n in
                    punktfunk_pair_pq(cs, port, both, p, n, observed, state, pqPin, timeoutMs)
                }
            }
        }
    }
    switch rc {
    case PUNKTFUNK_STATUS_OK.rawValue: return result
    // Both mean the SPAKE2 proof did not verify. The host answers a bad PIN with the typed
    // REJECTED_SETUP_FAILED; CRYPTO is what an older one sent. Either way the user typed the
    // wrong number, and saying "status -29" instead of that is the whole difference between an
    // actionable message and a dead end.
    case PUNKTFUNK_STATUS_CRYPTO.rawValue,
         PUNKTFUNK_STATUS_REJECTED_SETUP_FAILED.rawValue:
        throw PunktfunkClientError.wrongPIN
    default:
        // A typed host rejection (pairing not armed / rate-limited / armed for another
        // device) carries its own reason — never report it as a bad PIN or dead network.
        if let rejection = HostRejection(status: rc) {
            throw PunktfunkClientError.rejected(rejection, said: hostRefusalText())
        }
        throw PunktfunkClientError.status(rc)
    }
}

/// Request access without a PIN: blocks until the host's operator approves this device (or
/// refuses it), then returns the host's fingerprint to persist as paired. Never streams.
/// `pinSHA256` is the fingerprint the host must show: its advert's, or a link's. A host with
/// none pairs by PIN. `pq` is this device's ML-DSA-87 identity: a host that grants the request
/// moves this device to it and answers with its own pin. A refusal throws `.rejected`; an
/// unreachable host or a mismatched fingerprint throws `.connectFailed`.
public func requestAccess(
    host: String, port: UInt16 = 9777,
    identity: ClientIdentity, pq: ClientIdentity? = nil, pinSHA256: Data, name: String,
    timeoutMs: UInt32 = 185_000
) throws -> PairedHost {
    guard pinSHA256.count == 32 else { throw PunktfunkClientError.invalidPin }
    let pin = [UInt8](pinSHA256)
    let (rc, result) = paired(identity: identity, pq: pq) { both, observed, state, pqPin in
        host.withCString { cs in
            name.withCString { n in
                punktfunk_request_access_pq(
                    cs, port, both, pin, n, observed, state, pqPin, timeoutMs)
            }
        }
    }
    if rc == PUNKTFUNK_STATUS_OK.rawValue { return result }
    if let rejection = HostRejection(status: rc) {
        throw PunktfunkClientError.rejected(rejection, said: hostRefusalText())
    }
    throw PunktfunkClientError.connectFailed
}
