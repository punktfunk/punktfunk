// `punktfunk://` links: what one says, how the widget and the App Intents write one, and which
// saved host it names. Rust reads them (`crates/client/pf-client-core/src/deeplink.rs`, behind
// `DeepLink.parse` in PunktfunkKit), as the widget extension must not link it.
// `clients/shared/deeplink-vectors.json` holds both to the other clients.
//
//   punktfunk://connect/<host-ref>[?fp=<64-hex>][&pq=<64-hex>][&host=<addr[:port]>][&launch=<id>]
//                                 [&preset=<ref>][&as=<profile>][&name=<label>]
//   punktfunk://invite/<code>?server=<host[:port]>&pq=<64-hex>&name=<label>
//
// The invariant the grammar exists to keep: **a URL may only ever do what a click on an existing
// card could do, minus trust decisions.** So it carries *references* to things that already exist
// on this device — a host record, a settings preset, a library id — and never values: no
// resolution, no bitrate, no codec. A web page must not be able to shape a session beyond picking
// among the user's own configurations. `pair` is deliberately not a route and never will be;
// pairing stays an interactive ceremony. An invite is asked about before it joins.
//
// `pf://` parses as an alias so a hand-typed or legacy link still works, but nothing ever *emits*
// or registers it (design/client-deep-links.md §2).

import Foundation

/// The default native port, as everywhere else in the clients.
public let punktfunkDefaultPort: UInt16 = 9777

/// What the URL asks for. `wake`/`browse` are reserved in the grammar and parse; a front-end
/// that hasn't implemented them refuses with a notice rather than silently connecting — the
/// grammar is the contract, per-platform support is not.
public enum DeepLinkRoute: String, Equatable, Sendable {
    case connect, wake, browse, invite
}

/// An `addr[:port]` pair carried by a link (the `host=` recovery parameter, or an address-shaped
/// reference).
public struct DeepLinkAddress: Equatable, Sendable {
    public var address: String
    public var port: UInt16

    public init(_ address: String, _ port: UInt16) {
        self.address = address
        self.port = port
    }
}

/// Why a URL was rejected. `code` is what Rust and the vector file call it.
public enum DeepLinkError: Error, Equatable, Sendable {
    /// Neither a `punktfunk://` (or `pf://`) URL nor an invite's web address: the caller should
    /// ignore it, not warn.
    case notOurScheme
    case tooLong
    /// A route this grammar doesn't define.
    case unknownRoute(String)
    /// `punktfunk://pair/…` — pairing is an interactive ceremony, never a link.
    case pairRefused
    case missingHostRef
    /// A `%` escape that isn't two hex digits, or a decode that isn't UTF-8.
    case badEscape
    /// A control character survived decoding — no legitimate field contains one.
    case controlChar
    /// A parameter past its cap; carries the parameter name.
    case paramTooLong(String)
    /// `fp=` or `pq=` that isn't 64 hex characters.
    case badFingerprint
    /// `host=` that isn't `addr[:port]` with a parsable port.
    case badHostParam
    /// `launch=` with a space, a quote or another character a shell reads.
    case badLaunchID
    /// An invite link without a valid code, server or `pq`: most often one cut off when it was
    /// sent.
    case incompleteInvite

    /// The refusal Rust names `code`; `detail` is the part of the link it is about.
    init(code: String?, detail: String) {
        let all: [DeepLinkError] = [
            .notOurScheme, .tooLong, .unknownRoute(detail), .pairRefused, .missingHostRef, .badEscape,
            .controlChar, .paramTooLong(detail), .badFingerprint, .badHostParam, .badLaunchID,
            .incompleteInvite,
        ]
        self = all.first { $0.code == code } ?? .badEscape
    }

    public var code: String {
        switch self {
        case .notOurScheme: return "not-our-scheme"
        case .tooLong: return "too-long"
        case .unknownRoute: return "unknown-route"
        case .pairRefused: return "pair-refused"
        case .missingHostRef: return "missing-host-ref"
        case .badEscape: return "bad-escape"
        case .controlChar: return "control-char"
        case .paramTooLong: return "param-too-long"
        case .badFingerprint: return "bad-fingerprint"
        case .badHostParam: return "bad-host-param"
        case .badLaunchID: return "bad-launch-id"
        case .incompleteInvite: return "incomplete-invite"
        }
    }

