// Saved hosts + their pinned identities, persisted as JSON in UserDefaults.
//
// Trust model (client side of punktfunk/1): a record holds the host's name, its P-256
// fingerprint, and the pin of its ML-DSA-87 certificate (`HostPins`). They land here through the
// trust-on-first-use prompt (the user compares the certificate's fingerprint with the host's),
// the SPAKE2 PIN pairing ceremony (PairSheet; mutually verified, and the host stores this
// device's identity from ClientIdentityStore in return), or an approved request for access. Every
// later connect passes both into punktfunk-core, which refuses a host whose identity changed. A
// host admits only paired clients unless started with --open.

import Foundation
import PunktfunkKit
import SwiftUI
#if canImport(WidgetKit)
import WidgetKit
#endif

// `StoredHost` (the model + its JSON codec) lives in PunktfunkShared so the widget extension
// can read the same store; PunktfunkKit re-exports it. The discovery-join helpers below stay here
// because they reference PunktfunkKit's `DiscoveredHost`/`HostDiscovery`.

extension StoredHost {
    /// A record for a host seen only in its advert, with what the advert carries.
    init(advert d: DiscoveredHost) {
        self.init(
            name: d.name, address: d.host, port: d.port, mgmtPort: d.mgmtPort,
            macAddresses: d.macAddresses.isEmpty ? nil : d.macAddresses,
            osChain: d.osChain.isEmpty ? nil : d.osChain)
    }
}

/// The join of live mDNS discovery against the saved-host store. The touch grid (HomeView) and
/// the console (`ConsoleJSON.hostRows`) both classify hosts by `StoredHost.matches`.
/// Presence is NOT part of it: whether a host is up is `HostStore.isReachable`, because an
/// advert outlives the machine it describes by up to 75 minutes.
extension HostDiscovery {
    /// Discovered hosts not already saved — the saved list shows the rest, so this only surfaces
    /// genuinely-new hosts on the network. Same match as `advertises`, so a saved host whose IP
    /// changed (still fingerprint-matched) doesn't also appear as a stranger.
    func unsaved(among saved: [StoredHost]) -> [DiscoveredHost] {
        hosts.filter { d in !saved.contains { $0.matches(d) } }
    }
}

@MainActor
final class HostStore: ObservableObject {
    /// The one store per process. Every mutation rewrites the whole array from THIS instance's
    /// copy, so a second instance (macOS opens a window per Cmd+N) would persist its own stale
    /// view over the first's — a host paired in one window loses its pin the moment the other
    /// window writes, and the user has to pair again.
    static let shared = HostStore()

    private static let key = DefaultsKey.hosts

    @Published var hosts: [StoredHost] {
        didSet { persist() }
    }

    /// Saved hosts proven reachable by the periodic QUIC probe (by id) — the mDNS-independent
    /// counterpart to discovery presence, OR'd into the "online" pip so a routed/VPN host that
    /// never advertises still reads Online. Not persisted (it's live reachability, not config).
    @Published var probedOnline: Set<StoredHost.ID> = []
    /// Hosts a probe has answered for, up or down, since the app started. One not in it is not
    /// known to be asleep yet.
    @Published var probedAsked: Set<StoredHost.ID> = []

    /// The App-Group suite — shared with the Widget/Live-Activity extension so a launcher widget
    /// sees the same saved hosts. A process without the group entitlement gets a suite private
    /// to it (see `AppGroup.defaults`).
    private let defaults = AppGroup.defaults

    init() {
        Self.migrateToAppGroupIfNeeded()
        // Per-element (see `StoredHost.loadAll`): one unreadable record must not lose every
        // saved host, or the next persist would write the empty array over the real store.
        hosts = StoredHost.loadAll(from: defaults, recentFirst: false)
        // One card per host: records that share a pin are one host saved twice.
        var merged = hosts
        let folded = merged.mergeSamePin()
        guard !folded.isEmpty else { return }
        hosts = merged
        persist() // an assignment in `init` runs no `didSet`
        for (gone, kept) in folded { retire(gone, into: kept) }
    }

