// A join through an invite, from the link to the saved host: the router's verdict, what the store
// keeps and what stays out of it, the steps of the join, and the sentence of every ending.

import PunktfunkCore
import XCTest

@testable import PunktfunkKit

final class InviteJoinTests: XCTestCase {
    private let code = "0123456789abcdefghjkmnpqrstvwxyz"
    private let fp = String(repeating: "c", count: 64)
    private let pq = String(repeating: "b1", count: 32)
    private var link: HostInvite { HostInvite(server: "invite.example.net", code: code) }

    /// The link as anyone could write it: `fp=` names the P-256 pin of the saved host `couch`.
    private func deepLink(name: String = "Desk") throws -> DeepLink {
        try DeepLink.parse(
            "punktfunk://invite/\(code)?server=invite.example.net&fp=\(fp)&pq=\(pq)&name=\(name)")
    }

    /// A host paired at an address, whose card is joined through an invite of its own.
    private func couch(pq: String?, confirmed: Bool = true) -> StoredHost {
        var host = StoredHost(
            name: "Couch", address: "10.0.0.2", pinnedSHA256: Data(hexString: fp))
        host.pqPin = pq.map { PQPin(sha256: Data(hexString: $0)!, confirmed: confirmed) }
        host.invite = .active
        return host
    }

    private func resolve(
        _ link: DeepLink, hosts: [StoredHost] = [], idle: Bool = true, browse: Bool = false
    ) -> DeepLinkRouter.Outcome {
        DeepLinkRouter.resolve(
            link: link, hosts: hosts, catalog: PresetCatalog(presets: []),
            session: .init(isIdle: idle), browse: browse)
    }

    /// The host of `link` as the router hands it to the join screen.
    private func invited(name: String = "Desk", hosts: [StoredHost] = []) throws -> StoredHost {
        guard case .join(let host, _) = resolve(try deepLink(name: name), hosts: hosts) else {
            throw DeepLinkError.incompleteInvite
        }
        return host
    }

    // MARK: - The link

    func testAnInviteLinkAsksWithItsOnePin() throws {
        guard case .join(let host, let invite) = resolve(try deepLink()) else { return XCTFail() }
        XCTAssertEqual(invite, link)
        XCTAssertEqual(host.name, "Desk")
        XCTAssertEqual(host.address, "")
        XCTAssertNil(host.pinnedSHA256)
        XCTAssertEqual(host.pqPin, PQPin(sha256: Data(hexString: pq)!, confirmed: true))
        XCTAssertEqual(host.invite, .active)
    }

    /// The website sends `/invite` on to a page per language, and a chat app may add a query.
    func testAnInvitesWebAddressAsksTheSame() throws {
        let invite = "\(code)?server=invite.example.net&pq=\(pq)&name=Desk"
        let asked = try deepLink()
        for page in [
            "https://punktfunk.unom.io/invite", "https://punktfunk.unom.io/invite/",
            "https://punktfunk.unom.io/en/invite", "https://punktfunk.unom.io/de/invite",
            "https://punktfunk.unom.io/pt-BR/invite", "HTTPS://Punktfunk.unom.io/invite",
            "https://punktfunk.unom.io/invite?via=chat",
        ] {
            let link = try DeepLink(url: XCTUnwrap(URL(string: "\(page)#\(invite)")))
            XCTAssertEqual(link, asked, page)
            guard case .join(_, let joined) = resolve(link) else { return XCTFail(page) }
            XCTAssertEqual(joined, self.link, page)
            // Cut off when it was sent: the app says so.
            for cut in [page, "\(page)#", "\(page)#\(code)"] {
                XCTAssertThrowsError(try DeepLink.parse(cut), cut) {
                    XCTAssertEqual($0 as? DeepLinkError, .incompleteInvite, cut)
                }
            }
        }
        for page in [
            "http://punktfunk.unom.io/invite", "https://unom.io/invite",
            "https://www.punktfunk.unom.io/invite", "https://punktfunk.unom.io.example.net/invite",
            "https://punktfunk.unom.io@example.net/invite", "https://a@punktfunk.unom.io/invite",
            "https://punktfunk.unom.io:443/invite", "https://punktfunkXunom.io/invite",
            "https://punktfunk.unom.io", "https://punktfunk.unom.io/", "https://punktfunk.unom.io/en",
            "https://punktfunk.unom.io/invites", "https://punktfunk.unom.io/Invite",
            "https://punktfunk.unom.io/docs/invite", "https://punktfunk.unom.io/en/de/invite",
            "https://punktfunk.unom.io/invite/en", "https://punktfunk.unom.io//invite",
            "https://example.net/?https://punktfunk.unom.io/invite",
        ] {
            XCTAssertThrowsError(try DeepLink.parse("\(page)#\(invite)"), page) {
                XCTAssertEqual($0 as? DeepLinkError, .notOurScheme, page)
            }
        }
    }