    /// A sentence for the notice a refusing front-end shows, naming the part of the link that
    /// failed where it can: a shortcut that can't be honored says so instead of streaming with
    /// the wrong settings.
    public var message: String {
        switch self {
        case .notOurScheme: return String(localized: L10n.linkErrorNotOurScheme)
        case .tooLong: return String(localized: L10n.linkErrorTooLong)
        case .unknownRoute(let r): return L10n.linkErrorUnknownRoute(route: r)
        case .pairRefused: return String(localized: L10n.linkErrorPairRefused)
        case .missingHostRef: return String(localized: L10n.linkErrorMissingHostRef)
        case .badEscape, .controlChar: return String(localized: L10n.linkErrorMalformed)
        case .paramTooLong(let p): return L10n.linkErrorParamTooLong(param: p)
        case .badFingerprint: return String(localized: L10n.linkErrorBadFingerprint)
        case .badHostParam: return String(localized: L10n.linkErrorBadHostParam)
        case .badLaunchID: return String(localized: L10n.linkErrorBadLaunchId)
        case .incompleteInvite: return String(localized: L10n.linkErrorIncompleteInvite)
        }
    }
}

/// A parsed, validated link. Every field is already length- and charset-checked, so a consumer
/// never has to re-validate hostile input; what it still has to do is *resolve* — the references
/// may name things that don't exist here.
public struct DeepLink: Equatable, Sendable {
    public var route: DeepLinkRoute = .connect
    /// The host reference as written: a stable record id, a host name, or `addr[:port]`. Empty
    /// on an invite link.
    public var hostRef: String
    /// Expected host certificate fingerprint, lowercase hex (64 chars).
    public var fp: String?
    /// Expected ML-DSA-87 certificate fingerprint of the host, lowercase hex (64 chars).
    public var pq: String?
    /// Recovery address for a stable id that no longer resolves (store wiped, reinstall).
    public var host: DeepLinkAddress?
    /// A store-qualified library id (`steam:570`) for the host to launch on arrival.
    public var launch: String?
    /// A settings-preset reference (id, or a unique name) — one-off, never rebinding.
    public var preset: String?
    /// The host profile to play as (id, or a unique name): this connect only, never saved.
    public var asProfile: String?
    /// Display label for the unknown-host notice (external emitters), or the host an invite is for.
    public var name: String?
    /// What an `invite` link joins with; nil on every other route. Never print `urlString` of
    /// such a link: it holds the code.
    public var invite: HostInvite?

    public static let scheme = "punktfunk"

    public init(
        route: DeepLinkRoute = .connect, hostRef: String, fp: String? = nil, pq: String? = nil,
        host: DeepLinkAddress? = nil, launch: String? = nil, preset: String? = nil,
        asProfile: String? = nil, name: String? = nil
    ) {
        self.route = route
        self.hostRef = hostRef
        self.fp = fp
        self.pq = pq
        self.host = host
        self.launch = launch
        self.preset = preset
        self.asProfile = asProfile
        self.name = name
    }

    // MARK: - Emission

    /// The canonical URL for this link — always `punktfunk://`, never the `pf://` alias.
    public var urlString: String {
        if let invite {
            // `name=` stays with nothing after it: a link cut off in a message is seen to be.
            return "punktfunk://invite/\(invite.code)?server=\(invite.server)&pq=\(pq ?? "")"
                + "&name=\(Self.encode(name ?? "", keeping: "-._~!'()*"))"
        }
        var s = "punktfunk://\(route.rawValue)/\(Self.encode(hostRef))"
        var separator = "?"
        func push(_ key: String, _ value: String) {
            s += separator + key + "=" + Self.encode(value)
            separator = "&"
        }
        if let fp { push("fp", fp) }
        if let pq { push("pq", pq) }
        if let host {
            let text: String
            if host.port == punktfunkDefaultPort {
                text = host.address
            } else if host.address.contains(":") {
                text = "[\(host.address)]:\(host.port)" // literal IPv6 needs its brackets back
            } else {
                text = "\(host.address):\(host.port)"
            }
            push("host", text)
        }
        if let launch { push("launch", launch) }
        // `profile=` as well, for clients that predate `preset=`.
        if let preset {
            push("preset", preset)
            push("profile", preset)
        }
        if let asProfile { push("as", asProfile) }
        if let name { push("name", name) }
        return s
    }

    /// Non-optional: every segment is percent-encoded on the way out, so the emitted string is
    /// always a valid URL — force-unwrapping a value we fully control.
    public var url: URL { URL(string: urlString)! }

    /// A plain connect link for a saved host — the shape the widget and the Connect intent emit.
    public static func connect(host: UUID, launchID: String? = nil, preset: String? = nil)
        -> DeepLink {
        DeepLink(
            hostRef: host.uuidString,
            launch: (launchID?.isEmpty ?? true) ? nil : launchID,
            preset: (preset?.isEmpty ?? true) ? nil : preset)
    }