    /// One-time move of the saved-host JSON from `UserDefaults.standard` (where every build before
    /// the App Group wrote it) into the shared suite. Idempotent: only fires when the suite has no
    /// hosts yet but standard does. The old value is left in place: a pre-App-Group build (v0.12
    /// or older, such as its Developer ID DMG) still reads `.standard`.
    private static func migrateToAppGroupIfNeeded() {
        let suite = AppGroup.defaults
        let standard = UserDefaults.standard
        guard suite !== standard else { return } // `AppGroup.defaults` fell back: nothing to move
        guard suite.data(forKey: key) == nil,
              let legacy = standard.data(forKey: key) else { return }
        suite.set(legacy, forKey: key)
    }

    func add(_ host: StoredHost) {
        // The address App Review is given saves the demo host instead.
        if DemoMode.isDemoAddress(host.address) {
            DemoMode.enable(in: self)
            return
        }
        var host = host
        // Stamped here rather than in the initializer: a `StoredHost` is also built to describe a
        // host we are only dialing (the dev auto-connect hook, a deep link's confirmation), and
        // those were never added to anything.
        host.addedAt = host.addedAt ?? Date()
        hosts.append(host)
    }

    /// Save a host a link named, once the player chose to pair with it: `pin` needs its record,
    /// and its card stays for the PIN to be typed later.
    func keep(_ host: StoredHost) {
        if !hosts.contains(where: { $0.id == host.id }) { add(host) }
    }

    /// Save a host a person typed, after asking who answers at its address. A saved host that
    /// answers there is the same host: the address joins its card, no card is added, nothing
    /// pairs, and that host is returned. The handshake proves the answerer holds the
    /// certificate it shows. Anything else, a host that is off too, is saved as its own card.
    @discardableResult
    func addTyped(_ host: StoredHost) async -> StoredHost? {
        guard !DemoMode.isDemoAddress(host.address) else {
            add(host)
            return nil
        }
        let answered = await Self.identity(host.address, host.port)
        var all = hosts
        if let answered, let joined = all.join(pin: answered, address: host.address, port: host.port) {
            hosts = all
            return joined
        }
        add(host)
        return nil
    }

    /// `host` let this device in (`[StoredHost].joined`): the record keeps `invite`, which carries
    /// the token for the next join. The saved record; nil when nothing is kept, or when the
    /// Keychain took no invite, since a card without one could not join.
    func joined(
        _ host: StoredHost, through invite: HostInvite, name: String, wanted: Bool
    ) -> StoredHost? {
        var all = hosts
        guard let id = all.joined(host, name: name, wanted: wanted),
              InviteStore.save(invite, for: id)
        else { return nil }
        hosts = all
        return hosts.first { $0.id == id }
    }

    /// The host behind the invite `used` said that it is over (`[StoredHost].inviteEnded`). A
    /// record that only says so keeps its item: opened again, that invite's own link still joins
    /// with its token.
    func inviteEnded(_ used: HostInvite) {
        var all = hosts
        let without = all.inviteEnded(used) { try? InviteStore.load($0) }
        guard all != hosts else { return }
        hosts = all
        without.forEach(InviteStore.remove)
    }

    /// The Keychain holds no invite for this record (`InviteStore.forDial`).
    func inviteLost(_ hostID: UUID) {
        guard let i = hosts.firstIndex(where: { $0.id == hostID }) else { return }
        hosts[i].endInvite()
    }

    /// The record `gone` folded into `kept`: the start-screen pointer follows it, and what the
    /// device kept under the folded id goes.
    private func retire(_ gone: UUID, into kept: UUID) {
        let stored = UserDefaults.standard.string(forKey: DefaultsKey.defaultHost) ?? ""
        if stored.lowercased() == gone.uuidString.lowercased() {
            UserDefaults.standard.set(kept.uuidString, forKey: DefaultsKey.defaultHost)
        }
        InviteStore.remove(gone)
        LibraryScrollMemory.forget(hostID: gone.uuidString)
        LibraryFavorites.shared.forget(hostID: gone.uuidString)
        Task { await LibraryCache.shared?.forget(hostID: gone.uuidString) }
    }

    /// Also drops what the device kept for it: the default-host pointer, the library position,
    /// the favorites, the cached catalog and the invite. Removing the demo host stops it.
    func remove(_ host: StoredHost) {
        hosts.removeAll { $0.id == host.id }
        if DemoMode.isDemo(host) { DemoMode.stop() }
        clearDefaultHostIfItNames(host)
        InviteStore.remove(host.id)
        LibraryScrollMemory.forget(hostID: host.id.uuidString)
        LibraryFavorites.shared.forget(hostID: host.id.uuidString)
        Task { await LibraryCache.shared?.forget(hostID: host.id.uuidString) }
    }