    func testAnInviteLinkWaitsForTheSessionToEnd() throws {
        XCTAssertEqual(
            resolve(try deepLink(), idle: false),
            .notice(String(localized: L10n.linkSessionRunning)))
    }

    func testAnInvitedHostHasNoLibraryToBrowse() throws {
        let host = try invited()
        XCTAssertEqual(
            resolve(DeepLink.browse(host: host.id), hosts: [host], browse: true),
            .notice(L10n.linkRouteUnsupported(route: "browse")))
        XCTAssertNil(StartScreen.defaultHost(id: host.id.uuidString, hosts: [host]).host)
    }

    func testThePrivacyPolicyIsPunktfunksServersAlone() {
        for server in ["invite.punktfunk.unom.io", "Invite.Punktfunk.unom.io:9770"] {
            let invite = HostInvite(server: server, code: code)
            XCTAssertTrue(invite.usesPunktfunkServer, server)
            XCTAssertEqual(invite.serverHint, String(localized: L10n.joinServerPunktfunkHint))
        }
        for server in ["invite.punktfunk.unom.io:9771", "invite.punktfunk.unom.io.example", "a:9770"] {
            let invite = HostInvite(server: server, code: code)
            XCTAssertFalse(invite.usesPunktfunkServer, server)
            XCTAssertEqual(invite.serverHint, L10n.joinServerOtherHint(server: server))
        }
    }

    // MARK: - Whose host it is

    /// A link whose ML-DSA-87 pin no saved host holds is nobody's: its own name is on screen, its
    /// host is a new one, whose id has no token, and only a join that got in adds a record.
    func testAStrangersLinkTouchesNoSavedHost() throws {
        for held in [nil, String(repeating: "e1", count: 32)] {
            let saved = [couch(pq: held)]
            let own = HostInvite(server: "own.example", code: String(repeating: "0", count: 32))
            let host = try invited(name: "Label", hosts: saved)
            XCTAssertEqual(host.displayName, "Label")
            XCTAssertEqual(host.address, "")
            XCTAssertNil(host.pinnedSHA256)
            XCTAssertNotEqual(host.id, saved[0].id, "the saved invite is kept under this id")

            var hosts = saved
            XCTAssertNil(hosts.joined(host, name: "Desk", wanted: false), "cancelled")
            XCTAssertEqual(hosts.inviteEnded(link) { $0 == saved[0].id ? own : nil }, [])
            XCTAssertEqual(hosts, saved)
            XCTAssertEqual(hosts.joined(host, name: "Tower"), host.id)
            XCTAssertEqual(hosts.count, 2)
            XCTAssertEqual(hosts[0], saved[0])
            XCTAssertEqual(hosts[1].name, "Tower")
        }
    }

    /// A link with a saved host's ML-DSA-87 pin, pending or confirmed, is that host's.
    /// The record changes only once the join got in.
    func testALinkForASavedHostChangesItOnlyOnceIn() throws {
        for confirmed in [false, true] {
            let saved = [couch(pq: pq, confirmed: confirmed)]
            let own = HostInvite(server: "own.example", code: String(repeating: "0", count: 32))
            let host = try invited(name: "Label", hosts: saved)
            XCTAssertEqual(host.displayName, "Label")
            XCTAssertEqual(host.id, saved[0].id)

            var hosts = saved
            XCTAssertEqual(hosts.inviteEnded(link) { _ in own }, [])
            XCTAssertEqual(hosts, saved)
            XCTAssertEqual(hosts.joined(host, name: "Tower"), saved[0].id)
            var want = saved[0]
            want.pqPin = PQPin(sha256: Data(hexString: pq)!, confirmed: true)
            want.advertName = "Tower"
            XCTAssertEqual(hosts, [want], "the name a person gave stays")
        }
    }

