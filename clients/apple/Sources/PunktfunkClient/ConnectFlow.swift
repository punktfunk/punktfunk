// The connect, trust and wake flow behind every host tap, link and shelf. ContentView builds one
// per use over its side's model, prompts and `Life`, and the window's stores; the prompts' state
// stays in the `Side`.
//
// Ways to establish trust on first contact: the TOFU prompt (the certificate's fingerprint over the
// live-but-blurred stream, compared with the host's; only for a host advertising pair=optional),
// the PIN pairing ceremony (verifies both sides at once), or — for a host that requires pairing —
// delegated approval ("Request Access": a plain identified connect the host parks until the operator
// approves this device in its console, no PIN). Once pinned, reconnects are silent and a changed
// host identity refuses to connect.

import Foundation
import PunktfunkKit
import SwiftUI

@MainActor
struct ConnectFlow {
    let model: SessionModel
    let store: HostStore
    let presets: PresetStore
    let discovery: HostDiscovery
    let waker: HostWaker
    let life: Life
    /// Auto-wake on connect (Settings → General). On: a dial to an offline saved host fires
    /// Wake-on-LAN up front and falls into the "Waking…" wait if the dial fails. The explicit
    /// "Wake Host" action is unaffected either way.
    @Binding var autoWake: Bool
    /// A fresh `pair=required`/unknown host the user tapped: drives the choice between no-PIN
    /// delegated approval ("Request Access") and the SPAKE2 PIN ceremony.
    @Binding var approvalChoice: ApprovalRequest?
    /// A delegated-approval connect is in flight (host parks it until the operator approves):
    /// drives the cancelable "Waiting for approval" prompt and the pin-as-paired on success.
    @Binding var awaitingApproval: ApprovalRequest?
    /// The join through an invite that this side is at. `SideView` runs `dial(_:)` for each of
    /// its attempts.
    @Binding var join: InviteJoin?
    /// The profile picker a connect is waiting on.
    @Binding var profileAsk: ProfileAsk?
    /// The wait for the picked profile's seat to come up.
    @Binding var seatWait: SeatWait?
    /// The password prompt of a profile on a person's own account, or a locked one's PIN prompt.
    @Binding var unlockAsk: UnlockAsk?
    /// "Play on this device instead?", for a profile the host says is in use.
    @Binding var takeOverAsk: TakeOverAsk?

    /// What a side's flow keeps between taps, since a `ConnectFlow` lives for one use.
    @MainActor @Observable
    final class Life {
        /// A tap's profile ask. `late`: unanswered past the grace, so the takeover names its host.
        struct Asking {
            let id = UUID()
            let hostID: StoredHost.ID
            let hostName: String
            var late = false
        }

        /// False while the side is gone: work begun before then never dials for its model.
        private(set) var isOpen = true
        /// A tap's profile ask is running: another tap does nothing until it answers. Cancel
        /// clears it, and its answer then dials nothing.
        var asking: Asking?

        func close() { isOpen = false }
        /// The side's view is back with the same state: its taps must work again.
        func open() { isOpen = true }
    }

    /// Which profile a connect plays as.
    enum ProfileChoice {
        /// Ask the paired host first; `link` is a link's `as=`, which wins for this connect.
        case ask(link: String? = nil)
        /// Already decided (the console's own picker): dial with this id, nil sends none, with
        /// the password the console's prompt typed and its answer to the take-over question.
        /// `console` takes back what the console asks.
        case send(
            String?, unlock: ProfileUnlock? = nil, takeOver: Bool = false,
            console: ConsoleDial? = nil)
    }

    /// What a dial the console issued reports to the console instead of the app's own prompts.
    struct ConsoleDial {
        /// The host closed with `ProfileLocked` and this sentence: the console's prompt reopens.
        let locked: @MainActor (String?) -> Void
        /// The host holds the unlock dial while the profile's desktop starts.
        let starting: @MainActor () -> Void
    }

