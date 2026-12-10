// The addresses of one saved host, and the rules that keep one card per host. A host is its
// certificate, not its address: it has a LAN lease at home and a VPN address anywhere.
// `clients/shared/address-vectors.json` pins these rules to the Rust `trust::hosts` and the
// Android `KnownHostStore`.

import Foundation

/// Where a host can be asked: an address and its port.
public struct HostEndpoint: Codable, Hashable, Sendable {
    public var address: String
    public var port: UInt16

    public init(address: String, port: UInt16) {
        self.address = address
        self.port = port
    }
}

public extension StoredHost {
    /// Whether the player gave this host `address`:`port`.
    func isAdded(_ address: String, port: UInt16) -> Bool {
        (addedAddresses ?? []).contains(HostEndpoint(address: address, port: port))
    }

    /// Keep `address`:`port` as one the player gave this host. The host stays where it answers:
    /// the sweep moves it. `false` when already kept.
    @discardableResult
    mutating func addAddress(_ address: String, port: UInt16) -> Bool {
        guard !address.isEmpty, !isAdded(address, port: port) else { return false }
        let previous = (previousAddresses ?? []).filter { $0 != address }
        previousAddresses = previous.isEmpty ? nil : previous
        addedAddresses = (addedAddresses ?? []) + [HostEndpoint(address: address, port: port)]
        return true
    }

    /// Drop an address the player gave. The host stays where it is.
    mutating func removeAddress(_ address: String, port: UInt16) {
        let kept = (addedAddresses ?? []).filter { $0 != HostEndpoint(address: address, port: port) }
        addedAddresses = kept.isEmpty ? nil : kept
    }

    /// A person's edit of the address or port: the new one is theirs, in place of the one
    /// edited when that was theirs too, and the host moves there.
    mutating func retype(address: String, port: UInt16) {
        guard address != self.address || port != self.port else { return }
        removeAddress(self.address, port: self.port)
        addAddress(address, port: port)
        move(to: address, port: port)
    }

    /// Take over what `old`, another record of this host, held that this one lacks, and its
    /// addresses: the ones the player gave stay theirs, its own becomes one the sweep asks. Not
    /// carried: its pin and `clipboardSync`, which are decisions about a certificate, and its id.
    mutating func absorb(_ old: StoredHost) {
        if name.isEmpty || name == address, !old.name.isEmpty, old.name != old.address {
            name = old.name
        }
        macAddresses = macAddresses ?? old.macAddresses
        osChain = osChain ?? old.osChain
        mgmtPort = mgmtPort ?? old.mgmtPort
        presetID = presetID ?? old.presetID
        pinnedPresetIDs = pinnedPresetIDs ?? old.pinnedPresetIDs
        gamePresets = gamePresets ?? old.gamePresets
        pickedProfile = pickedProfile ?? old.pickedProfile
        lastConnected = lastConnected ?? old.lastConnected
        if old.keepAddress == true { keepAddress = true }
        for given in old.addedAddresses ?? [] { addAddress(given.address, port: given.port) }
        let known = [address] + (previousAddresses ?? []) + (addedAddresses ?? []).map(\.address)
        if !old.address.isEmpty, !known.contains(old.address) {
            previousAddresses = Array(
                ((previousAddresses ?? []) + [old.address]).prefix(Self.maxPreviousAddresses))
        }
    }

    /// Where a paired host is asked, in two rounds. The first: the address it advertises on
    /// this network, then its own. The second, asked only when the first is silent: the
    /// addresses the player gave, then the ones it left. In each round the earliest that
    /// answers is where the host is. A host that keeps its address is asked there alone.
    func probeOrder(advert: HostEndpoint?) -> (first: [HostEndpoint], rest: [HostEndpoint]) {
        let here = HostEndpoint(address: address, port: port)
        if keepAddress == true { return ([here], []) }
        var first: [HostEndpoint] = []
        for candidate in [advert, here].compactMap({ $0 }) where !first.contains(candidate) {
            first.append(candidate)
        }
        let left = (previousAddresses ?? []).map { HostEndpoint(address: $0, port: port) }
        var rest: [HostEndpoint] = []
        for candidate in (addedAddresses ?? []) + left
        where !first.contains(candidate) && !rest.contains(candidate) {
            rest.append(candidate)
        }
        return (first, rest)
    }
}