    /// The host may have been removed, or paired anew, while the sheet was open. What the join
    /// proved is then a new record, with nothing of the old one.
    func testAJoinWhoseRecordChangedMeanwhileMakesANewOne() throws {
        let host = try invited(name: "Label", hosts: [couch(pq: pq)])
        var moved = couch(pq: String(repeating: "e1", count: 32))
        moved.id = host.id
        for before in [[], [moved]] {
            var hosts = before
            let id = try XCTUnwrap(hosts.joined(host, name: ""))
            XCTAssertEqual(hosts.dropLast(), before[...])
            XCTAssertEqual(hosts.filter { $0.id == id }.count, 1)
            XCTAssertNil(hosts.last?.pinnedSHA256)
            XCTAssertEqual(hosts.last?.address, "")
        }
    }

    /// A record a join made holds no P-256 pin: no advert, address or certificate finds it, even
    /// at an address it was given.
    func testAJoinedRecordIsMetOnlyThroughItsInvite() throws {
        var hosts: [StoredHost] = []
        let id = hosts.joined(try invited(), name: "Desk")
        XCTAssertNil(hosts[0].pinnedSHA256)
        hosts[0].address = "10.0.0.9"
        let joined = hosts[0]
        for seen in [nil, fp, pq] {
            for seenPQ in [nil, fp, pq] {
                XCTAssertFalse(joined.matches(DiscoveredHost(
                    id: "a", name: "Desk", host: "10.0.0.9", port: 9777, fingerprintHex: seen,
                    pqFingerprintHex: seenPQ, requiresPairing: true, allowsTofu: false,
                    macAddresses: [], osChain: "", mgmtPort: nil)))
            }
            XCTAssertNil(ConsoleJSON.host(in: hosts, fp: seen ?? "", addr: "10.0.0.9", port: 9777))
            var link = DeepLink(hostRef: "10.0.0.9", fp: seen)
            guard case .unknown = link.resolveHost(in: hosts) else { return XCTFail() }
            guard let seen else { continue }
            link.hostRef = joined.id.uuidString
            XCTAssertEqual(
                resolve(link, hosts: hosts), .notice(L10n.linkPinConflict(host: "Desk")))
            XCTAssertNil(hosts.join(pin: Data(hexString: seen)!, address: "10.0.0.9", port: 9777))
        }
        XCTAssertNil(ConsoleJSON.host(in: hosts, key: "10.0.0.9:9777"))

        // Nor does pairing with the machine at that address take the record in.
        hosts.append(StoredHost(name: "New", address: "10.0.0.9", pinnedSHA256: Data(hexString: fp)))
        XCTAssertFalse(
            hosts.foldUnpinned(into: Data(hexString: fp)!, address: "10.0.0.9", port: 9777))
        XCTAssertEqual(hosts.first?.id, id)
    }

    /// The fingerprint a joined session reports is the ML-DSA-87 one, so a lost stream's redial
    /// takes none of it for a P-256 pin.
    func testAJoinedHostsRedialTakesNoPin() throws {
        let host = try invited()
        XCTAssertNil(host.redialed(current: nil, pin: Data(hexString: pq)).pinnedSHA256)
        let ended = StoredHost(name: "Desk", address: "10.0.0.2", pinnedSHA256: Data(hexString: fp))
        XCTAssertEqual(
            host.redialed(current: ended, pin: Data(hexString: pq)).pinnedSHA256,
            Data(hexString: fp))
    }

    /// The controller home finds a joined host by its key, and hears that there is an invite: it
    /// then lists neither the library nor the speed test.
    func testTheConsolesRowSaysThereIsAnInvite() throws {
        func rows(_ hosts: [StoredHost]) throws -> [[String: Any]] {
            let json = ConsoleJSON.hostRows(saved: hosts, discovered: [], online: [], presets: [])
            return try XCTUnwrap(
                JSONSerialization.jsonObject(with: Data(json.utf8)) as? [[String: Any]])
        }
        var hosts: [StoredHost] = []
        _ = hosts.joined(try invited(), name: "Desk")
        for mark in [InviteMark.active, .ended] {
            hosts[0].invite = mark
            let row = try XCTUnwrap(rows(hosts).first)
            XCTAssertEqual(row["invite_ended"] as? Bool, mark == .ended)
            XCTAssertEqual(row["paired"] as? Bool, true)
            let key = try XCTUnwrap(row["key"] as? String)
            XCTAssertNil(Data(hexString: key))
            XCTAssertEqual(ConsoleJSON.host(in: hosts, key: key)?.id, hosts[0].id)
            let fingerprint = row["fp_hex"] as? String ?? ""
            XCTAssertEqual(
                ConsoleJSON.host(in: hosts, fp: fingerprint, addr: "", port: 9777)?.id, hosts[0].id)
        }
        XCTAssertNil(try rows([StoredHost(name: "Desk", address: "10.0.0.2")])[0]["invite_ended"])
    }