    /// The profile a dial plays as, and what opens it. `prompts`: a `ProfileLocked` close opens
    /// the prompt rather than an error; `console` sends it to the console's instead. `controller`:
    /// the dial, and any after a refusal, is a pad session's.
    struct ProfileDial {
        var id: String?
        var name: String?
        /// What its listed row asked for, should the list not answer after a refusal.
        var need = UnlockNeed.password
        var unlock: ProfileUnlock?
        /// Every dial of this connect ends the other device's stream.
        var takeOver = false
        var prompts = false
        var console: ConsoleDial?
        var controller = false
    }

    /// `preset` is this connect's one-off pick ("Connect with ▸", a pinned card, a link's
    /// `preset=`). `.inherit` — the default, and what a plain card tap passes — falls through to
    /// the host's binding. A one-off NEVER rebinds the host: rebinding is always an explicit act
    /// in the edit sheet (design §5.2). `fromLink`: a pairing on the way resumes this connect.
    /// `linkPins`: the certificates the link names, for a host no advert speaks for.
    /// `ConnectPlan.door` picks the way in. A host with an invite is joined through it: no wake,
    /// no trust question and no profile list, which all need its address.
    ///
    /// `controller` makes this device a controller for the host instead (`connectController` of
    /// the model). Only a paired host is dialed for it, and nothing starts there: no host and no
    /// profile's desktop is woken, and the host says so when that desktop isn't running.
    func connect(
        _ host: StoredHost, launchID: String? = nil,
        preset: PresetSelection = .inherit, allowTofu: Bool? = nil,
        fromLibrary: Bool = false, profile: ProfileChoice = .ask(), fromLink: Bool = false,
        linkPins: HostPins? = nil, controller: Bool = false
    ) {
        guard life.isOpen, life.asking == nil else { return }
        guard host.invite == nil else {
            guard !model.isBusy, !controller else { return }
            let profileID: String? = switch profile {
            case .ask(let link): link
            case .send(let id, _, _, _): id
            }
            join = InviteJoin(
                host: host, launchID: launchID, preset: preset, profileID: profileID)
            return
        }
        let door = ConnectPlan.door(
            pinned: host.pinnedSHA256 != nil, allowTofu: controller ? false : allowTofu,
            advertsTofu: discovery.hosts.contains { host.matches($0) && $0.allowsTofu },
            pins: store.hosts.pins(for: host, stated: stated(host, link: linkPins)),
            fromLink: fromLink,
            isDemo: DemoMode.isDemo(host))
        switch door {
        case .approvalChoice(let pins, let resumes):
            var then: (@MainActor (StoredHost) -> Void)?
            if resumes {
                let flow = self
                then = { pinned in
                    flow.connect(
                        pinned, launchID: launchID, preset: preset,
                        fromLibrary: fromLibrary, profile: profile, controller: controller)
                }
            }
            approvalChoice = ApprovalRequest(host: host, pins: pins, thenConnect: then)
        case .dial(let allowTofu, let asksProfile):
            // Before the profile list, so a sleeping host boots while it is asked.
            if !controller { sendAutoWake(host) }
            let dial: @MainActor (ProfileDial) -> Void = { profile in
                var profile = profile
                profile.controller = controller
                startSession(
                    host, launchID: launchID, preset: preset, allowTofu: allowTofu,
                    fromLibrary: fromLibrary, profile: profile)
            }
            switch profile {
            case .send(let id, let unlock, let takeOver, let console):
                // The console asks for the password itself. Only a pinned host is sent one.
                dial(ProfileDial(
                    id: id, unlock: allowTofu ? nil : unlock, takeOver: takeOver,
                    console: console))
            case .ask(let link) where asksProfile:
                askProfile(host, link: link, startsSeat: !controller, go: dial)
            case .ask: dial(ProfileDial())
            }
        }
    }

    /// Dial the attempt a join is at: a card's to the host's record as it is now, a link's with the
    /// link's own invite. Nothing is stored before the host lets this device in.
    func dial(_ join: InviteJoin) {
        startSessionDirect(
            join.link == nil ? store.hosts.first { $0.id == join.host.id } ?? join.host : join.host,
            invite: join.link, launchID: join.launchID, preset: join.preset, allowTofu: false,
            profile: ProfileDial(id: join.profileID))
    }