public extension Array where Element == StoredHost {
    private func holder(of pin: Data) -> Int? {
        firstIndex { $0.pinnedSHA256 == pin }
    }

    /// Fold every record with no pin at `address`:`port` into the record pinned to `pin`. Only
    /// for a caller that knows that host answers there: a pairing, or a probe its certificate
    /// answered. `true` when one went.
    @discardableResult
    mutating func foldUnpinned(into pin: Data, address: String, port: UInt16) -> Bool {
        guard holder(of: pin) != nil else { return false }
        let retired = filter { $0.pinnedSHA256 == nil && $0.address == address && $0.port == port }
        guard !retired.isEmpty else { return false }
        removeAll { $0.pinnedSHA256 == nil && $0.address == address && $0.port == port }
        if let kept = holder(of: pin) {
            for old in retired { self[kept].absorb(old) }
        }
        return true
    }

    /// A person typed `address`:`port` and the certificate `pin` answered there. When a saved
    /// host holds that pin, the address joins its card as one the player gave, a record with no
    /// pin saved there folds in, and the host is returned: no card is added and nothing pairs.
    mutating func join(pin: Data, address: String, port: UInt16) -> StoredHost? {
        foldUnpinned(into: pin, address: address, port: port)
        guard let kept = holder(of: pin) else { return nil }
        self[kept].addAddress(address, port: port)
        return self[kept]
    }

    /// A record with no pin at `address`:`port` answered as the certificate `pin` in a sweep:
    /// it folds into the saved host of that pin. With `moveThere`, for a host that answered
    /// nowhere else, the host also moves there unless it keeps its address.
    mutating func foldAnswered(pin: Data, address: String, port: UInt16, moveThere: Bool) {
        foldUnpinned(into: pin, address: address, port: port)
        guard moveThere, let kept = holder(of: pin), self[kept].keepAddress != true else { return }
        self[kept].move(to: address, port: port)
    }

    /// A pairing or a trust decision at the record `id` ended with `fingerprint`. Another
    /// record that already holds that pin is the same host: it moves to where the pairing ran,
    /// unless it keeps its address, and the record `id` folds into it. Else the record `id`
    /// takes the pin. The id of the record that now holds it; nil when `id` names no record.
    mutating func pin(_ id: UUID, fingerprint: Data, pqPin: PQPin?) -> UUID? {
        guard let paired = firstIndex(where: { $0.id == id }) else { return nil }
        guard firstIndex(where: { $0.pinnedSHA256 == fingerprint && $0.id != id }) != nil else {
            self[paired].pinnedSHA256 = fingerprint
            self[paired].pqPin = pqPin
            return id
        }
        let old = remove(at: paired)
        guard let kept = holder(of: fingerprint) else { return nil }
        if self[kept].keepAddress != true { self[kept].move(to: old.address, port: old.port) }
        self[kept].absorb(old)
        self[kept].pqPin = pqPin
        return self[kept].id
    }

    /// One card per host: every later record that holds an earlier record's pin folds into
    /// that one, and its address stays as one the player gave. Each folded id, and the id it
    /// went into.
    mutating func mergeSamePin() -> [UUID: UUID] {
        var folded: [UUID: UUID] = [:]
        var kept: [StoredHost] = []
        for host in self {
            guard let pin = host.pinnedSHA256,
                  let first = kept.firstIndex(where: { $0.pinnedSHA256 == pin }) else {
                kept.append(host)
                continue
            }
            kept[first].absorb(host)
            kept[first].addAddress(host.address, port: host.port)
            if let used = host.lastConnected, used > kept[first].lastConnected ?? .distantPast {
                kept[first].lastConnected = used
            }
            folded[host.id] = kept[first].id
        }
        if !folded.isEmpty { self = kept }
        return folded
    }
}
