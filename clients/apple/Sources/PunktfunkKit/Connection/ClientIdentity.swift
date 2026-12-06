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
/// every connect. Pairing and names stay on the P-256 identity.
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

/// Run the PIN pairing ceremony: the host displays a 4-digit PIN (its log/UI), the user
/// types it here. On success the host stores this client's identity and the returned
/// fingerprint is the host's now-VERIFIED identity — persist it and pass it as `pinSHA256`
/// to every later connect. Throws `.wrongPIN` when the proof is rejected.
public func pair(
    host: String, port: UInt16 = 9777,
    identity: ClientIdentity, pin: String, name: String,
    timeoutMs: UInt32 = 90_000
) throws -> Data {
    var observed = [UInt8](repeating: 0, count: 32)
    // The C header types PunktfunkStatus as a bare int32 (C17, no enum import), so the ABI
    // functions return Int32 directly — compare against the enum constants' rawValue, the
    // same bridging the connection methods use (statusOK etc.).
    let rc = host.withCString { cs in
        identity.certPEM.withCString { cert in
            identity.keyPEM.withCString { key in
                pin.withCString { p in
                    name.withCString { n in
                        punktfunk_pair(cs, port, cert, key, p, n, &observed, timeoutMs)
                    }
                }
            }
        }
    }
    switch rc {
    case PUNKTFUNK_STATUS_OK.rawValue: return Data(observed)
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
            throw PunktfunkClientError.rejected(rejection)
        }
        throw PunktfunkClientError.status(rc)
    }
}

/// Request access without a PIN: blocks until the host's operator approves this device (or
/// refuses it), then returns the host's fingerprint to persist as paired. Never streams.
/// `pinSHA256` is the fingerprint the host must show: its advert's, or a link's. A host with
/// none pairs by PIN. A refusal throws `.rejected`; an unreachable host or a mismatched
/// fingerprint throws `.connectFailed`.
public func requestAccess(
    host: String, port: UInt16 = 9777,
    identity: ClientIdentity, pinSHA256: Data, name: String,
    timeoutMs: UInt32 = 185_000
) throws -> Data {
    guard pinSHA256.count == 32 else { throw PunktfunkClientError.invalidPin }
    var observed = [UInt8](repeating: 0, count: 32)
    let pin = [UInt8](pinSHA256)
    let rc = host.withCString { cs in
        identity.certPEM.withCString { cert in
            identity.keyPEM.withCString { key in
                name.withCString { n in
                    punktfunk_request_access(cs, port, cert, key, pin, n, &observed, timeoutMs)
                }
            }
        }
    }
    if rc == PUNKTFUNK_STATUS_OK.rawValue { return Data(observed) }
    if let rejection = HostRejection(status: rc) {
        throw PunktfunkClientError.rejected(rejection)
    }
    throw PunktfunkClientError.connectFailed
}
