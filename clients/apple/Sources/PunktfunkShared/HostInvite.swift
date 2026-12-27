// The invite a host is joined through (CONTEXT.md, *Invite*): what its link carries, what the
// saved host shows of it, and what a join leaves in the store. The Swift half of
// `crates/client/pf-client-core/src/trust/invite.rs`.
//
// The code and the rejoin token let their holder knock at the host, so they live in the Keychain
// (`InviteStore`) and never in `StoredHost`, whose JSON the widgets read.

import Foundation

/// An invite as a link carries it and a connect uses it. Every description of it leaves out the
/// code and the token.
public struct HostInvite: Codable, Hashable, Sendable {
    /// The invite server, `host[:port]`.
    public var server: String
    /// The code of the invite's link, 32 characters in lower case. It holds the invite's secret.
    public var code: String
    /// The rejoin token of the last connect, 16 bytes; nil until the first one.
    public var rejoin: Data?

    public init(server: String, code: String, rejoin: Data? = nil) {
        self.server = server
        self.code = code
        self.rejoin = rejoin
    }

    /// A saved invite whose code no link carries can't be joined, so it reads as none: its host
    /// asks for a new one.
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let code = try c.decode(String.self, forKey: .code)
        guard Self.cleanCode(code) == code else {
            throw DecodingError.dataCorruptedError(
                forKey: .code, in: c, debugDescription: "no code of an invite link")
        }
        self.init(
            server: try c.decode(String.self, forKey: .server), code: code,
            rejoin: try c.decodeIfPresent(Data.self, forKey: .rejoin))
    }

    /// The code as a link carries it, cleaned: 32 characters of Crockford's base32, whose readers
    /// take I and L for 1 and O for 0 in either case. nil for anything else.
    static func cleanCode(_ raw: String) -> String? {
        let clean = raw.lowercased().map { c -> Character in
            switch c {
            case "i", "l": return "1"
            case "o": return "0"
            default: return c
            }
        }
        guard clean.count == 32, clean.allSatisfy("0123456789abcdefghjkmnpqrstvwxyz".contains)
        else { return nil }
        return String(clean)
    }

    /// Whether `text` names an invite server: `host[:port]`, an IPv4 address or a DNS name. No
    /// IPv6, which an invite server has no address in.
    static func isServer(_ text: String) -> Bool {
        let parts = text.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false)
        guard let host = parts.first, (1...253).contains(host.utf8.count),
              host.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || "-._".contains($0)) })
        else { return false }
        guard parts.count == 2 else { return true }
        return parts[1].allSatisfy { ("0"..."9").contains($0) } && (UInt16(parts[1]) ?? 0) != 0
    }

    /// The server Punktfunk runs, as an invite link names it.
    static let punktfunkServer = "invite.punktfunk.unom.io"

    /// Whether Punktfunk runs the invite's server. Its privacy policy covers no other.
    public var usesPunktfunkServer: Bool {
        let name = server.hasSuffix(":9770") ? String(server.dropLast(5)) : server
        return name.lowercased() == Self.punktfunkServer
    }

    /// Who learns this device's internet address, for the join screen.
    public var serverHint: String {
        usesPunktfunkServer
            ? String(localized: L10n.joinServerPunktfunkHint)
            : L10n.joinServerOtherHint(server: server)
    }

    /// Whether both came from one link. The rejoin token is what joins added.
    public func sameLink(as other: HostInvite) -> Bool {
        server == other.server && code == other.code
    }

    /// This link's invite as a join dials it: `held`, with its rejoin token, when that is the very
    /// same invite. A proof of the token shown to another server could be shown again to the
    /// host's own, so through any other link the device asks as if for the first time.
    public func following(_ held: HostInvite?) -> HostInvite {
        guard let held, held.sameLink(as: self) else { return self }
        return held
    }
}

extension HostInvite: CustomStringConvertible, CustomDebugStringConvertible, CustomReflectable {
    public var description: String { "HostInvite(server: \(server))" }
    public var debugDescription: String { description }
    public var customMirror: Mirror { Mirror(self, children: ["server": server]) }
}

/// What a saved host's record says about its invite.
public enum InviteMark: String, Codable, Hashable, Sendable {
    case active
    /// The last join found the invite ended: the card asks for a new one.
    case ended

