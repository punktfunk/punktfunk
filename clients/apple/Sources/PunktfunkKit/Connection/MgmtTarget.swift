// Where a management API call goes and as whom. Every call needs the same things — this
// device's identity and the host's pinned fingerprint — so `MgmtTarget.make` checks them once
// and names what is missing in one sentence the caller can show.

import Foundation
import PunktfunkShared

/// A paired host's management API, reached as this device.
public struct MgmtTarget: Sendable {
    public let address: String
    public let port: UInt16
    /// SHA-256 of the certificate the host must show; the transport refuses any other. The saved
    /// ML-DSA-87 pin, else `name`, which only a host that has not moved to ML-DSA-87 proves.
    public let pin: Data
    /// The host's name: what keys everything this device keeps about it, art included.
    let name: Data
    /// The names a host may list this device under, its own two fingerprints: the P-256 one,
    /// which a device paired before 1.0.0 has, then the ML-DSA-87 one.
    let devices: [Data]
    /// The stream port, where a host answers management without TCP. 0: not known.
    let streamPort: UInt16
    /// This device's ML-DSA-87 identity, which the call is made as.
    let certPEM: String
    let keyPEM: String

    /// The target for `host` as `pqIdentity`; `identity` is this device's P-256 one, for its
    /// name. `port` overrides the saved management port; nil or 0 keeps it. An unpaired host
    /// fails here rather than at the transport, so every caller gets the same remedy, and so
    /// does one joined through an invite: a join opens a path for the stream alone.
    public static func make(
        host: StoredHost, port: UInt16? = nil, identity: ClientIdentity?,
        pqIdentity: ClientIdentity?
    ) -> Result<MgmtTarget, MgmtTargetMissing> {
        guard let pqIdentity else { return .failure(.identity) }
        guard host.hasLibrary, let pins = [host].pins(for: host) else {
            return .failure(.pairing(host.displayName))
        }
        guard let own = pqIdentity.fingerprint else { return .failure(.keychain) }
        let mgmt = port.flatMap { $0 > 0 ? $0 : nil } ?? host.effectiveMgmtPort
        return .success(MgmtTarget(
            address: host.address, port: mgmt, pin: pins.pq?.sha256 ?? pins.name, name: pins.name,
            devices: [identity?.fingerprint, own].compactMap { $0 }, streamPort: host.port,
            certPEM: pqIdentity.certPEM, keyPEM: pqIdentity.keyPEM))
    }
}

public extension Result where Success == MgmtTarget, Failure == MgmtTargetMissing {
    /// The target, or nil once `say` has the sentence naming what is missing.
    func target(orSay say: (String) -> Void) -> MgmtTarget? {
        switch self {
        case .success(let target): return target
        case .failure(let missing):
            say(missing.sentence)
            return nil
        }
    }
}

/// Why there is no `MgmtTarget`, as the one sentence to show for it.
public enum MgmtTargetMissing: Error, Equatable, Sendable {
    /// No client identity yet; the first connect mints it.
    case identity
    /// The host (named) has no pinned fingerprint, so nothing it presents can be verified.
    case pairing(String)
    /// The Keychain handed back an identity whose certificate does not read.
    case keychain

    public var sentence: String {
        switch self {
        case .identity:
            return String(localized: L10n.appleTrustNoIdentity)
        case .pairing(let name):
            return L10n.appleTrustNotPairedWith(host: name)
        case .keychain:
            return String(localized: L10n.appleTrustKeychainReadFailed)
        }
    }
}