    /// Replace a saved host in place (the edit sheet) — matched by id, so identity/pin/last-connected
    /// carried on the passed value are preserved.
    func update(_ host: StoredHost) {
        guard let i = hosts.firstIndex(where: { $0.id == host.id }) else { return }
        hosts[i] = host
    }

    /// A session started: stamp it, with what the session itself taught us about the host.
    /// One write, because each one encodes the store and reloads both widgets. A `mgmtPort`
    /// of 0 is not advertised; an `offersVr` of nil leaves the remembered VR offer as it is.
    func markConnected(
        _ hostID: UUID, mgmtPort: UInt16? = nil, fingerprint: Data? = nil, pqPin: PQPin? = nil,
        offersVr: Bool? = nil
    ) {
        guard let i = hosts.firstIndex(where: { $0.id == hostID }) else { return }
        var host = hosts[i]
        host.lastConnected = Date()
        if let mgmtPort, mgmtPort > 0 { host.mgmtPort = mgmtPort }
        host.heardVrOffer(atConnect: offersVr)
        if let fingerprint { host.pinnedSHA256 = fingerprint }
        if let pqPin, host.pinnedSHA256 != nil { host.pqPin = pqPin }
        hosts[i] = host
    }

    /// Is `host` reachable RIGHT NOW — the one definition of online, used by the pip, the
    /// auto-wake gate and the wake-wait alike.
    ///
    /// A live advert is NOT that answer. An mDNS browse result is a cache entry with a 75-minute
    /// PTR TTL, and a host that suspends sends no goodbye, so a sleeping machine keeps advertising
    /// to every client for up to 75 minutes. So a bounded QUIC handshake says whether THIS host is
    /// there, and the advert only says where else to look.
    ///
    /// A host lives at more than one address — its LAN lease at home, a Tailscale address
    /// anywhere. `StoredHost.probeOrder` says where it is asked: the address it advertises on
    /// this network and its saved one first, then the ones the player gave and the ones it
    /// left. Where it answers becomes the saved address: the LAN wins at home even with the VPN
    /// on, and Tailscale takes over on mobile data. A host that keeps its address
    /// (`StoredHost.keepAddress`) is asked there only.
    ///
    /// The pin decides, not the answer alone: whoever inherits a sleeping host's lease completes
    /// a handshake at its address too. A host saved by address carries no pin to compare, so it
    /// is asked there only. When a saved host's certificate answers, the record is that host:
    /// it folds into the host's card (`foldAnswered`) and reads as gone. A host joined through an
    /// invite is asked nowhere: only a join finds it.
    func isReachable(_ host: StoredHost, discovery: HostDiscovery) async -> Bool {
        let target = hosts.first { $0.id == host.id } ?? host
        guard target.invite == nil else { return false }
        guard let pin = target.pinnedSHA256 else {
            guard let who = await Self.identity(target.address, target.port) else { return false }
            guard let same = hosts.first(where: { $0.pinnedSHA256 == who }) else { return true }
            var all = hosts
            all.foldAnswered(
                pin: who, address: target.address, port: target.port,
                moveThere: !probedOnline.contains(same.id))
            hosts = all
            retire(target.id, into: same.id)
            return false
        }
        let live = discovery.hosts.first { target.matches($0) }
        let order = target.probeOrder(
            advert: live.map { HostEndpoint(address: $0.host, port: $0.port) })
        for round in [order.first, order.rest] {
            guard let at = await Self.firstAnswering(round, pin: pin) else { continue }
            updateAddress(host.id, address: at.address, port: at.port)
            return true
        }
        return false
    }

    /// Where a paired host answers while its saved address is silent, with its record moved there.
    /// Nil while the saved one answers, and when none does. A dial asks it beside itself.
    func elsewhere(_ host: StoredHost, discovery: HostDiscovery) async -> StoredHost? {
        guard host.invite == nil, let pin = host.pinnedSHA256 else { return nil }
        let live = discovery.hosts.first { host.matches($0) }
        let asks = host.asksBesideDial(
            advert: live.map { HostEndpoint(address: $0.host, port: $0.port) })
        guard let at = await Self.firstAnswering(asks, pin: pin), at != asks.first else { return nil }
        updateAddress(host.id, address: at.address, port: at.port)
        return hosts.first { $0.id == host.id }
    }

