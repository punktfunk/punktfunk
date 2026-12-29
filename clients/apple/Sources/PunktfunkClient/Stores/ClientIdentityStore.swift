// This client's persistent punktfunk/1 identities: a self-signed certificate + key (PEM) each,
// P-256 and ML-DSA-87, generated once and stored in the data-protection Keychain,
// this-device-only (with a legacy file-keychain fallback for unsigned builds — see
// `query(dataProtection:)`). Hosts are shown the ML-DSA-87 certificate alone; the P-256 one's
// fingerprint is the name under which a host lists a device paired before 1.0.0. Losing a key
// un-pairs this device, so neither is regenerated once stored (and neither leaves this device:
// see `add`). That invariant drives the error handling below: a Keychain that *refuses access*
// (locked, ACL denied) is an error, not a first run — minting a replacement would silently
// shadow the durable identity and break every existing pairing.

import Foundation
import PunktfunkKit
import Security

final class ClientIdentityStore: @unchecked Sendable {
    /// The P-256 identity, for its fingerprint: a name a host may list this device under.
    static let shared = ClientIdentityStore(account: "client-identity", mint: generateIdentity)
    /// The ML-DSA-87 identity, the one hosts are shown: an item of its own beside the P-256 one.
    static let postQuantum = ClientIdentityStore(
        account: "client-identity-mldsa87", mint: generateIdentityMLDSA87)

    private let account: String
    private let mint: () throws -> ClientIdentity

    private init(account: String, mint: @escaping () throws -> ClientIdentity) {
        self.account = account
        self.mint = mint
    }

    enum IdentityError: Error {
        /// The Keychain refused access (locked, ACL denied, …) — an identity may exist.
        case keychain(OSStatus)
        /// The identity lives only in memory (Keychain write failed); good enough to
        /// present on a connect, not good enough to pair against.
        case notPersisted
    }

    private let lock = NSLock()
    private var cached: (identity: ClientIdentity, persisted: Bool)?

    /// The stored identity, generating + persisting it on first run.
    /// `persisted == false` means the Keychain write failed and it lives only in memory —
    /// fine for a session, see `loadForPairing()` for the strict variant. Blocking
    /// (Keychain + key generation) — call off the main actor.
    func load() throws -> (identity: ClientIdentity, persisted: Bool) {
        lock.lock()
        defer { lock.unlock() }
        if let cached { return cached }

        switch copyStored() {
        case .found(let identity):
            let hit = (identity, true)
            cached = hit
            return hit
        case .absent:
            break // genuine first run — mint below
        case .corrupt:
            // Our own item, undecodable: the pairings it backed are unusable either
            // way, so deliberately self-heal by replacing it (both keychains, best-effort).
            SecItemDelete(query(dataProtection: true) as CFDictionary)
            SecItemDelete(query(dataProtection: false) as CFDictionary)
        case .denied(let status):
            throw IdentityError.keychain(status)
        }

        let fresh = try mint()
        let entry: (ClientIdentity, Bool)
        switch add(fresh) {
        case errSecSuccess:
            entry = (fresh, true)
        case errSecDuplicateItem:
            // Lost a first-run race with another instance — the stored identity is the
            // durable one, never overwrite it.
            if case .found(let identity) = copyStored() {
                entry = (identity, true)
            } else {
                entry = (fresh, false)
            }
        default:
            entry = (fresh, false)
        }
        cached = entry
        return entry
    }

    /// Pairing variant: the host is about to durably trust this identity, so it must be
    /// durable on our side too — a memory-only identity would evaporate on relaunch and
    /// strand the pairing.
    func loadForPairing() throws -> ClientIdentity {
        let (identity, persisted) = try load()
        guard persisted else { throw IdentityError.notPersisted }
        return identity
    }

    private struct Stored: Codable {
        var certPEM: String
        var keyPEM: String
    }

    private enum ReadResult {
        case found(ClientIdentity)
        case absent
        case corrupt
        case denied(OSStatus)
    }