    // MARK: - What is kept

    func testTheSecretPartsShowNowhere() throws {
        let token = Data(repeating: 0xA7, count: 16)
        let invite = HostInvite(server: "invite.example.net", code: code, rejoin: token)
        var dumped = ""
        dump(invite, to: &dumped)
        let host = try invited()
        let shown = [
            "\(invite)", String(reflecting: invite), dumped, String(reflecting: try deepLink()),
            String(reflecting: InviteJoin(host: host, link: invite)),
        ]
        for text in shown {
            XCTAssertTrue(text.contains("invite.example.net"), text)
            XCTAssertFalse(text.contains(code), text)
            XCTAssertFalse(text.contains("16 bytes"), text)
            XCTAssertFalse(text.contains("167"), text)
        }
        // The Keychain item, which holds all of it.
        XCTAssertEqual(
            try JSONDecoder().decode(HostInvite.self, from: JSONEncoder().encode(invite)), invite)
        // Saved when a code had 16 characters: it reads as no invite, and the card asks for one.
        let old = HostInvite(server: "invite.example.net", code: String(code.prefix(16)))
        XCTAssertThrowsError(
            try JSONDecoder().decode(HostInvite.self, from: JSONEncoder().encode(old)))
    }

    /// The shared JSON says only that there is an invite: the widgets read it.
    func testTheStoreKeepsTheMarkAlone() throws {
        var hosts: [StoredHost] = []
        let id = try XCTUnwrap(hosts.joined(try invited(), name: "Desk"))
        let json = String(decoding: try JSONEncoder().encode(hosts), as: UTF8.self)
        XCTAssertFalse(json.contains(code))
        XCTAssertFalse(json.contains("invite.example.net"))
        let read = try JSONDecoder().decode([StoredHost].self, from: Data(json.utf8))
        XCTAssertEqual(read.first?.id, id)
        XCTAssertEqual(read, hosts)
        let plain = try JSONEncoder().encode(StoredHost(name: "Desk", address: "10.0.0.2"))
        XCTAssertFalse(String(decoding: plain, as: UTF8.self).contains("invite"))
    }

    func testAJoinSavesTheHostOnceUnderItsOwnName() throws {
        var hosts: [StoredHost] = []
        let id = try XCTUnwrap(hosts.joined(try invited(), name: "Alex's PC"))
        XCTAssertEqual(hosts.map(\.name), ["Alex's PC"])
        XCTAssertEqual(hosts[0].invite, .active)
        XCTAssertNotNil(hosts[0].addedAt)

        // A name the person gave stays, and so does the record.
        hosts[0].name = "Alex"
        let again = try invited(hosts: hosts)
        XCTAssertEqual(again.id, id)
        XCTAssertEqual(hosts.joined(again, name: "Tower"), id)
        XCTAssertEqual(hosts.map(\.name), ["Alex"])
    }

    /// `Ended` is about one invite. A host with an address and its P-256 pin loses it and dials
    /// that address again; any other says that it ended.
    func testAnEndedInviteTouchesOnlyTheHostThatHoldsIt() throws {
        var hosts = [couch(pq: pq), StoredHost(name: "Desk", address: "")]
        hosts[1].invite = .active
        let before = hosts
        var held = [
            hosts[0].id: link,
            hosts[1].id: HostInvite(server: "b.example", code: code),
        ]
        for other in [
            HostInvite(server: "invite.example.net", code: String(repeating: "0", count: 32)),
            HostInvite(server: "c.example", code: code),
        ] {
            XCTAssertEqual(hosts.inviteEnded(other) { held[$0] }, [])
        }
        XCTAssertEqual(hosts, before)

        // Whatever token the invite has by now.
        held[hosts[0].id]?.rejoin = Data(repeating: 1, count: 16)
        XCTAssertEqual(hosts.inviteEnded(link) { held[$0] }, [hosts[0].id])
        XCTAssertEqual(hosts.map(\.invite), [nil, .active])
        XCTAssertEqual(hosts.inviteEnded(held[hosts[1].id]!) { held[$0] }, [])
        XCTAssertEqual(hosts.map(\.invite), [nil, .ended])

        // Nothing was proven at an address such a host was given.
        hosts[1].address = "10.0.0.9"
        hosts[1].invite = .active
        _ = hosts.inviteEnded(held[hosts[1].id]!) { held[$0] }
        XCTAssertEqual(hosts[1].invite, .ended)
        XCTAssertEqual(InviteMark.ended.cardLine, String(localized: L10n.joinEnded))
        XCTAssertEqual(InviteMark.active.cardLine, String(localized: L10n.hostcardByInvite))
    }