    /// Whether `host` answers as itself at an address this device paired with it at, invite or
    /// not. A host only ever joined has no pin to compare, and is asked nowhere.
    static func answersWithoutInvite(_ host: StoredHost) async -> Bool {
        guard !host.address.isEmpty, let pin = host.pinnedSHA256 else { return false }
        let order = host.probeOrder(advert: nil)
        return await firstAnswering(order.first + order.rest, pin: pin) != nil
    }

    /// The first of `candidates`, in order, that the host pinned to `pin` answers at — all
    /// asked at once.
    private static func firstAnswering(
        _ candidates: [HostEndpoint], pin: Data
    ) async -> HostEndpoint? {
        let answered = await withTaskGroup(of: (Int, Bool).self) { group in
            for (i, c) in candidates.enumerated() {
                group.addTask { (i, await Self.identity(c.address, c.port) == pin) }
            }
            var hits = Set<Int>()
            for await (i, hit) in group where hit { hits.insert(i) }
            return hits
        }
        return candidates.indices.first(where: answered.contains).map { candidates[$0] }
    }

    /// The certificate that answers a probe at this address, nil when nothing does. The probe
    /// blocks for up to its timeout, so it runs on GCD: a sweep of silent hosts would otherwise
    /// hold the cooperative pool, two threads on an Apple TV HD.
    private static func identity(_ address: String, _ port: UInt16) async -> Data? {
        await withCheckedContinuation { done in
            DispatchQueue.global(qos: .utility).async {
                done.resume(returning: PunktfunkConnection.probeIdentity(host: address, port: port))
            }
        }
    }

    /// One reachability sweep, driving `probedOnline`: probe every saved host and publish the
    /// reachable set. Call in a loop from a home view's `.task` (cancelled on disappear).
    ///
    /// All hosts at once, as the desktop clients' `probe_known` does. Asked in turn, every silent
    /// host would cost a full probe timeout (`probeIdentity`'s `timeoutMs`, twice for a pinned
    /// one with somewhere else to look) before the next was asked, and nothing would publish
    /// until the last. A host lights the moment it answers; the end of the lap drops the ones
    /// that stopped.
    ///
    /// One sweep at a time: a second caller waits for the one in flight and takes its answer,
    /// so an older lap never publishes over a newer one.
    func refreshReachability(discovery: HostDiscovery) async {
        #if DEBUG
        guard !probePinned else { return } // a seeded reachable set outranks the live LAN
        #endif
        if let sweep {
            await sweep.value
            return
        }
        let lap = Task { await sweepOnce(discovery: discovery) }
        sweep = lap
        await lap.value
        sweep = nil
        lastSweep = Date()
    }

    private var sweep: Task<Void, Never>?
    private var lastSweep = Date.distantPast
    /// Seconds between presence laps.
    private static let presencePeriod: TimeInterval = 10

    private func sweepOnce(discovery: HostDiscovery) async {
        var online: Set<StoredHost.ID> = []
        await withTaskGroup(of: (StoredHost.ID, Bool).self) { group in
            for host in hosts {
                group.addTask { (host.id, await self.isReachable(host, discovery: discovery)) }
            }
            for await (id, up) in group {
                if up {
                    online.insert(id)
                    if !probedOnline.contains(id) { probedOnline.insert(id) }
                }
                if !probedAsked.contains(id) { probedAsked.insert(id) }
            }
        }
        // An unchanged set publishes nothing: every screen watching the store redraws on a publish.
        if online != probedOnline { probedOnline = online }
    }

