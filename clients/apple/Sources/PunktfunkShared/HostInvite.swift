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
    /// The invite's secret: the 16 characters of its link, lower case.
    public var code: String
    /// The rejoin token of the last connect, 16 bytes; nil until the first one.
    public var rejoin: Data?

    public init(server: String, code: String, rejoin: Data? = nil) {
        self.server = server
        self.code = code
        self.rejoin = rejoin
    }

    /// The code as a link carries it, cleaned: 16 characters of Crockford's base32, whose readers
    /// take I and L for 1 and O for 0 in either case. nil for anything else.
    static func cleanCode(_ raw: String) -> String? {
        let clean = raw.lowercased().map { c -> Character in
            switch c {
            case "i", "l": return "1"
            case "o": return "0"
            default: return c
            }
        }
        guard clean.count == 16, clean.allSatisfy("0123456789abcdefghjkmnpqrstvwxyz".contains)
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

    /// This link's invite with the rejoin token `held` has: the token outlives the invite it
    /// came with.
    public func following(_ held: HostInvite?) -> HostInvite {
        HostInvite(server: server, code: code, rejoin: held?.rejoin ?? rejoin)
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

    /// The host of an invite link as a join dials it: `saved` when this device has it, else a
    /// record that is saved once the host lets this device in. nil without both pins.
    static func invited(by link: DeepLink, saved: StoredHost?) -> StoredHost? {
        guard let fp = link.fp, let name = Data(hexString: fp),
              let pq = link.pq.flatMap(Data.init(hexString:))
        else { return nil }
        let label = link.name ?? String(fp.prefix(8))
        var host = saved ?? StoredHost(name: label, address: "", pinnedSHA256: name)
        // As if advertised, so the card follows the name the host gives.
        if saved == nil { host.advertName = label }
        host.pqPin = PQPin(sha256: pq, confirmed: true)
        host.invite = .active
        return host
    }
}

public extension Array where Element == StoredHost {
    /// `host` let this device in through its invite and calls itself `name`: its record, made now
    /// when there is none, is joined that way from here on. The id of that record.
    mutating func joined(_ host: StoredHost, name: String, now: Date = Date()) -> UUID {
        guard let i = firstIndex(where: { $0.pinnedSHA256 == host.pinnedSHA256 }) else {
            var new = host
            new.addedAt = now
            _ = new.followAdvertName(name)
            append(new)
            return new.id
        }
        _ = self[i].followAdvertName(name)
        self[i].pqPin = host.pqPin
        self[i].invite = .active
        return self[i].id
    }

    /// The invite of the record `id` has ended. A host with an address loses the invite, so its
    /// card dials that again; one without says that it ended.
    mutating func inviteEnded(_ id: UUID) {
        guard let i = firstIndex(where: { $0.id == id }), self[i].invite != nil else { return }
        self[i].invite = self[i].address.isEmpty ? .ended : nil
    }
}