    /// The card's line: how the host is reached, or that it no longer is.
    public var cardLine: String {
        switch self {
        case .active: return String(localized: L10n.hostcardByInvite)
        case .ended: return String(localized: L10n.joinEnded)
        }
    }
}

public extension StoredHost {
    /// Whether this device can open the host's library, and anything else its management API
    /// answers. A join opens a path for one stream and nothing beside it.
    var hasLibrary: Bool { pinnedSHA256 != nil && invite == nil }

    /// Whether a connect can start at all.
    var canConnect: Bool { invite != .ended }

    /// Whether only a join ever proved this host: its record holds no P-256 pin. Such a host is
    /// met through its invite alone, whatever certificate or address something else names.
    var isOnlyJoined: Bool { pinnedSHA256 == nil && invite != nil }

    /// Whether this record is one for the host at `address`:`port`.
    func isAt(_ address: String, _ port: UInt16) -> Bool {
        !isOnlyJoined && self.address == address && self.port == port
    }

    /// The host of an invite link as a join dials it, nil for any other link. The link is text
    /// from whoever sent it, so the host goes by the link's own name, never by a saved one's. A
    /// saved host that holds the link's ML-DSA-87 pin lends its record. Without one this is a new
    /// host, saved once it lets this device in.
    static func invited(by link: DeepLink, in hosts: [StoredHost]) -> StoredHost? {
        guard link.invite != nil, let pq = link.pq.flatMap(Data.init(hexString:)) else { return nil }
        var host = hosts.holder(ofPQPin: pq).map { hosts[$0] } ?? StoredHost(name: "", address: "")
        host.name = link.name ?? String(pq.hexLower.prefix(8))
        host.pqPin = PQPin(sha256: pq, confirmed: true)
        host.invite = .active
        return host
    }

    /// This host's invite is over. One with an address and a P-256 pin loses it, so its card dials
    /// that address again. For any other nothing was proven at an address: it says that it ended.
    mutating func endInvite() {
        guard invite != nil else { return }
        invite = address.isEmpty || pinnedSHA256 == nil ? .ended : nil
    }
}

public extension Array where Element == StoredHost {
    /// The saved host that holds the ML-DSA-87 pin `pq`, pending or confirmed: the one thing a
    /// join proves, so nothing else in a link picks a record. Of two, the one joined by invite.
    func holder(ofPQPin pq: Data) -> Int? {
        firstIndex { $0.pqPin?.sha256 == pq && $0.invite != nil }
            ?? firstIndex { $0.pqPin?.sha256 == pq }
    }

    /// The join of `host` got in, which proved its ML-DSA-87 pin, and the host calls itself
    /// `name`. The record that holds the pin, or a new one with no address and no P-256 pin, is
    /// joined by invite from here on. Its id; nil when nothing is kept. Every join replaces the
    /// rejoin token, so one the person gave up (`wanted` false) still counts for a host that is
    /// already joined by invite.
    mutating func joined(
        _ host: StoredHost, name: String, wanted: Bool = true, now: Date = Date()
    ) -> UUID? {
        guard let pin = host.pqPin else { return nil }
        let held = holder(ofPQPin: pin.sha256)
        guard wanted || held.map({ self[$0].invite != nil }) == true else { return nil }
        let i = held ?? endIndex
        if held == nil {
            let taken = contains { $0.id == host.id }
            var new = StoredHost(id: taken ? UUID() : host.id, name: host.name, address: "")
            // As if advertised, so the card follows the name the host gives.
            new.advertName = host.name
            new.addedAt = now
            append(new)
        }
        _ = self[i].followAdvertName(name)
        self[i].pqPin = PQPin(sha256: pin.sha256, confirmed: true)
        self[i].invite = .active
        return self[i].id
    }

    /// The host behind the invite `used` said that it is over, which ends the records that hold
    /// that very invite, as `held` reads it for a record's id, and no other. The ids of those that
    /// have no invite now.
    mutating func inviteEnded(_ used: HostInvite, held: (UUID) -> HostInvite?) -> [UUID] {
        var without: [UUID] = []
        for i in indices where self[i].invite != nil && held(self[i].id)?.sameLink(as: used) == true {
            self[i].endInvite()
            if self[i].invite == nil { without.append(self[i].id) }
        }
        return without
    }
}