    /// Presence while a home is on screen, touch or console: a sweep every `presencePeriod`, each
    /// saved host's name and VR offer following its live advert, and each reachable paired
    /// host's actions, screens, profile count and running title kept warm on the same beat, so a
    /// card's menu is built from a settled answer. Every cache is TTL-gated inside. Run it from the home's
    /// `.task`; it returns when that task is cancelled.
    ///
    /// Each Mac window runs one. A lap that finds a sweep younger than the period skips its
    /// own, so the process probes once per period however many windows are open.
    func keepPresence(
        discovery: HostDiscovery, power: HostPowerStore, nowPlaying: NowPlayingStore
    ) async {
        while !Task.isCancelled {
            if Date().timeIntervalSince(lastSweep) >= Self.presencePeriod {
                await refreshReachability(discovery: discovery)
            }
            for host in hosts {
                if let live = discovery.hosts.first(where: { host.matches($0) }) {
                    updateName(host.id, advertised: live.name)
                    updateOffersVr(host.id, advertised: live.offersVr)
                }
            }
            for host in hosts where host.pinnedSHA256 != nil && probedOnline.contains(host.id) {
                power.refresh(host)
                HostScreenStore.shared.refresh(host)
                HostProfileStore.shared.refresh(host)
                nowPlaying.refresh(host)
            }
            try? await Task.sleep(for: .seconds(Self.presencePeriod))
        }
    }

    #if DEBUG
    /// A seeded reachable set is in force — the sweep must not replace it with live probes.
    private var probePinned = false

    /// Screenshot/preview seam, the store's counterpart to `HostDiscovery.debugSet`: pin which
    /// saved hosts read Online and keep the sweep off. A capture has no network, so every real
    /// probe fails and every mock host would read Offline.
    func debugSetProbedOnline(_ ids: Set<StoredHost.ID>) {
        probePinned = true
        probedOnline = ids
        probedAsked = Set(hosts.map(\.id))
    }
    #endif

    /// Pair, or trust, this host's certificate, with the ML-DSA-87 pin the host proved (nil when
    /// its record has that one, confirmed). A record that already holds this certificate is the
    /// same host, so the paired record folds into it. The record that now holds the pin.
    @discardableResult
    func pin(_ hostID: UUID, fingerprint: Data, pqPin: PQPin? = nil) -> StoredHost? {
        var all = hosts
        guard let kept = all.pin(hostID, fingerprint: fingerprint, pqPin: pqPin) else { return nil }
        hosts = all
        if kept != hostID { retire(hostID, into: kept) }
        return hosts.first { $0.id == kept }
    }

    /// Learn this host's Wake-on-LAN MAC(s) from its live advert (`StoredHost.learnMacs`). No-op
    /// when nothing changes, so it doesn't churn UserDefaults on every discovery tick.
    func updateMacs(_ hostID: UUID, macs: [String]) {
        guard let i = hosts.firstIndex(where: { $0.id == hostID }) else { return }
        var host = hosts[i]
        if host.learnMacs(macs) { hosts[i] = host }
    }

    /// Re-point this host at the address it just answered at, keeping the one it leaves in
    /// `previousAddresses` so the sweep can find it there again. Same no-op-when-unchanged
    /// contract as `updateMacs`. A host that keeps its address is never re-pointed.
    func updateAddress(_ hostID: UUID, address: String, port: UInt16) {
        guard let i = hosts.firstIndex(where: { $0.id == hostID }),
              hosts[i].keepAddress != true,
              hosts[i].address != address || hosts[i].port != port else { return }
        var host = hosts[i]
        host.move(to: address, port: port)
        hosts[i] = host
    }

    /// Learn/refresh this host's OS-identity chain from its live advert — same contract as
    /// [`updateMacs`]: no-op when empty or unchanged, so discovery ticks don't churn UserDefaults.
    func updateOsChain(_ hostID: UUID, chain: String) {
        guard !chain.isEmpty,
              let i = hosts.firstIndex(where: { $0.id == hostID }),
              hosts[i].osChain != chain else { return }
        hosts[i].osChain = chain
    }

    /// A live advert's VR offer (`StoredHost.heardVrOffer(inAdvert:)`). No write when unchanged.
    func updateOffersVr(_ hostID: UUID, advertised: Bool) {
        guard let i = hosts.firstIndex(where: { $0.id == hostID }) else { return }
        var host = hosts[i]
        if host.heardVrOffer(inAdvert: advertised) { hosts[i] = host }
    }

    /// Follow the name this host advertises (`StoredHost.followAdvertName`) — same contract as
    /// `updateMacs`: no write when nothing changed.
    func updateName(_ hostID: UUID, advertised: String) {
        guard let i = hosts.firstIndex(where: { $0.id == hostID }) else { return }
        var host = hosts[i]
        guard host.followAdvertName(advertised) else { return }
        hosts[i] = host
    }

