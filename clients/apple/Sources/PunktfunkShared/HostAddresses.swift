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

/// One line of a host's Addresses list (`StoredHost.addressRows`).
public struct HostAddressRow: Hashable, Sendable, Identifiable {
    public var address: String
    public var port: UInt16
    /// The address the host is dialled at.
    public var inUse: Bool
    /// One the player gave. The others are where the host was found.
    public var added: Bool

    public var id: HostEndpoint { HostEndpoint(address: address, port: port) }

    /// The address as a person types it: the port only when it is not the default one, an IPv6
    /// address then in brackets.
    public var text: String {
        if port == HostFormDraft.defaultPort { return address }
        return address.contains(":") ? "[\(address)]:\(port)" : "\(address):\(port)"
    }

    /// What the list says under the address: who gave it, and whether it is the one in use.
    public var label: LocalizedStringResource {
        switch (added, inUse) {
        case (true, true): L10n.hostsAddressAddedInUse
        case (true, false): L10n.hostsAddressAdded
        case (false, true): L10n.hostsAddressInUse
        case (false, false): L10n.hostsAddressFound
        }
    }
}

public extension StoredHost {
    /// The host's addresses as its page lists them: the one in use, then the ones the player
    /// gave, then the ones the host left, which share its port.
    var addressRows: [HostAddressRow] {
        func row(_ address: String, _ port: UInt16, inUse: Bool) -> HostAddressRow {
            HostAddressRow(
                address: address, port: port, inUse: inUse, added: isAdded(address, port: port))
        }
        let here = HostEndpoint(address: address, port: port)
        let given = (addedAddresses ?? []).filter { $0 != here }
        let left = (previousAddresses ?? []).filter { $0 != address && !isAdded($0, port: port) }
        return [row(address, port, inUse: true)]
            + given.map { row($0.address, $0.port, inUse: false) }
            + left.map { row($0, port, inUse: false) }
    }

    /// Take an address typed into the host's Addresses list. A host with a pin keeps it beside
    /// the one in use, and the sweep moves there when the host answers. A host with no pin is
    /// asked at one address only, so it moves there and forgets the one it had: nothing ever
    /// answered there as this host.
    mutating func giveAddress(_ address: String, port: UInt16) {
        guard pinnedSHA256 == nil else {
            addAddress(address, port: port)
            return
        }
        let old = self.address
        retype(address: address, port: port)
        let left = (previousAddresses ?? []).filter { $0 != old }
        previousAddresses = left.isEmpty ? nil : left
    }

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

    /// Where a host is asked beside a dial of its address: there first, as a dial whose address
    /// answers is not left for another one, then at every other of `probeOrder`. Empty for one
    /// asked nowhere else.
    func asksBesideDial(advert: HostEndpoint?) -> [HostEndpoint] {
        let here = HostEndpoint(address: address, port: port)
        let order = probeOrder(advert: advert)
        let others = (order.first + order.rest).filter { $0 != here }
        return others.isEmpty ? [] : [here] + others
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
        let retired = filter { $0.pinnedSHA256 == nil && $0.isAt(address, port) }
        guard !retired.isEmpty else { return false }
        removeAll { $0.pinnedSHA256 == nil && $0.isAt(address, port) }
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
    /// takes the pin. `pqPin` nil: the connect ran on the ML-DSA-87 pin the host's record has,
    /// which stays. The id of the record that now holds it; nil when `id` names no record.
    mutating func pin(_ id: UUID, fingerprint: Data, pqPin: PQPin?) -> UUID? {
        guard let paired = firstIndex(where: { $0.id == id }) else { return nil }
        guard firstIndex(where: { $0.pinnedSHA256 == fingerprint && $0.id != id }) != nil else {
            let same = self[paired].pinnedSHA256 == fingerprint
            self[paired].pinnedSHA256 = fingerprint
            self[paired].pqPin = pqPin ?? (same ? self[paired].pqPin : nil)
            return id
        }
        let old = remove(at: paired)
        guard let kept = holder(of: fingerprint) else { return nil }
        if self[kept].keepAddress != true { self[kept].move(to: old.address, port: old.port) }
        self[kept].absorb(old)
        if let pqPin { self[kept].pqPin = pqPin }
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