    /// A library link for a saved host — the shape the library widget and the Open Library intent
    /// emit. Opens the host's game library without starting a session; a session begins only when
    /// the user picks a title there, through the normal connect path.
    public static func browse(host: UUID) -> DeepLink {
        DeepLink(route: .browse, hostRef: host.uuidString)
    }

    /// The desktop tile's library id (`pf-client-core`'s `DESKTOP_ID`). A store reference never
    /// starts with a NUL, and the parser refuses one.
    public static let desktopID = "\u{0}desktop"

    /// The self-emitted form for a saved host: id first (address-independent), with the address
    /// and pins alongside so a link whose record is gone still finds the host at that address,
    /// behind a confirmation, or names it in a notice ("Copy link", and any shortcut written from
    /// a card). The desktop tile is no title: its link is the host's.
    public static func forHost(
        _ host: StoredHost, launch: String? = nil, preset: String? = nil
    ) -> DeepLink {
        DeepLink(
            hostRef: host.id.uuidString,
            fp: host.pinnedSHA256?.hexLower,
            pq: host.pqPin.map { $0.sha256.hexLower },
            host: DeepLinkAddress(host.address, host.port),
            launch: (launch?.isEmpty ?? true) || launch == desktopID ? nil : launch,
            preset: (preset?.isEmpty ?? true) ? nil : preset)
    }

    // MARK: - Reading

    /// The fields Rust read from a link, or the refusal it named.
    public init(json: Data) throws {
        struct Fields: Decodable {
            let error, detail, route, host_ref, fp, pq, host_addr: String?
            let host_port: UInt16?
            let launch, preset, `as`, name, code, server: String?
        }
        let read = try JSONDecoder().decode(Fields.self, from: json)
        guard let route = read.route.flatMap(DeepLinkRoute.init(rawValue:)) else {
            throw DeepLinkError(code: read.error, detail: read.detail ?? "")
        }
        self.init(
            route: route, hostRef: read.host_ref ?? "", fp: read.fp, pq: read.pq,
            host: read.host_addr.map { DeepLinkAddress($0, read.host_port ?? punktfunkDefaultPort) },
            launch: read.launch, preset: read.preset, asProfile: read.as, name: read.name)
        if let code = read.code, let server = read.server {
            invite = HostInvite(server: server, code: code)
        }
    }

    // MARK: - Resolution

    /// True when this link's `fp` or `pq` contradicts what we have pinned for that host — the
    /// link is stale or lying, and the only safe answer is a hard refusal (design §3.1). Any `fp`
    /// contradicts a host only a join proved.
    public func pinConflict(with host: StoredHost) -> Bool {
        func differs(_ link: String?, _ pin: Data?) -> Bool {
            guard let link, let pin else { return false }
            return link.lowercased() != pin.hexLower
        }
        if host.isOnlyJoined, fp != nil { return true }
        return differs(fp, host.pinnedSHA256) || differs(pq, host.pqPin?.sha256)
    }

    /// Resolve this link's host reference against the local store, in the documented order:
    /// stable record id → unique case-insensitive name → `addr[:port]` literal, then the `host=`
    /// recovery path — a self-emitted shortcut that outlived the record it was written from still
    /// lands on the right box.
    ///
    /// Only the record id is UNGUESSABLE, so only the record id resolves to `.known`, the silent
    /// one-click contract. A display name is an mDNS instance name or a user label ("Gaming PC")
    /// and an address is a LAN address: anything that can open a URL can guess those, and a guess
    /// must not be able to start a stream (or launch a title). They resolve to `.confirm` — the
    /// same host, behind the user's OK.
    public func resolveHost(in hosts: [StoredHost]) -> HostResolution {
        let reference = hostRef.lowercased()
        if let match = hosts.first(where: { $0.id.uuidString.lowercased() == reference }) {
            return .known(match)
        }
        let byName = hosts.filter { !$0.name.isEmpty && $0.name.lowercased() == reference }
        if byName.count == 1 { return .confirm(byName[0]) }
        if byName.count > 1 { return .ambiguous }
        // `addr[:port]` literal, then the `host=` recovery parameter. At that address the link's
        // `fp` picks its record — a dual-boot box answers there with two pins — else only an
        // unpinned one stands in. The literal is only considered when the reference could BE an
        // address: a stale record id must fall through to `host=` (or to a refusal), never dial.
        let literal = Self.looksLikeAddress(hostRef) ? Self.parseAddressPort(hostRef) : nil
        let pin = fp?.lowercased()
        for candidate in [literal, host].compactMap({ $0 }) {
            let atAddress = hosts.filter { $0.isAt(candidate.address, candidate.port) }
            let match: StoredHost?
            if let pin {
                match = atAddress.first(where: { $0.pinnedSHA256?.hexLower == pin })
                    ?? atAddress.first(where: { $0.pinnedSHA256 == nil })
            } else {
                match = atAddress.first
            }
            if let match { return .confirm(match) }
        }
        guard let target = literal ?? host else { return .unresolvable }
        return .unknown(address: target.address, port: target.port, name: name, fp: fp)
    }