    /// Learn/refresh this host's management-API port from its live advert — same contract as
    /// `updateMacs`. `StoredHost.effectiveMgmtPort` reads the port stored here.
    func updateMgmtPort(_ hostID: UUID, port: UInt16?) {
        guard let port, port > 0,
              let i = hosts.firstIndex(where: { $0.id == hostID }),
              hosts[i].mgmtPort != port else { return }
        hosts[i].mgmtPort = port
    }

    /// Bind this host to a settings preset, or to "Default settings" (nil) — the ONLY way the
    /// default changes. A one-off "Connect with ▸" deliberately never lands here (§5.2:
    /// predictable, not sticky).
    func setPreset(_ hostID: UUID, presetID: String?) {
        guard let i = hosts.firstIndex(where: { $0.id == hostID }) else { return }
        hosts[i].presetID = presetID
    }

    /// Bind one title on this host to a settings preset, or to the host's own (nil).
    func setGamePreset(_ hostID: UUID, game: String, presetID: String?) {
        guard let i = hosts.firstIndex(where: { $0.id == hostID }) else { return }
        hosts[i].bindGamePreset(game, presetID: presetID)
    }

    /// Save the host profile this device plays as on this host, or forget it (nil). No-op when
    /// unchanged, so an unchanged pick doesn't churn UserDefaults.
    func setProfile(_ hostID: UUID, _ pick: ProfilePick?) {
        guard let i = hosts.firstIndex(where: { $0.id == hostID }),
              hosts[i].pickedProfile != pick else { return }
        hosts[i].pickedProfile = pick
    }

    /// Pin or unpin a host+preset combo as its own card (§5.2a). Presentation only: it never
    /// touches the default binding or the preset itself. nil stays out of the saved JSON when
    /// nothing is pinned, so the widget contract sees no new key for the common case.
    func setPinned(_ hostID: UUID, presetID: String, pinned: Bool) {
        guard let i = hosts.firstIndex(where: { $0.id == hostID }) else { return }
        var pins = hosts[i].pinnedPresetIDs ?? []
        pins.removeAll { $0 == presetID }
        if pinned { pins.append(presetID) }
        hosts[i].pinnedPresetIDs = pins.isEmpty ? nil : pins
    }

    /// Drop the pinned identity (e.g. after a legitimate host reinstall). This does NOT downgrade
    /// to TOFU: the next connect re-pairs via the PIN ceremony, unless the host advertises
    /// `pair=optional` (the only case the connect path still offers the trust prompt). An invite
    /// goes with it: it joins the host of that identity.
    func forgetIdentity(_ host: StoredHost) {
        guard let i = hosts.firstIndex(where: { $0.id == host.id }) else { return }
        hosts[i].pinnedSHA256 = nil
        hosts[i].pqPin = nil
        hosts[i].invite = nil
        InviteStore.remove(host.id)
        clearDefaultHostIfItNames(host)
    }

    /// Drop the start-screen pointer when it names a host that just stopped being a landing.
    /// `StartScreen.resolve` already ignores a dangling or unpaired id, so this is hygiene: it
    /// stops a later re-pair of a different box inheriting somebody's old choice.
    private func clearDefaultHostIfItNames(_ host: StoredHost) {
        let stored = UserDefaults.standard.string(forKey: DefaultsKey.defaultHost) ?? ""
        guard stored.lowercased() == host.id.uuidString.lowercased() else { return }
        UserDefaults.standard.removeObject(forKey: DefaultsKey.defaultHost)
    }


    private func persist() {
        #if DEBUG
        // The screenshot harness fills a store with mock hosts (ShotMock) purely to render a
        // scene. On a dev Mac that store is the SAME App-Group suite the real app reads, so
        // persisting would replace the tester's saved hosts with "Battlestation" & co.
        if ScreenshotMode.isActive { return }
        #endif
        if let data = try? JSONEncoder().encode(hosts) {
            defaults.set(data, forKey: Self.key)
        }
        reloadHostsWidget() // the widgets read this store; any change refreshes their timelines
    }

    /// Ask WidgetKit to rebuild the launcher widgets' timelines after any store change (add/remove/
    /// pin/last-connected). iOS-only and a no-op where WidgetKit is absent. The library widget's
    /// timeline is `.never` and the hosts widget's reloads hourly, so both rely on this push.
    private func reloadHostsWidget() {
        #if canImport(WidgetKit) && os(iOS)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.hosts)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.library)
        #endif
    }
}
