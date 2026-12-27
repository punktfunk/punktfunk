// Where a management API call goes and as whom. Every call needs the same things — this
// device's identity and the host's pinned fingerprint — so `MgmtTarget.make` checks them once
// and names what is missing in one sentence the caller can show.

import Foundation
import PunktfunkShared

/// A paired host's management API, reached as this device.
public struct MgmtTarget: Sendable {
    public let address: String
    public let port: UInt16
    /// SHA-256 of the certificate the host must show; the transport refuses any other. The
    /// host's name until a connect confirmed its ML-DSA-87 pin, that pin from then on.
    public let pin: Data
    /// The host's name: what keys everything this device keeps about it, art included.
    let name: Data
    /// This device's name, the fingerprint of its P-256 certificate, whichever identity signs.
    let device: Data
    /// The stream port, where a host answers management without TCP. 0: not known.
    let streamPort: UInt16
    /// The identity the call is made as, for core's TLS: this device's ML-DSA-87 identity once
    /// the host's ML-DSA-87 pin is saved, else its P-256 one.
    let certPEM: String
    let keyPEM: String

    /// The target for `host` as `identity`, or as `pqIdentity` once `host`'s ML-DSA-87 pin is
    /// saved, confirmed or not: the host admits no P-256 certificate from the moment it saw the
    /// ML-DSA-87 one, which can be before this device heard so. `port` overrides the saved
    /// management port; nil or 0 keeps it. An unpaired host fails here rather than at the
    /// transport, so every caller gets the same remedy, and so does one joined through an
    /// invite: a join opens a path for the stream alone.
    public static func make(
        host: StoredHost, port: UInt16? = nil, identity: ClientIdentity?,
        pqIdentity: ClientIdentity? = nil
    ) -> Result<MgmtTarget, MgmtTargetMissing> {
        guard let identity else { return .failure(.identity) }
        guard host.hasLibrary, let name = host.pinnedSHA256 else { return .failure(.pairing(host.displayName)) }
        guard let device = identity.fingerprint else { return .failure(.keychain) }
        var (signer, pin) = (identity, name)
        if let held = host.pqPin, held.sha256.count == 32, let pqIdentity {
            (signer, pin) = (pqIdentity, held.sha256)
        }
        let mgmt = port.flatMap { $0 > 0 ? $0 : nil } ?? host.effectiveMgmtPort
        return .success(MgmtTarget(
            address: host.address, port: mgmt, pin: pin, name: name, device: device,
            streamPort: host.port, certPEM: signer.certPEM, keyPEM: signer.keyPEM))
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
