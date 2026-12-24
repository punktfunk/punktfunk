// The invites of saved hosts, one Keychain item per host. An invite's code and rejoin token let
// their holder knock at the host, so they lie beside this device's keys: this device only, in no
// backup and no sync, and out of the saved-host JSON, which the widgets read.

import Foundation
import PunktfunkKit
import Security

enum InviteStore {
    /// Whether the invite is durably stored.
    static func save(_ invite: HostInvite, for host: UUID) -> Bool {
        guard let data = try? JSONEncoder().encode(invite) else { return false }
        func write(dataProtection: Bool) -> OSStatus {
            let item = query(host, dataProtection: dataProtection)
            var value: [String: Any] = [kSecValueData as String: data]
            if dataProtection {
                value[kSecAttrAccessible as String] =
                    kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            }
            let status = SecItemUpdate(item as CFDictionary, value as CFDictionary)
            guard status == errSecItemNotFound else { return status }
            return SecItemAdd(item.merging(value) { $1 } as CFDictionary, nil)
        }
        return withFallback(write) == errSecSuccess
    }

    /// The host's invite, nil when there is none. Throws when the Keychain refuses: the invite
    /// may still be there.
    static func load(_ host: UUID) throws -> HostInvite? {
        var out: CFTypeRef?
        let status = withFallback { dataProtection in
            var lookup = query(host, dataProtection: dataProtection)
            lookup[kSecReturnData as String] = true
            return SecItemCopyMatching(lookup as CFDictionary, &out)
        }
        switch status {
        case errSecSuccess:
            return (out as? Data).flatMap { try? JSONDecoder().decode(HostInvite.self, from: $0) }
        case errSecItemNotFound: return nil
        default: throw PunktfunkClientError.invite(.keychain)
        }
    }

    static func remove(_ host: UUID) {
        _ = withFallback { SecItemDelete(query(host, dataProtection: $0) as CFDictionary) }
    }

    /// What a dial of `host` joins with: the link's invite with the rejoin token kept under the
    /// host's id, which is a saved host's only when that one holds the link's pin
    /// (`StoredHost.invited`), or the saved invite. A marked host with none left, as after a
    /// restored backup, needs a new one.
    static func forDial(_ host: StoredHost, link: HostInvite?) throws -> HostInvite {
        if let link { return link.following(try? load(host.id)) }
        guard let saved = try load(host.id) else { throw PunktfunkClientError.invite(.ended) }
        return saved
    }

    /// The data-protection keychain, or the legacy one in a build without its entitlement.
    private static func withFallback(_ call: (_ dataProtection: Bool) -> OSStatus) -> OSStatus {
        let status = call(true)
        return status == errSecMissingEntitlement ? call(false) : status
    }

    private static func query(_ host: UUID, dataProtection: Bool) -> [String: Any] {
        ClientIdentityStore.query(
            account: "invite-\(host.uuidString)", dataProtection: dataProtection)
    }
}