    /// Cancel on the join's sheet, or a swipe: ends its dial, and the wait with it.
    func cancelJoin() {
        let dialing = join?.isDialing == true
        join = nil
        if dialing { model.disconnect() }
    }

    /// Ask the host who is playing, then run `go` with the profile to dial as and what opens it.
    /// An ask slower than the grace raises the connect takeover; its Cancel drops the answer.
    /// `ConnectPlan.afterProfiles` decides what follows the list, `HostProfiles.takeOver` whether
    /// the player is asked before the dial. The picker saves its pick only
    /// with Remember on, and forgets the saved one without, as the console's does. Without
    /// `startsSeat` the pick is dialed as it stands: the host refuses one that isn't running.
    private func askProfile(
        _ host: StoredHost, link: String?, startsSeat: Bool = true,
        go: @escaping @MainActor (ProfileDial) -> Void
    ) {
        let saved = (store.hosts.first { $0.id == host.id } ?? host).pickedProfile
        let ask = Life.Asking(hostID: host.id, hostName: host.displayName)
        life.asking = ask
        Task { @MainActor in
            // The console's grace: a list faster than this opens its sheet without a flash.
            try? await Task.sleep(nanoseconds: 250_000_000)
            if life.asking?.id == ask.id { life.asking?.late = true }
        }
        Task { @MainActor in
            let answer = await ProfileFetch.list(host, within: ProfileFetch.wait)
            guard life.asking?.id == ask.id else { return }
            // Down in the same turn as any sheet below, so none opens over the takeover.
            life.asking = nil
            guard life.isOpen else { return }
            let rows = answer.rows
            let unlocked: @MainActor (String?, Bool) -> Void = { id, takeOver in
                guard let row = rows?.first(where: { $0.id == id }) else {
                    go(ProfileDial(id: id, prompts: true))
                    return
                }
                unlock(host, row) { unlock in
                    go(ProfileDial(
                        id: id, name: row.displayName, need: row.unlock, unlock: unlock,
                        takeOver: takeOver, prompts: true))
                }
            }
            // The question comes before the seat is woken or dialed. A pad session holds no
            // screen, so it takes nothing over.
            let settle: @MainActor (String?, Bool) -> Void = { id, afterSheet in
                let run: @MainActor (Bool, Bool) -> Void = { takeOver, afterSheet in
                    settleSeat(
                        host, rows: startsSeat ? rows : nil, id: id, afterSheet: afterSheet
                    ) { unlocked($0, takeOver) }
                }
                guard startsSeat, let row = rows?.first(where: { $0.id == id }),
                      let body = HostProfiles.takeOver(row).question
                else { return run(false, afterSheet) }
                Task { @MainActor in
                    // The picker may still be closing, and an alert shown over it drops.
                    if afterSheet { try? await Task.sleep(nanoseconds: 400_000_000) }
                    takeOverAsk = TakeOverAsk(body: body) { run(true, true) }
                }
            }
            switch ConnectPlan.afterProfiles(
                rows: rows, failed: answer.failed, saved: saved, link: link)
            {
            case .dial(let id, let name):
                go(ProfileDial(id: id, name: name, prompts: true))
            case .settle(let id, let remember):
                store.setProfile(host.id, remember)
                settle(id, false)
            case .pick(let rows, let saved, let gone):
                profileAsk = ProfileAsk(
                    host: host, content: .choose(rows, saved: saved, gone: gone), connects: true,
                    pick: { pick in
                        guard let pick else { return }
                        store.setProfile(host.id, pick.remember ? pick : nil)
                        settle(pick.id, true)
                    })
            }
        }
    }

    /// Run `then` with what opens `row`: nothing, its key, or the password or PIN the player
    /// typed. A cancelled prompt runs nothing. An unpinned host gets no unlock.
    private func unlock(
        _ host: StoredHost, _ row: ListedProfile,
        then: @escaping @MainActor (ProfileUnlock?) -> Void
    ) {
        guard row.unlock != .none, let unlocker = unlocker(for: host) else {
            then(nil)
            return
        }
        let prompt = unlockPrompt(host, row, unlocker: unlocker)
        Task { @MainActor in
            if case .dial(let unlock) = await unlocker.before(row, prompt: prompt) { then(unlock) }
        }
    }

