// HostOffers.resolve: a row per gate a host card applies to its acts.

import XCTest

@testable import PunktfunkKit

final class HostOffersTests: XCTestCase {
    private func host(paired: Bool = true, pick: Bool = false, remember: Bool = true) -> StoredHost {
        var host = StoredHost(name: "Desk", address: "10.0.0.2")
        if paired { host.pinnedSHA256 = Data(repeating: 0xAB, count: 32) }
        if pick { host.pickedProfile = ProfilePick(id: "p1", displayName: "Ada", remember: remember) }
        return host
    }

    private func offers(
        _ host: StoredHost, pinned: Bool = false, online: Bool = true, isDemo: Bool = false,
        canWake: Bool = false, profiles: Int = 0, vrReady: Bool = false
    ) -> HostOffers {
        HostOffers.resolve(
            host: host, pinned: pinned, online: online, isDemo: isDemo, canWake: canWake,
            profiles: profiles, vrReady: vrReady)
    }

    /// Start in VR needs a ready headset and a paired, answering host that says it offers VR, on
    /// the host's card and on a pinned one alike. The demo host never offers it.
    func testStartInVrNeedsAHostThatOffersItAndAReadyHeadset() {
        var vrHost = host()
        vrHost.offersVr = true
        var unpaired = host(paired: false)
        unpaired.offersVr = true
        for pinned in [false, true] {
            XCTAssertTrue(offers(vrHost, pinned: pinned, vrReady: true).contains(.vr))
            XCTAssertFalse(offers(vrHost, pinned: pinned, vrReady: false).contains(.vr))
            XCTAssertFalse(offers(host(), pinned: pinned, vrReady: true).contains(.vr))
            XCTAssertFalse(offers(vrHost, pinned: pinned, online: false, vrReady: true).contains(.vr))
            XCTAssertFalse(offers(vrHost, pinned: pinned, isDemo: true, vrReady: true).contains(.vr))
            XCTAssertFalse(offers(unpaired, pinned: pinned, vrReady: true).contains(.vr))
        }
    }

    /// VR is all a ready headset adds to a pinned card.
    func testAPinnedCardGainsOnlyVr() {
        var vrHost = host()
        vrHost.offersVr = true
        XCTAssertEqual(
            offers(vrHost, pinned: true, vrReady: true), [.browse, .speedTest, .sendLogs, .vr])
    }

    /// No headset, or no VR host: the acts are the ones a card offered before VR.
    func testWithoutVrTheActsAreUnchanged() {
        var vrHost = host()
        vrHost.offersVr = true
        XCTAssertEqual(offers(vrHost), offers(host()))
        XCTAssertEqual(offers(host(), vrReady: true), offers(host()))
    }

    /// A join opens no connection for the library, the speed test or the logs, and nothing wakes
    /// a host behind an invite. An ended one can't be joined at all.
    func testAHostBehindAnInviteOffersJoiningAndItsPage() {
        XCTAssertTrue(host().canConnect)
        for mark in [InviteMark.active, .ended] {
            var invited = host(pick: true)
            invited.offersVr = true
            invited.invite = mark
            XCTAssertEqual(
                offers(invited, canWake: true, profiles: 3, vrReady: true), [.details])
            XCTAssertEqual(offers(invited, online: false, canWake: true), [.details])
            XCTAssertEqual(offers(invited, pinned: true, vrReady: true), [])
            XCTAssertEqual(invited.canConnect, mark == .active)
            XCTAssertFalse(invited.hasLibrary)
        }
    }

    func testAPairedHostOffersItsPageLibraryAndDiagnostics() {
        XCTAssertEqual(
            offers(host()), [.browse, .speedTest, .sendLogs, .details, .power, .controller])
    }

    /// A pad session dials with the pinned identity and wakes nothing. A pinned card is a
    /// shortcut to a stream, and the demo host has no controllers to take.
    func testUseAsControllerNeedsAPairedHostThatAnswers() {
        XCTAssertTrue(offers(host()).contains(.controller))
        XCTAssertFalse(offers(host(paired: false)).contains(.controller))
        XCTAssertFalse(offers(host(), online: false, canWake: true).contains(.controller))
        XCTAssertFalse(offers(host(), isDemo: true).contains(.controller))
        XCTAssertFalse(offers(host(), pinned: true).contains(.controller))
    }

    /// The log upload needs a host that answers, as on every other client.
    func testSendLogsNeedsAnOnlineHost() {
        XCTAssertFalse(offers(host(), online: false).contains(.sendLogs))
        XCTAssertTrue(offers(host(), pinned: true).contains(.sendLogs))
    }

    /// Library, speed test and logs dial with the pinned identity.
    func testAnUnpairedHostWaitsForAPairing() {
        XCTAssertEqual(offers(host(paired: false)), [.details, .power])
    }

    func testAWakeNeedsAnOfflineHostItCanReach() {
        XCTAssertTrue(offers(host(), online: false, canWake: true).contains(.wake))
        XCTAssertFalse(offers(host(), online: true, canWake: true).contains(.wake))
        XCTAssertFalse(offers(host(), online: false, canWake: false).contains(.wake))
        XCTAssertTrue(offers(host(paired: false), online: false, canWake: true).contains(.wake))
    }

    /// As on the console: a remembered pick, or two profiles to choose from.
    func testSwitchProfileNeedsAChoiceOnAPairedHost() {
        XCTAssertTrue(offers(host(pick: true)).contains(.switchProfile))
        XCTAssertTrue(offers(host(), profiles: 2).contains(.switchProfile))
        XCTAssertFalse(offers(host()).contains(.switchProfile))
        XCTAssertFalse(offers(host(), profiles: 1).contains(.switchProfile))
        XCTAssertFalse(offers(host(pick: true, remember: false), profiles: 1).contains(.switchProfile))
        XCTAssertFalse(offers(host(paired: false, pick: true)).contains(.switchProfile))
    }

    func testTheDemoHostHasNoSpeedTestLogsOrProfiles() {
        XCTAssertEqual(offers(host(pick: true), isDemo: true), [.browse, .details, .power])
    }

    /// A pinned card is a shortcut: no page, power, wake or profile switch of its own.
    func testAPinnedCardCarriesNoHostActs() {
        XCTAssertEqual(
            offers(host(pick: true), pinned: true, online: false, canWake: true),
            [.browse, .speedTest])
        XCTAssertEqual(offers(host(paired: false), pinned: true), [])
    }

    func testAnUnavailableActionIsExplainedInTheHostsWords() {
        let busy = HostAction(
            id: "power.sleep", title: "Sleep", danger: true, available: false,
            unavailableReason: "Another device is streaming")
        XCTAssertEqual(HostOffers.route(action: busy), .explain("Another device is streaming"))
    }

    func testAnUnavailableActionWithoutAReasonGetsTheAppsSentence() {
        let action = HostAction(id: "power.sleep", title: "Sleep", available: false)
        XCTAssertEqual(
            HostOffers.route(action: action),
            .explain(L10n.hostcardActionUnavailableBody(action: action.label)))
    }

    func testADestructiveActionAsksFirst() {
        let restart = HostAction(id: "power.reboot", title: "Restart", danger: true)
        XCTAssertEqual(HostOffers.route(action: restart), .confirm)
        XCTAssertEqual(HostOffers.route(action: HostAction(id: "power.sleep", title: "Sleep")), .run)
    }
}