    /// Item coordinates. We prefer the DATA-PROTECTION keychain: with the app's
    /// `keychain-access-groups` entitlement, items there are gated by the app's identity
    /// (team + bundle id) instead of a per-binary ACL — so a SIGNED build reads them across
    /// rebuilds with NO Keychain prompt (a per-binary ACL re-prompts on every resign, which
    /// is why an ad-hoc-signed app asked every launch). An ad-hoc / unsigned build (e.g.
    /// `swift run`) has no such entitlement — `SecItem*` returns `errSecMissingEntitlement`
    /// there, and we fall back to the legacy file keychain (still works, with the old prompt).
    static func query(account: String, dataProtection: Bool) -> [String: Any] {
        var q: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "io.unom.punktfunk",
            kSecAttrAccount as String: account,
        ]
        if dataProtection { q[kSecUseDataProtectionKeychain as String] = true }
        return q
    }

    private func query(dataProtection: Bool) -> [String: Any] {
        Self.query(account: account, dataProtection: dataProtection)
    }

    private func copyStored() -> ReadResult {
        let result = read(dataProtection: true)
        // No entitlement (ad-hoc / unsigned build): the data-protection keychain is
        // unavailable — read the legacy file keychain instead.
        if case .denied(errSecMissingEntitlement) = result {
            return read(dataProtection: false)
        }
        // An item added before the this-device-only switch keeps the accessibility class it was
        // added with — it would keep riding backups forever, because the identity is never
        // regenerated. Re-stamp it on the way past (best-effort: a refusal just leaves the old
        // class, and the identity still reads).
        if case .found = result {
            SecItemUpdate(
                query(dataProtection: true) as CFDictionary,
                [kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly]
                    as CFDictionary)
        }
        return result
    }

    private func read(dataProtection: Bool) -> ReadResult {
        var lookup = query(dataProtection: dataProtection)
        lookup[kSecReturnData as String] = true
        var out: CFTypeRef?
        switch SecItemCopyMatching(lookup as CFDictionary, &out) {
        case errSecSuccess:
            guard let data = out as? Data,
                  let stored = try? JSONDecoder().decode(Stored.self, from: data)
            else { return .corrupt }
            return .found(ClientIdentity(certPEM: stored.certPEM, keyPEM: stored.keyPEM))
        case errSecItemNotFound:
            return .absent
        case let status:
            return .denied(status)
        }
    }

    private func add(_ identity: ClientIdentity) -> OSStatus {
        guard let data = try? JSONEncoder().encode(
            Stored(certPEM: identity.certPEM, keyPEM: identity.keyPEM))
        else { return errSecParam }
        var add = query(dataProtection: true)
        add[kSecValueData as String] = data
        // After-first-unlock so a background reconnect can still read it, THIS DEVICE ONLY so it
        // never rides an encrypted backup or a device migration: this key is the whole credential
        // a host pairs with, and a restored backup would silently re-pair the restoring device
        // with every host. The access-group entitlement (not a per-binary ACL) gates it, so it
        // still survives rebuilds prompt-free.
        add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(add as CFDictionary, nil)
        guard status == errSecMissingEntitlement else { return status }
        // Ad-hoc / unsigned build: persist to the legacy file keychain instead.
        var legacy = query(dataProtection: false)
        legacy[kSecValueData as String] = data
        return SecItemAdd(legacy as CFDictionary, nil)
    }
}

/// What one dial of a host runs on. Making one is blocking Keychain work on the first load.
struct HostDial: Sendable {
    /// The host's name; nil for a host only joined, and for the demo host.
    let pin: Data?
    /// This device's P-256 identity: core tells its fingerprint, and no host is shown it.
    let identity: ClientIdentity?
    /// This device's ML-DSA-87 identity and the certificate the host must show.
    let pq: PQTrust

    /// The pins are `[StoredHost].pins(for:stated:)` over the records as saved now, or for a join
    /// the pin its link or its record has. The demo host is this app itself, so it is dialed on no
    /// pin. Throws when the Keychain gives no ML-DSA-87 identity. A join throws for one it did not
    /// keep either: the host would let in a device that is gone at exit.
    init(_ host: StoredHost, stated: HostPins? = nil) throws {
        guard let own = try? ClientIdentityStore.postQuantum.load(),
              host.invite == nil || own.persisted
        else { throw PunktfunkClientError.invite(.keychain) }
        identity = (try? ClientIdentityStore.shared.load())?.identity
        if host.invite != nil || DemoMode.isDemo(host) {
            pin = nil
            pq = PQTrust(identity: own.identity, hostPin: host.invite == nil ? nil : host.pqPin)
            return
        }
        let pins = StoredHost.loadAll(recentFirst: false).pins(for: host, stated: stated)
        pin = pins?.name
        pq = PQTrust(identity: own.identity, hostPin: pins?.pq)
    }
}

extension MgmtTarget {
    /// `host`'s management API as this device, on the host's pins as saved now: the copy in hand
    /// may predate a pairing. Blocking Keychain work on the first load; the app warms both
    /// identities at launch.
    static func make(host: StoredHost, port: UInt16? = nil) -> Result<MgmtTarget, MgmtTargetMissing> {
        var host = host
        host.pqPin = StoredHost.loadAll(recentFirst: false).pins(for: host)?.pq
        return make(
            host: host, port: port, identity: (try? ClientIdentityStore.shared.load())?.identity,
            pqIdentity: (try? ClientIdentityStore.postQuantum.load())?.identity)
    }
}
