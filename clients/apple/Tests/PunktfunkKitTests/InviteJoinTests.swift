// A join through an invite, from the link to the saved host: the router's verdict, what the store
// keeps and what stays out of it, the steps of the join, and the sentence of every ending.

import PunktfunkCore
import XCTest

@testable import PunktfunkKit

final class InviteJoinTests: XCTestCase {
    private let code = "abcdefghjkmnpqrs"
    private let fp = String(repeating: "c", count: 64)
    private let pq = String(repeating: "b1", count: 32)
    private var link: HostInvite { HostInvite(server: "invite.example.net", code: code) }

    private func deepLink(name: String = "Desk", pq: String? = nil) throws -> DeepLink {
        try DeepLink.parse(
            "punktfunk://invite/\(code)?server=invite.example.net&fp=\(fp)&pq=\(pq ?? self.pq)"
                + "&name=\(name)")
    }

    private func resolve(
        _ link: DeepLink, hosts: [StoredHost] = [], idle: Bool = true, browse: Bool = false
    ) -> DeepLinkRouter.Outcome {
        DeepLinkRouter.resolve(
            link: link, hosts: hosts, catalog: PresetCatalog(presets: []),
            session: .init(isIdle: idle), browse: browse)
    }

    /// The host of `link` as the router hands it to the join screen.
    private func invited(hosts: [StoredHost] = []) throws -> StoredHost {
        let saved = hosts.first { $0.pinnedSHA256 == Data(hexString: fp) }
        return try XCTUnwrap(StoredHost.invited(by: deepLink(), saved: saved))
    }

    // MARK: - The link

    func testAnInviteLinkAsksWithBothPins() throws {
        guard case .join(let host, let invite) = resolve(try deepLink()) else { return XCTFail() }
        XCTAssertEqual(invite, link)
        XCTAssertEqual(host.name, "Desk")
        XCTAssertEqual(host.address, "")
        XCTAssertEqual(host.pinnedSHA256, Data(hexString: fp))
        XCTAssertEqual(host.pqPin, PQPin(sha256: Data(hexString: pq)!, confirmed: true))
        XCTAssertEqual(host.invite, .active)
    }

    func testAnInviteLinkRefuses() throws {
        var saved = StoredHost(name: "Desk", address: "10.0.0.2", pinnedSHA256: Data(hexString: fp))
        saved.pqPin = PQPin(sha256: Data(repeating: 9, count: 32), confirmed: true)
        XCTAssertEqual(
            resolve(try deepLink(), hosts: [saved]), .notice(L10n.linkPinConflict(host: "Desk")))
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
    }

    /// The shared JSON says only that there is an invite: the widgets read it.
    func testTheStoreKeepsTheMarkAlone() throws {
        var hosts: [StoredHost] = []
        let id = hosts.joined(try invited(), name: "Desk")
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
        let id = hosts.joined(try invited(), name: "Alex's PC")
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

    func testAnEndedInviteLeavesAHostWithAnAddressToItsAddress() throws {
        var hosts = [
            StoredHost(name: "Desk", address: "10.0.0.2", pinnedSHA256: Data(hexString: fp))
        ]
        // Nothing to end before the host was joined through one.
        hosts.inviteEnded(hosts[0].id)
        XCTAssertNil(hosts[0].invite)
        _ = hosts.joined(try invited(hosts: hosts), name: "Desk")
        XCTAssertEqual(hosts.map(\.invite), [.active])
        XCTAssertEqual(hosts[0].address, "10.0.0.2")
        hosts.inviteEnded(hosts[0].id)
        XCTAssertNil(hosts[0].invite)

        hosts = []
        hosts.inviteEnded(hosts.joined(try invited(), name: ""))
        XCTAssertEqual(hosts[0].invite, .ended)
        XCTAssertEqual(InviteMark.ended.cardLine, String(localized: L10n.joinEnded))
        XCTAssertEqual(InviteMark.active.cardLine, String(localized: L10n.hostcardByInvite))
    }

    func testANewerLinkKeepsTheRejoinToken() {
        let token = Data(repeating: 1, count: 16)
        let newer = HostInvite(server: "b.example", code: "0000000000000000")
        let held = HostInvite(server: "a.example", code: code, rejoin: token)
        XCTAssertEqual(
            newer.following(held),
            HostInvite(server: "b.example", code: "0000000000000000", rejoin: token))
        XCTAssertEqual(newer.following(nil), newer)
    }

    // MARK: - The steps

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
        join.waiting()
        XCTAssertEqual(join.step, .waiting)
    }

    /// The way the code is sent: the app leaves the screen, is suspended, and comes back.
    func testAWaitTheBackgroundEndedDialsAgainOnReturn() throws {
        var join = InviteJoin(host: try invited(), link: link)
        join.join()
        join.waiting()
        let first = join.attempt
        join.left()
        join.failed(PunktfunkClientError.connectFailed)
        XCTAssertEqual(join.step, .waiting)
        XCTAssertEqual(join.attempt, first, "nothing is dialed from the background")
        join.returned()
        XCTAssertNotEqual(join.attempt, first)
        XCTAssertEqual(join.step, .waiting, "the code stays on screen")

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
        join.waiting()
        XCTAssertTrue(join.isShown)

        host.invite = .ended
        let over = InviteJoin(host: host)
        XCTAssertNil(over.attempt)
        XCTAssertEqual(over.step, .failed(String(localized: L10n.joinEnded), retry: false))

        // The redial of a stream runs already.
        let redial = InviteJoin(waitingFor: try invited())
        XCTAssertNil(redial.attempt)
        XCTAssertEqual(redial.step, .waiting)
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

    func testAJoinShowsTheCodeOfTheCertificateItPresents() throws {
        let (p256, mlDsa87) = (try generateIdentity(), try generateIdentityMLDSA87())
        XCTAssertNotEqual(p256.deviceCode, mlDsa87.deviceCode)
        XCTAssertEqual(
            ClientIdentity.waitingCode(byInvite: true, p256: p256, mlDsa87: mlDsa87),
            mlDsa87.deviceCode)
        XCTAssertEqual(
            ClientIdentity.waitingCode(byInvite: false, p256: p256, mlDsa87: mlDsa87),
            p256.deviceCode)
        // Never the other one's: the operator would compare a code the host doesn't show.
        XCTAssertNil(ClientIdentity.waitingCode(byInvite: true, p256: p256, mlDsa87: nil))
    }
}