    /// What the local host store made of a link's references.
    public enum HostResolution: Equatable, Sendable {
        /// A record we already have, named by its stable (unguessable) id: the one-click contract
        /// (subject to `pinConflict`).
        case known(StoredHost)
        /// The same record, named by something GUESSABLE — its display name, its address, or the
        /// `host=` recovery parameter. A link may not act on a guess, so this one waits for the
        /// user's confirmation; past that it is the `.known` path exactly.
        case confirm(StoredHost)
        /// No record, but the link says where to dial. `DeepLinkRouter` offers its
        /// pairing, never a connect.
        case unknown(address: String, port: UInt16, name: String?, fp: String?)
        /// The name matched more than one saved host — refuse with a notice, never guess.
        case ambiguous
        /// A reference that resolves to nothing and carries no address to fall back on.
        case unresolvable
    }

    // MARK: - Helpers

    /// Could this reference be a network address (an IP literal or a host name) rather than a
    /// record id or a display name? Only then may an unmatched reference become "an unknown host
    /// at this address". An id is NOT an address: offering to dial one as a hostname would be a
    /// dead end instead of `host=` recovery. A record's id is a UUID; a host's own id is the same
    /// 32 hex digits without dashes.
    static func looksLikeAddress(_ s: String) -> Bool {
        let chars = Array(s)
        let uuidShaped = chars.count == 36 && chars.enumerated().allSatisfy { i, c in
            [8, 13, 18, 23].contains(i) ? c == "-" : c.isHexDigit
        }
        let hostIDShaped = chars.count == 32 && chars.allSatisfy(\.isHexDigit)
        guard !uuidShaped, !hostIDShaped, !s.isEmpty else { return false }
        return s.allSatisfy { c in
            c.isASCII && (c.isLetter || c.isNumber || ".-_:[]".contains(c))
        }
    }

    /// `addr`, `addr:port`, `[v6]`, `[v6]:port` — nil when the port isn't a number. A bare IPv6
    /// literal (`::1`) keeps its colons and takes the default port; anything else splits at the
    /// last colon, like every other host-parsing site in the clients.
    static func parseAddressPort(_ s: String) -> DeepLinkAddress? {
        guard !s.isEmpty else { return nil }
        if s.hasPrefix("[") {
            let body = s.dropFirst()
            guard let close = body.firstIndex(of: "]") else { return nil }
            let address = String(body[body.startIndex..<close])
            guard !address.isEmpty else { return nil }
            let tail = String(body[body.index(after: close)...])
            if tail.isEmpty { return DeepLinkAddress(address, punktfunkDefaultPort) }
            guard tail.hasPrefix(":"), let port = UInt16(tail.dropFirst()) else { return nil }
            return DeepLinkAddress(address, port)
        }
        guard let colon = s.lastIndex(of: ":") else {
            return DeepLinkAddress(s, punktfunkDefaultPort)
        }
        let head = String(s[s.startIndex..<colon])
        // `::1` and friends: the head still has a colon, so this isn't a port separator.
        if head.contains(":") { return DeepLinkAddress(s, punktfunkDefaultPort) }
        guard !head.isEmpty, let port = UInt16(s[s.index(after: colon)...]) else { return nil }
        return DeepLinkAddress(head, port)
    }

    /// Percent-encode for emission: letters, digits and `keeping`. By default the unreserved
    /// characters plus `:` (legal in a query value and left alone by `URLComponents`, so the three
    /// emitters agree on `steam:570`). An invite's name keeps what `encodeURIComponent` does.
    static func encode(_ s: String, keeping kept: String = "-._~:") -> String {
        var out = ""
        for b in s.utf8 {
            let c = Character(UnicodeScalar(b))
            if c.isASCII, c.isLetter || c.isNumber || kept.contains(c) {
                out.append(c)
            } else {
                out += String(format: "%%%02X", b)
            }
        }
        return out
    }
}