    /// A saved host's pin is public, so a link that names it proves nothing: the token goes only
    /// with the very invite it came by, never to another server or under another code.
    func testOnlyTheInviteATokenCameByDialsWithIt() throws {
        let saved = couch(pq: pq)
        func dialed(server: String, code: String) throws -> HostInvite {
            let link = try DeepLink.parse(
                "punktfunk://invite/\(code)?server=\(server)&pq=\(pq)&name=Desk")
            guard case .join(let host, let invite) = resolve(link, hosts: [saved]) else {
                throw DeepLinkError.incompleteInvite
            }
            XCTAssertEqual(host.id, saved.id)
            XCTAssertEqual(invite.following(nil), invite)
            let token = Data(repeating: 1, count: 16)
            return invite.following(
                HostInvite(server: "invite.example.net", code: self.code, rejoin: token))
        }
        XCTAssertNil(try dialed(server: "b.example", code: code).rejoin)
        let other = try dialed(server: "invite.example.net", code: String(repeating: "0", count: 32))
        XCTAssertNil(other.rejoin)
        XCTAssertEqual(other.code, String(repeating: "0", count: 32))
        XCTAssertEqual(
            try dialed(server: "invite.example.net", code: code).rejoin,
            Data(repeating: 1, count: 16))
    }

    // MARK: - The steps

    private let shown = "4F2A 91C3 07BE D512"

    func testNothingIsDialedBeforeThePersonAgrees() throws {
        var join = InviteJoin(host: try invited(), link: link)
        XCTAssertEqual(join.step, .ask)
        join.left()
        join.returned()
        XCTAssertNil(join.attempt)
        join.join()
        XCTAssertEqual(join.step, .joining)
        let first = try XCTUnwrap(join.attempt)
        join.join() // a second press
        XCTAssertEqual(join.attempt, first)
        join.waiting(code: shown)
        XCTAssertEqual(join.step, .waiting(code: shown))
    }

    /// The way the code is sent: the app leaves the screen, is suspended, and comes back.
    func testAWaitTheBackgroundEndedDialsAgainOnReturn() throws {
        var join = InviteJoin(host: try invited(), link: link)
        join.join()
        join.waiting(code: shown)
        let first = join.attempt
        join.left()
        join.failed(PunktfunkClientError.connectFailed)
        XCTAssertEqual(join.step, .waiting(code: shown))
        XCTAssertEqual(join.attempt, first, "nothing is dialed from the background")
        join.returned()
        XCTAssertNotEqual(join.attempt, first)
        XCTAssertEqual(join.step, .waiting(code: shown), "the code stays on screen")

        // Its next failure has nothing to do with the background.
        join.failed(PunktfunkClientError.connectFailed)
        XCTAssertEqual(join.step, .failed(String(localized: L10n.errorHostTimeout), retry: true))
    }

    func testAWaitThatFailsAfterTheReturnDialsAgainOnce() throws {
        var join = InviteJoin(host: try invited())
        join.left()
        join.returned()
        let first = join.attempt
        join.failed(PunktfunkClientError.rejected(.approvalTimeout))
        XCTAssertTrue(join.isDialing)
        XCTAssertNotEqual(join.attempt, first)
        join.failed(PunktfunkClientError.rejected(.approvalTimeout))
        XCTAssertFalse(join.isDialing)
    }

    func testAStreamThatHadToEndInTheBackgroundIsJoinedAgain() throws {
        var join = InviteJoin(host: try invited())
        let first = join.attempt
        join.left()
        join.streamEndedAway()
        join.returned()
        XCTAssertNotEqual(join.attempt, first)
    }

    func testAVerdictIsShownWhereverTheAppWas() throws {
        for error in [
            PunktfunkClientError.rejected(.denied), .invite(.ended), .invite(.tooManyWaiting),
        ] {
            var join = InviteJoin(host: try invited())
            join.left()
            join.failed(error)
            XCTAssertFalse(join.isDialing, "\(error)")
        }
    }