    /// After a `ProfileLocked` close: the profile's fresh row picks the key or the prompt, which
    /// shows the host's sentence; then the dial again. A list that doesn't answer leaves the
    /// row the dial knew. False when there is nothing to prompt for: the caller shows the error.
    private func reprompt(
        _ host: StoredHost, _ profile: ProfileDial, said: String?,
        dial: @escaping @MainActor (ProfileDial) -> Void
    ) -> Bool {
        guard profile.prompts, let id = profile.id, let unlocker = unlocker(for: host) else {
            return false
        }
        let sent = profile.unlock != nil
        Task { @MainActor in
            let answer = await ProfileFetch.list(host, within: ProfileFetch.wait)
            guard life.isOpen else { return }
            let row = answer.rows?.first { $0.id == id }
                ?? ListedProfile(id: id, displayName: profile.name ?? id, unlock: profile.need)
            let prompt = unlockPrompt(host, row, unlocker: unlocker)
            guard case .dial(let unlock) = await unlocker.refused(
                row, sent: sent, said: said, prompt: prompt)
            else { return }
            var next = profile
            next.need = row.unlock
            next.unlock = unlock
            dial(next)
        }
        return true
    }

    /// The key and prompt rules for `host`: only a pinned host is sent an unlock.
    private func unlocker(for host: StoredHost) -> ProfileUnlocker? {
        guard let pin = host.pinnedSHA256,
              case .success(let target) = MgmtTarget.make(host: host)
        else { return nil }
        #if os(tvOS)
        let keys: (any UnlockKeys)? = nil
        #else
        let keys: (any UnlockKeys)? = EnclaveUnlockKeys()
        #endif
        return ProfileUnlocker(
            keys: keys, host: pin,
            device: (try? ClientIdentityStore.shared.load())?.identity.fingerprint,
            pqDevice: (try? ClientIdentityStore.postQuantum.load())?.identity.fingerprint,
            hostName: host.displayName
        ) { id in
            try await LibraryClient.unlockChallenge(id: id, on: target)
        }
    }

    /// Shows `row`'s prompt, its password or its PIN, and answers what the player entered.
    private func unlockPrompt(
        _ host: StoredHost, _ row: ListedProfile, unlocker: ProfileUnlocker
    ) -> ProfileUnlocker.Prompt {
        let ask = $unlockAsk
        let (hostName, switchTitle) = (host.displayName, unlocker.switchTitle)
        let (name, pin) = (row.displayName, row.unlock.pin)
        return { error in
            await withCheckedContinuation { done in
                Task { @MainActor in
                    // A picker or seat sheet may still be closing, and a sheet shown over it drops.
                    try? await Task.sleep(nanoseconds: 400_000_000)
                    ask.wrappedValue = UnlockAsk(
                        hostName: hostName, profileName: name, pin: pin, error: error,
                        switchTitle: switchTitle
                    ) { done.resume(returning: $0) }
                }
            }
        }
    }

    /// Run `go` with `id` once its seat can take the connect: now for a profile without a seat
    /// or one that is up, after a wake and a wait for one that is not, never for one that
    /// can't play. `afterSheet`: the picker is still closing, so a sheet or alert waits for it.
    private func settleSeat(
        _ host: StoredHost, rows: [ListedProfile]?, id: String?, afterSheet: Bool = false,
        go: @escaping @MainActor (String?) -> Void
    ) {
        guard let id, let row = rows?.first(where: { $0.id == id }) else {
            go(id)
            return
        }
        let gate = HostProfiles.seatGate(row)
        if gate == .dial {
            go(id)
            return
        }
        Task { @MainActor in
            if afterSheet { try? await Task.sleep(nanoseconds: 400_000_000) }
            switch gate {
            case .dial: go(id)
            case .refuse(let line): model.errorMessage = line
            case .wake, .wait: waitForSeat(host, row, wake: gate == .wake, go: go)
            }
        }
    }