    func testACardJoinsWithoutASheetUntilThereIsSomethingToRead() throws {
        var host = try invited()
        var join = InviteJoin(host: host)
        XCTAssertNotNil(join.attempt)
        XCTAssertFalse(join.isShown)
        join.waiting(code: shown)
        XCTAssertTrue(join.isShown)

        host.invite = .ended
        let over = InviteJoin(host: host)
        XCTAssertNil(over.attempt)
        XCTAssertEqual(over.step, .failed(String(localized: L10n.joinEnded), retry: false))

        // The redial of a stream runs already.
        let redial = InviteJoin(waitingFor: try invited(), code: shown)
        XCTAssertNil(redial.attempt)
        XCTAssertEqual(redial.step, .waiting(code: shown))
    }

    // MARK: - The endings

    func testEveryStatusHasItsSentence() {
        let endings: [(Int32, LocalizedStringResource, Bool)] = [
            (PUNKTFUNK_STATUS_INVITE_SERVER_UNREACHABLE.rawValue, L10n.joinServerUnreachable, true),
            (PUNKTFUNK_STATUS_INVITE_GONE.rawValue, L10n.joinHostAway, true),
            (PUNKTFUNK_STATUS_INVITE_ENDED.rawValue, L10n.joinEnded, false),
            (PUNKTFUNK_STATUS_INVITE_TOO_MANY_WAITING.rawValue, L10n.joinTooManyWaiting, true),
            (PUNKTFUNK_STATUS_INVITE_APP_OUTDATED.rawValue, L10n.joinAppOutdated, false),
            (PUNKTFUNK_STATUS_INVITE_SERVER_OUTDATED.rawValue, L10n.joinServerOutdated, false),
            (PUNKTFUNK_STATUS_INVITE_NO_PATH.rawValue, L10n.joinNoPath, true),
        ]
        XCTAssertEqual(endings.map(\.0), Array(-66 ... -60).reversed())
        for (status, sentence, retry) in endings {
            guard let why = InviteFailure(status: status) else { return XCTFail("\(status)") }
            let ending = InviteJoin.ending(PunktfunkClientError.invite(why))
            XCTAssertEqual(ending.sentence, String(localized: sentence))
            XCTAssertEqual(ending.retry, retry, "\(why)")
            // Without a join on screen the sentence stands alone too.
            XCTAssertEqual(
                ConnectOffer.failureMessage(
                    PunktfunkClientError.invite(why), hostName: "Desk", pinned: true,
                    requestAccess: false, callerRecovers: false),
                String(localized: sentence))
        }
        XCTAssertEqual(
            Set(InviteFailure.allCases.map(\.userMessage)).count, InviteFailure.allCases.count)
        XCTAssertNil(InviteFailure(status: PUNKTFUNK_STATUS_REJECTED_DENIED.rawValue))

        let denied = InviteJoin.ending(PunktfunkClientError.rejected(.denied))
        XCTAssertEqual(denied.sentence, HostRejection.denied.userMessage)
        XCTAssertFalse(denied.retry)
        XCTAssertTrue(InviteJoin.ending(PunktfunkClientError.rejected(.approvalTimeout)).retry)
    }

    /// A lost stream's redial goes on while the network is away, and stops at a verdict.
    func testALostStreamsRedialGoesOnThroughAPassingFailure() {
        func message(_ why: InviteFailure) -> String? {
            ConnectOffer.failureMessage(
                PunktfunkClientError.invite(why), hostName: "Desk", pinned: true,
                requestAccess: false, callerRecovers: true)
        }
        XCTAssertNil(message(.serverUnreachable))
        XCTAssertNil(message(.noPath))
        XCTAssertEqual(message(.ended), String(localized: L10n.joinEnded))
    }

    /// The operator compares the code the host lists, so the wait shows the one the host's answer
    /// came with, also when a redial's answer comes with another.
    func testAWaitShowsTheCodeItsAnswerCameWith() throws {
        var join = InviteJoin(host: try invited())
        join.waiting(code: shown)
        XCTAssertEqual(join.step, .waiting(code: shown))
        join.waiting(code: "31DE 4682 1F30 5872")
        XCTAssertEqual(join.step, .waiting(code: "31DE 4682 1F30 5872"))
        join.failed(PunktfunkClientError.rejected(.denied))
        let over = join.step
        join.waiting(code: shown)
        XCTAssertEqual(join.step, over, "a late answer to a wait that is over")
    }
}