    /// The sheet while a seat comes up: wake it when stopped, then read the list every 2 s, each
    /// read stepped by `ConnectPlan.seatStep`. Closing the sheet cancels; there is no timeout.
    private func waitForSeat(
        _ host: StoredHost, _ first: ListedProfile, wake: Bool,
        go: @escaping @MainActor (String?) -> Void
    ) {
        var detail: String?
        if case .wait(let line) = HostProfiles.seatGate(first) { detail = line }
        let wait = SeatWait(title: HostProfiles.wakingLine(first.displayName), detail: detail)
        seatWait = wait
        wait.task = Task { @MainActor in
            if wake {
                do {
                    try await ProfileFetch.wake(host, id: first.id)
                } catch {
                    // A cancelled wait says nothing and leaves a newer wait's sheet alone.
                    guard !Task.isCancelled, seatWait === wait else { return }
                    seatWait = nil
                    model.errorMessage = LibraryClient.wakeFailedLine(first.displayName, error)
                    return
                }
            }
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 2_000_000_000)
                let answer = await ProfileFetch.list(host, within: ProfileFetch.wait)
                // The sheet or its window closed meanwhile: that is Cancel.
                guard !Task.isCancelled, seatWait === wait, life.isOpen else { return }
                switch ConnectPlan.seatStep(rows: answer.rows, failed: answer.failed, id: first.id) {
                case .dial:
                    seatWait = nil
                    go(first.id)
                    return
                case .refuse(let line):
                    seatWait = nil
                    model.errorMessage = line
                    return
                case .keepWaiting(let detail): wait.detail = detail
                case .retry: continue
                }
            }
        }
    }

    /// Resolve the stream mode + input prefs and hand off to the session model. The gamepad-type
    /// setting resolves NOW (Automatic → match the active physical controller): the host's virtual
    /// pad backend is fixed per session. Only the first dial carries the profile's unlock; the
    /// waker's redial goes without it.
    private func startSession(
        _ host: StoredHost, launchID: String? = nil,
        preset: PresetSelection = .inherit,
        allowTofu: Bool, fromLibrary: Bool = false, profile: ProfileDial = ProfileDial()
    ) {
        var redial = profile
        redial.unlock = nil
        // Dial the record as it stands NOW: a host that came back on a new DHCP lease was re-keyed
        // by the reachability check while we waited, and the value captured here is then stale.
        let go = {
            startSessionDirect(
                store.hosts.first { $0.id == host.id } ?? host,
                launchID: launchID, preset: preset, allowTofu: allowTofu,
                fromLibrary: fromLibrary, profile: redial)
        }
        // A host the probe calls down still gets the dial first: a routed host (VPN, another
        // subnet) answers without advertising. The tap already sent the magic packet, so only a
        // failed dial falls into the visible "Waking…" wait, which redials once it answers.
        // A pad session wakes nothing.
        if wakesFirst(host), !profile.controller {
            discovery.start() // so the wake-wait can pick up a host that moved address
            startSessionDirect(
                host, launchID: launchID, preset: preset, allowTofu: allowTofu,
                fromLibrary: fromLibrary, profile: profile,
                onUnreachable: {
                    waker.start(
                        host: host, connectsAfter: true, macs: host.wakeMacs, lastIP: host.address,
                        isOnline: { await store.isReachable(host, discovery: discovery) },
                        onOnline: go)
                })
        } else {
            startSessionDirect(
                store.hosts.first { $0.id == host.id } ?? host,
                launchID: launchID, preset: preset, allowTofu: allowTofu,
                fromLibrary: fromLibrary, profile: profile)
        }
    }

    /// The actual dial, reached directly or from the waker once a woken host answers. It first
    /// learns what a live advert of the host publishes. A host with no pin whose advert has gone
    /// since the tap gets the approval choice, because a dial without a fingerprint would save it
    /// under one that no advert matches. `onUnreachable` hands a plain connect failure back to the
    /// caller (the wake-wait fallback) instead of the error alert. A dial the console issued hands
    /// a `ProfileLocked` close and an unlock's wait back to the console. A pad session's dial asks
    /// for no picture, so it takes the settings and the profile alone.
    private func startSessionDirect(
        _ host: StoredHost, invite: HostInvite? = nil, launchID: String? = nil,
        preset: PresetSelection = .inherit,
        allowTofu: Bool, fromLibrary: Bool = false, profile: ProfileDial = ProfileDial(),
        redialed: Bool = false,
        onUnreachable: (@MainActor () -> Void)? = nil
    ) {
        let profileID = profile.id
        learnAdvert(of: host)
        let stated = stated(host)
        guard host.pinnedSHA256 != nil || host.invite != nil || stated != nil else {
            approvalChoice = ApprovalRequest(host: host, pins: nil)
            return
        }
        launchOverrides(host, launchID, as: profileID) { overrides in
            guard life.isOpen else { return }
            // THE resolution point (design §4.4): the globals plus this connect's preset, once,
            // here, then the host's overrides for the game. The model latches the result for the
            // whole session, so nothing downstream can apply a preset to half of it.
            var effective = EffectiveSettings.resolve(
                host: host, selection: preset, launch: launchID, catalog: presets.catalog)
            if let hdr = overrides?.hdr { effective.hdrEnabled = hdr }
            if let pad = overrides?.gamepad.flatMap(PunktfunkConnection.GamepadType.init(name:)) {
                effective.gamepadType = Int(pad.rawValue)
            }
            let gamepad = GamepadManager.shared.resolveType(
                setting: PunktfunkConnection.GamepadType(
                    rawValue: UInt32(clamping: effective.gamepadType)) ?? .auto)
            let onProfileUnknown: @MainActor () -> Bool = {
                // One re-dial when the list still has the profile: a seat host refused a stale
                // seat. Otherwise forget the pick, so the next connect asks.
                guard !redialed, let profileID else {
                    store.setProfile(host.id, nil)
                    return false
                }
                Task { @MainActor in
                    let answer = await ProfileFetch.list(host, within: ProfileFetch.wait)
                    guard life.isOpen else { return }
                    guard case .listed(let rows?) = answer,
                          rows.contains(where: { $0.id == profileID }) else {
                        store.setProfile(host.id, nil)
                        model.errorMessage = L10n.dialHostReason(
                            host: host.displayName,
                            reason: HostRejection.profileUnknown.userMessage)
                        return
                    }
                    // A pad session starts no seat.
                    settleSeat(host, rows: profile.controller ? nil : rows, id: profileID) { id in
                        var next = profile
                        next.id = id
                        next.unlock = nil
                        startSessionDirect(
                            store.hosts.first { $0.id == host.id } ?? host,
                            launchID: launchID, preset: preset, allowTofu: allowTofu,
                            fromLibrary: fromLibrary, profile: next, redialed: true,
                            onUnreachable: onUnreachable)
                    }
                }
                return true
            }
            let onProfileLocked: @MainActor (String?) -> Bool = { said in
                if let console = profile.console {
                    console.locked(said)
                    return true
                }
                return reprompt(host, profile, said: said) { next in
                    startSessionDirect(
                        store.hosts.first { $0.id == host.id } ?? host,
                        launchID: launchID, preset: preset, allowTofu: allowTofu,
                        fromLibrary: fromLibrary, profile: next, redialed: redialed,
                        onUnreachable: onUnreachable)
                }
            }
            let elsewhere: @MainActor () async -> StoredHost? = {
                await store.elsewhere(host, discovery: discovery)
            }
            if profile.controller {
                model.connectController(
                    to: host, effective: effective, gamepad: gamepad, profileID: profileID,
                    onProfileUnknown: onProfileUnknown, unlock: profile.unlock,
                    onUnlockPending: profile.console?.starting, onProfileLocked: onProfileLocked,
                    elsewhere: elsewhere)
                return
            }
            model.connect(
                to: host,
                stated: stated,
                invite: invite,
                effective: effective,
                gamepad: gamepad,
                overrides: overrides,
                launchID: launchID,
                profileID: profileID,
                // Where this session goes back to when it ends: the shelf it started from — the
                // host's own, or the pinned card whose preset it is using. nil for a connect that
                // did NOT come off a shelf, which is what keeps a plain host-list connect ending on
                // the host list.
                shelf: host.invite == nil && (launchID != nil || fromLibrary)
                    ? LibraryTarget(host: host, preset: preset) : nil,
                allowTofu: allowTofu,
                autoWake: autoWake && host.invite == nil,
                onProfileUnknown: onProfileUnknown,
                unlock: profile.unlock,
                onUnlockPending: profile.console?.starting,
                onProfileLocked: onProfileLocked,
                elsewhere: elsewhere,
                onUnreachable: onUnreachable)
        }
    }

    /// Runs `go` with the launched game's overrides: a tile's entry at once (the hold mounts in
    /// this turn), else the catalog cached for `profile`, the one this connect plays as, once
    /// read. A title never fetched here gets nil and dials without overrides; the host still
    /// lowers the mode and swaps the pad.
    private func launchOverrides(
        _ host: StoredHost, _ launchID: String?, as profile: String?,
        go: @escaping @MainActor (GameOverrides?) -> Void
    ) {
        guard let launchID else { return go(nil) }
        if let entry = LaunchedEntry.peek(launchID) { return go(entry.overrides) }
        guard let cache = LibraryCache.shared else { return go(nil) }
        Task { @MainActor in
            let cached = await cache.load(hostID: host.id.uuidString, profile: profile)
            go(cached?.games.first { $0.id == launchID }?.overrides)
        }
    }

    /// Before every dial: refresh the MACs, OS chain and management port a live advert of `host`
    /// publishes, so a later wake has a target and the library keeps working once this device no
    /// longer sees the advert (VPN, routed subnet, multicast-dead Wi-Fi).
    private func learnAdvert(of host: StoredHost) {
        guard let live = discovery.hosts.first(where: { host.matches($0) }) else { return }
        store.updateMacs(host.id, macs: live.macAddresses)
        store.updateOsChain(host.id, chain: live.osChain)
        store.updateMgmtPort(host.id, port: live.mgmtPort)
    }

    /// Auto-wake's magic packet, once per tap. A live advert is no reason to hold it back: a
    /// sleeping host keeps advertising for up to 75 minutes. The send blocks, so it runs off-main.
    private func sendAutoWake(_ host: StoredHost) {
        guard wakesFirst(host) else { return }
        let (macs, ip) = (host.wakeMacs, host.address)
        DispatchQueue.global(qos: .userInitiated).async {
            PunktfunkConnection.wakeOnLAN(macs: macs, lastKnownIP: ip)
        }
    }

    private func wakesFirst(_ host: StoredHost) -> Bool {
        WakePolicy.wakesFirst(
            host.wakeMacs, autoWake: autoWake, probedOnline: store.probedOnline.contains(host.id))
    }

    /// The no-PIN delegated-approval flow: ask the host, which parks the request until the
    /// operator approves it in the console. The connect takeover is up until the host asked its
    /// operator, then the "Waiting for approval" prompt with the code the operator sees; both can
    /// be cancelled. Approval pins the host as paired and streams only for a link. `req.pins` hold
    /// the host to its certificate during the long wait; a typed host has none and pairs by PIN,
    /// so it goes back to the choice, which then offers only that.
    func requestAccess(_ req: ApprovalRequest) {
        guard !model.isBusy else { return }
        guard let pins = req.pins else {
            approvalChoice = req
            return
        }
        store.keep(req.host)
        awaitingApproval = req
        let (store, model, awaiting) = (store, model, $awaitingApproval)
        let choice = $approvalChoice
        let (address, port) = (req.host.address, req.host.port)
        Task { @MainActor in
            let result = await Task.detached(priority: .userInitiated) {
                Result {
                    try PunktfunkKit.requestAccess(
                        host: address, port: port,
                        identity: ClientIdentityStore.shared.loadForPairing(),
                        pq: ClientIdentityStore.postQuantum.loadForPairing(), pins: pins,
                        name: DeviceName.current,
                        onPending: { code in
                            Task { @MainActor in
                                guard awaiting.wrappedValue?.token == req.token else { return }
                                awaiting.wrappedValue?.deviceCode = code
                            }
                        })
                }
            }.value
            // Cancelled, or a later request owns the prompt.
            guard awaiting.wrappedValue?.token == req.token else { return }
            awaiting.wrappedValue = nil
            switch result {
            case .success(let paired):
                var pinned = req.host
                (pinned.pinnedSHA256, pinned.pqPin) = (paired.fingerprint, paired.pqPin)
                // The record that holds the pin now, which is another when this one folded.
                let kept = store.pin(
                    req.host.id, fingerprint: paired.fingerprint, pqPin: paired.pqPin)
                req.thenConnect?(kept ?? pinned)
            case .failure(let error):
                let why = ConnectOffer.failureMessage(
                    error, hostName: req.host.displayName, pinned: false, requestAccess: true,
                    callerRecovers: false)
                // The host takes a PIN from this device: back to the choice, which offers only
                // that now, under the host's words.
                switch error {
                case PunktfunkClientError.rejected(.pairingNotArmed, _),
                     PunktfunkClientError.rejected(.pairAgain, _):
                    choice.wrappedValue = ApprovalRequest(
                        host: req.host, pins: nil, thenConnect: req.thenConnect, said: why)
                default: model.errorMessage = why
                }
            }
        }
    }

    /// Cancel on the approval wait: a wait the dial raised ends that dial. A request-access wait
    /// only closes; `requestAccess` drops its late answer.
    func cancelApproval(_ req: ApprovalRequest) {
        guard req.viaDial, model.phase == .connecting else { return }
        model.disconnect()
    }

    /// Cancel on the connect takeover, this app's or the console's: drops a card's join, and the
    /// profile ask or the request for access it covers, else ends the dial.
    func cancelConnect() {
        join = nil
        if life.asking != nil {
            life.asking = nil
        } else if awaitingApproval?.viaDial == false {
            awaitingApproval = nil
        } else {
            model.disconnect()
        }
    }

    /// Explicit wake-only (a host card's or the library's "Wake Host"): fire the packet and wait
    /// for the host to come online, then run `onOnline`, but don't connect.
    func wakeOnly(_ host: StoredHost, onOnline: @escaping () -> Void = {}) {
        guard WakePolicy.canWake(host.wakeMacs) else { return }
        discovery.start()
        waker.start(
            host: host, connectsAfter: false, macs: host.wakeMacs, lastIP: host.address,
            isOnline: { await store.isReachable(host, discovery: discovery) }, onOnline: onOnline)
    }

    /// Tap a discovered host: save it (so the session has a stored identity and the trust pin
    /// persists), then connect or pair per the host's advertised policy. The host is the policy
    /// authority — TOFU is offered ONLY when it explicitly advertised `pair=optional`; a
    /// `pair=required` host, or one with no/unknown `pair` field, gets the approval choice
    /// (request access / pair with PIN). (A pinned discovered host connects silently inside
    /// `connect`.)
    func connectDiscovered(_ d: DiscoveredHost) {
        guard !model.isBusy, life.asking == nil else { return }
        let host = save(d)
        if d.allowsTofu {
            connect(host, allowTofu: true)
        } else {
            // pair=required / unknown policy: offer no-PIN delegated approval or PIN.
            approvalChoice = ApprovalRequest(
                host: host, pins: store.hosts.pins(for: host, stated: d.pins))
        }
    }

    /// A discovered host as a saved record, so a session has a stored identity to pin.
    private func save(_ d: DiscoveredHost) -> StoredHost {
        let host = StoredHost(advert: d)
        store.add(host)
        return host
    }

    /// What is said about `host` that nothing vouches for: the link that asks, else a live advert.
    /// A link that names no ML-DSA-87 certificate takes the advert's, when both name one host. nil
    /// for a host that isn't advertising a readable `fp`: it pairs by PIN alone.
    private func stated(_ host: StoredHost, link: HostPins? = nil) -> HostPins? {
        let advert = discovery.hosts.first { host.matches($0) }?.pins
        guard let link else { return advert }
        return link.pq == nil && advert?.name == link.name ? advert : link
    }
}

extension ProfileAnswer {
    /// The list, nil for a box without profiles and for a failed answer.
    fileprivate var rows: [ListedProfile]? { if case .listed(let rows) = self { rows } else { nil } }
    fileprivate var failed: Bool { if case .failed = self { true } else { false } }
}
