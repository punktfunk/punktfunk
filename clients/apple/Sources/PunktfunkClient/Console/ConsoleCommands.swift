// What the console asks the app's services to do (`ConsoleCmd`), drained every frame. Pairing,
// library fetches and host actions ride this bus; what the shell wants SHOWN goes back as a
// model push or a notice toast.

import Foundation
import PunktfunkKit
import PunktfunkShared
#if os(iOS)
import UIKit
#endif

extension ConsoleModel {
    func drainCommands() {
        guard let data = bridge.drainCmds()?.data(using: .utf8),
            let cmds = try? JSONSerialization.jsonObject(with: data) as? [Any]
        else { return }
        for cmd in cmds {
            // A unit variant arrives as a bare string, one with fields as `{"Name": {…}}`.
            let fields = cmd as? [String: Any]
            guard let name = cmd as? String ?? fields?.keys.first,
                let command = ConsoleBridge.Command(rawValue: name)
            else { continue }
            run(command, fields?[name] as? [String: Any] ?? [:])
        }
    }

    /// No `default`: a command the console gains is a compile error here until it is handled.
    private func run(_ command: ConsoleBridge.Command, _ a: [String: Any]) {
        switch command {
        case .cancelWake:
            wakeReq = nil
            waker.cancel()
        case .probe: Task { await store.refreshReachability(discovery: discovery) }
        case .loadLicenses: pushLicenses()
        case .fetchLibrary:
            fetchReq = (a["fp_hex"] as? String ?? "", a["req"] ?? ConsoleJSON.unasked)
            fetchLibrary(
                addr: a["addr"] as? String ?? "", port: port(a["port"]), mgmt: port(a["mgmt"]),
                fp: a["fp_hex"] as? String ?? "", refreshOnly: false)
        case .refreshRunning:
            fetchLibrary(
                addr: a["addr"] as? String ?? "", mgmt: port(a["mgmt"]),
                fp: a["fp_hex"] as? String ?? "", refreshOnly: true)
        case .pair:
            pair(
                addr: a["addr"] as? String ?? "", port: port(a["port"]),
                pin: a["pin"] as? String ?? "", deviceName: a["device_name"] as? String ?? "",
                req: a["req"] ?? ConsoleJSON.unasked)
        case .requestAccess:
            requestAccess(
                addr: a["addr"] as? String ?? "", port: port(a["port"]),
                fpHex: a["fp_hex"] as? String ?? "",
                deviceName: a["device_name"] as? String ?? "", req: a["req"] ?? ConsoleJSON.unasked)
        case .cancelPair:
            // The native request takes no cancel flag: it runs on, and its answer still pins.
            break
        case .padSession:
            padSession(
                addr: a["addr"] as? String ?? "", port: port(a["port"]),
                fp: a["fp_hex"] as? String ?? "", name: a["host_name"] as? String ?? "",
                req: a["req"] ?? ConsoleJSON.unasked)
        case .leavePadSession:
            guard pad?.owns(a["req"] ?? ConsoleJSON.unasked) == true else { break }
            actions.cancelConnect()
            pad = nil
        case .sendLogs:
            sendLogs(fp: a["fp_hex"] as? String ?? "", addr: a["addr"] as? String ?? "")
        case .saveHost:
            saveHost(
                name: a["name"] as? String ?? "", addr: a["addr"] as? String ?? "",
                port: port(a["port"]))
        case .updateHost:
            updateHost(
                key: a["key"] as? String ?? "", name: a["name"] as? String ?? "",
                addr: a["addr"] as? String ?? "", port: port(a["port"]))
        case .addHostAddress, .removeHostAddress, .useHostAddress:
            editAddresses(command, key: a["key"] as? String ?? "", addr: a["addr"] as? String ?? "",
                port: (a["port"] as? Int).map { UInt16($0) })
        case .forgetHost:
            if let host = host(key: a["key"] as? String ?? "") { store.remove(host) }
        case .savePreset:
            savePreset(
                id: a["id"] as? String ?? "", name: a["name"] as? String ?? "",
                overrides: a["overrides"] as? [String: Any] ?? [:])
        case .deletePreset:
            presets.delete(a["id"] as? String ?? "")
        case .unpairHost:
            if let host = host(key: a["key"] as? String ?? "") { store.forgetIdentity(host) }
        case .wake:
            let key = a["key"] as? String ?? ""
            wakeReq = (key, a["req"] ?? ConsoleJSON.unasked)
            wake(key: key, thenConnect: a["then_connect"] as? Bool ?? false)
        case .setPin:
            if let host = host(key: a["key"] as? String ?? ""),
                let preset = a["preset_id"] as? String
            {
                store.setPinned(host.id, presetID: preset, pinned: a["pin"] as? Bool ?? false)
            }
        case .bindPreset:
            bindPreset(
                key: a["key"] as? String ?? "", game: a["game"] as? String,
                preset: a["preset_id"] as? String)
        case .fetchProfiles:
            fetchProfiles(
                addr: a["addr"] as? String ?? "", mgmt: port(a["mgmt"]),
                fp: a["fp_hex"] as? String ?? "")
        case .fetchAvatar:
            fetchAvatar(
                addr: a["addr"] as? String ?? "", mgmt: port(a["mgmt"]),
                fp: a["fp_hex"] as? String ?? "", url: a["url"] as? String ?? "")
        case .wakeProfile:
            wakeProfile(
                addr: a["addr"] as? String ?? "", mgmt: port(a["mgmt"]),
                fp: a["fp_hex"] as? String ?? "", id: a["id"] as? String ?? "")
        case .setProfile:
            if let host = host(key: a["key"] as? String ?? "") {
                let pick = a["profile"] as? [String: Any]
                store.setProfile(
                    host.id,
                    (pick?["id"] as? String).map {
                        ProfilePick(
                            id: $0, displayName: pick?["display_name"] as? String ?? "",
                            avatar: pick?["avatar"] as? String,
                            remember: pick?["remember"] as? Bool ?? false)
                    })
            }
        case .setClipboard:
            if var host = host(key: a["key"] as? String ?? "") {
                host.clipboardSync = a["on"] as? Bool ?? false
                store.update(host)
            }
        case .setKeepAddress:
            if var host = host(key: a["key"] as? String ?? "") {
                host.keepAddress = a["on"] as? Bool == true ? true : nil
                store.update(host)
            }
        case .endGame:
            endGame(
                addr: a["addr"] as? String ?? "", mgmt: port(a["mgmt"]),
                fp: a["fp_hex"] as? String ?? "", appID: a["app_id"] as? String ?? "",
                title: a["title"] as? String ?? "", profile: a["profile"] as? String)
        case .install:
            guard let action = InstallAction(rawValue: a["action"] as? String ?? "") else { return }
            changeInstall(
                addr: a["addr"] as? String ?? "", mgmt: port(a["mgmt"]),
                fp: a["fp_hex"] as? String ?? "", appID: a["app_id"] as? String ?? "",
                title: a["title"] as? String ?? "", action: action)
        case .hostAction:
            hostAction(fp: a["fp_hex"] as? String ?? "", id: a["action_id"] as? String ?? "")
        case .setScreen:
            setScreen(
                fp: a["fp_hex"] as? String ?? "", mgmt: port(a["mgmt"]),
                pick: ConsoleJSON.screenPick(a), label: a["label"] as? String ?? "",
                profile: a["profile"] as? String)
        case .padAction:
            padAction(
                a["action"] as? String ?? "", key: a["pad_key"] as? String ?? "",
                pad: a["pad"] as? String ?? "", to: a["to"] as? Int)
        case .padTest:
            padTest(a["on"] as? Bool ?? false, pad: a["pad"] as? String)
        case .promptAnswer:
            answerPrompt(id: a["id"] as? String ?? "", choice: a["choice"] as? Int)
        case .setHidden:
            setHidden(
                addr: a["addr"] as? String ?? "", mgmt: port(a["mgmt"]),
                fp: a["fp_hex"] as? String ?? "", profile: a["profile"] as? String ?? "",
                name: a["name"] as? String ?? "", appID: a["app_id"] as? String ?? "",
                title: a["title"] as? String ?? "", hidden: a["hidden"] as? Bool ?? false)
        case .fetchHidden:
            fetchHidden(
                addr: a["addr"] as? String ?? "", mgmt: port(a["mgmt"]),
                fp: a["fp_hex"] as? String ?? "", profile: a["profile"] as? String ?? "")
        case .speedTest:
            speedTest(
                key: a["key"] as? String ?? "", addr: a["addr"] as? String ?? "",
                port: port(a["port"]), fp: a["fp_hex"] as? String ?? "")
        }
    }

    private func port(_ value: Any?) -> UInt16 { UInt16(value as? Int ?? 0) }

    /// A preset the console's editor saved whole, merged onto this app's copy of it.
    private func savePreset(id: String, name: String, overrides: [String: Any]) {
        guard !id.isEmpty else { return }
        var preset = presets.preset(id: id) ?? StreamPreset(name: name, id: id)
        preset.name = name
        preset.overrides = ConsoleJSON.overlay(overrides, over: preset.overrides)
        presets.put(preset)
    }

    /// What this app bundles beside the console's own texts, for its Licences screen.
    private func pushLicenses() {
        let sections: [[String: String]] = [
            ["heading": String(localized: L10n.appleAboutSwiftPackages), "text": Licenses.swiftPackages],
            [
                "heading": String(localized: L10n.aboutThirdPartyHeading),
                "text": Licenses.thirdPartyIntro + "\n\n" + Licenses.thirdPartyNotices,
            ],
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: sections),
            let json = String(data: data, encoding: .utf8)
        else { return }
        bridge.push(.licenses, json)
    }

    /// The console's link test: one probe burst over a second connect, each phase pushed back
    /// as `SpeedPhase`. The console raised the takeover itself and owns clearing it. 720p60, as
    /// `pf_client_core::speed` connects: nothing presents a frame, and a 4K encode for a burst
    /// would be slower for nothing. The recommendation is the integer rule of
    /// `punktfunk_core::client::health::recommended_kbps`.
    private func speedTest(key: String, addr: String, port: UInt16, fp: String) {
        let host = host(fp: fp, addr: addr, port: port)
            ?? StoredHost(name: "", address: addr, port: port)
        let stated = stated(fp: fp, addr: addr, port: port)
        Task.detached(priority: .userInitiated) { [weak self] in
            let conn: PunktfunkConnection
            do {
                // A diagnostic session: probes only.
                let dial = try HostDial(host, stated: stated)
                conn = try PunktfunkConnection(
                    host: addr, port: port, width: 1280, height: 720, refreshHz: 60,
                    pinSHA256: dial.pin, identity: dial.identity, pq: dial.pq,
                    deliveryFlags: PunktfunkConnection.deliveryProbeOnly)
            } catch PunktfunkClientError.rejected(let why, let said) {
                await self?.pushSpeed(key, ["Failed": said ?? why.userMessage])
                return
            } catch {
                await self?.pushSpeed(key, ["Failed": L10n.appleSpeedtestUnreachableBody(address: addr)])
                return
            }
            defer { conn.close() }
            await self?.pushSpeed(key, "Measuring")
            // The whole check, reported once: the ceiling, the clean round and the findings.
            guard let r = conn.networkCheck() else {
                await self?.pushSpeed(
                    key, ["Failed": String(localized: L10n.speedtestNoResultBody)])
                return
            }
            var done: [String: Any] = [
                "throughput_kbps": r.ceilingKbps, "wall": r.wall,
                "loss_pct": r.clean?.lossPct ?? 0,
                "recommended_kbps": r.ceilingKbps / 10 * 7,
                "findings": r.findings.map { f -> [String: Any] in
                    [
                        "id": f.id, "severity": f.severity, "numbers": f.numbers,
                    ]
                },
            ]
            if let c = r.clean {
                done["clean"] = ["rate_kbps": c.rateKbps, "loss_pct": c.lossPct, "jitter_us": c.jitterUs]
            } else {
                done["clean"] = NSNull()
            }
            await self?.pushSpeed(key, ["Done": done])
        }
    }

    /// Makes this device a controller for the host: the native entry's pad session, as the
    /// profile this device remembers for the host. One that still dials ends first. The console
    /// raised its card itself: `follow` moves it, and `failed` takes it down when the dial is
    /// refused, even one that never starts.
    private func padSession(addr: String, port: UInt16, fp: String, name: String, req: Any) {
        if pad != nil { actions.cancelConnect() }
        pad = ConsolePadSession(req: req)
        // A host joined through an invite has no pin to dial with.
        guard let host = host(fp: fp, addr: addr, port: port), host.invite == nil,
              host.pinnedSHA256 != nil
        else { return failed(L10n.appleTrustNotPairedWith(host: name)) }
        let remembered = host.pickedProfile.flatMap { $0.remember ? $0.id : nil }
        actions.useAsController(host, .send(remembered))
    }

    private func pushSpeed(_ key: String, _ phase: Any) {
        bridge.push(.speed, ConsoleJSON.string(["key": key, "phase": phase]))
    }

    /// A controller card's command: the rumble test (by `key`), and the player-number rows,
    /// which name the controller by `pad`, its `PadInfo::id`. `app_settings` opens this app's
    /// page in the Settings app, where Bluetooth access is allowed; the console offers it on
    /// iPhone and iPad alone. The grants are Android's and never reach here.
    private func padAction(_ action: String, key: String, pad: String, to: Int?) {
        #if os(iOS)
        if action == "app_settings", let url = URL(string: UIApplication.openSettingsURLString) {
            UIApplication.shared.open(url)
            return
        }
        #endif
        let m = GamepadManager.shared
        switch action {
        case "step": if let to { m.step(pad, to: to) }
        case "forget": m.forget(pad)
        case "identify": m.identify(pad)
        case "order_start": m.order("start", by: self)
        case "order_done": m.order("done", by: self)
        case "order_back": m.order("back", by: self)
        case "rumble":
            guard let c = m.controllers.first(where: { $0.id == key }) else { return }
            do {
                try GamepadManager.pulse(c.controller)
            } catch {
                notice(L10n.applePadRumbleFailed(error: error.localizedDescription))
            }
        default: break
        }
    }

    // MARK: - library

    /// The shelf's catalog, its cached copy first so the grid is never empty while the fetch
    /// runs, then what the host answers; a sleeping host is woken when auto-wake is on. A live
    /// answer is then watched (`LibraryLoad.changes`) until a newer list fetch or `detach`
    /// cancels it: each change puts the titles in place under the same `req`, with no
    /// `libraryBegin`, and posters only for titles that have none.
    /// `refreshOnly` asks about running titles alone. The list and phase go up under the last
    /// `FetchLibrary`'s `req`; a refetch this model starts reuses it, and `openShelf` says
    /// whether a fetch or an answer still belongs to the shelf the console has open.
    /// The host is the record `fp` pins, else the unpinned one at `addr:port` (the stream port):
    /// never one pinned to another fingerprint, the other OS of a dual-boot box.
    func fetchLibrary(
        addr: String, port: UInt16 = 0, mgmt: UInt16, fp: String, refreshOnly: Bool
    ) {
        // A list fetch ends the last shelf's load and watch, whichever way it goes on.
        if !refreshOnly { fetching?.cancel() }
        let placeholder = store.hosts.first {
            $0.pinnedSHA256 == nil && $0.isAt(addr, port)
        }
        guard let host = host(fp: fp, addr: "", port: 0) ?? placeholder,
              openShelf.accepts(refreshOnly ? .refresh : .list, fp: fp)
        else { return }
        if !refreshOnly { fetchSerial += 1 }
        let serial = fetchSerial
        let req = fetchReq.req
        // The demo host serves no management API; its shelf is built in. The shot harness has
        // no host to ask, so every host shows that shelf there.
        #if DEBUG
        let builtIn = DemoMode.isDemo(host) || ScreenshotMode.isActive
        #else
        let builtIn = DemoMode.isDemo(host)
        #endif
        if builtIn {
            #if DEBUG
            let shot = ScreenshotMode.isActive
            let games = shot ? ShotShelf.games : DemoMode.games
            let art: any LibraryArtSource = shot ? ShotShelf.art : DemoMode.art
            #else
            let games = DemoMode.games
            let art = DemoMode.art
            #endif
            bridge.push(.libraryRunning, ConsoleJSON.runningGames([]))
            if refreshOnly { return }
            artShown = []
            bridge.push(.libraryBegin, "{}")
            bridge.push(.libraryGames, ConsoleJSON.libraryGames(req, games))
            bridge.push(.libraryPhase, ConsoleJSON.libraryPhase(req, "Ready"))
            pushArt(games) { try? await art.data(for: $0) }
            return
        }
        guard let target = MgmtTarget.make(host: host, port: mgmt).target(orSay: { why in
            if refreshOnly { return }
            bridge.push(
                .libraryPhase,
                ConsoleJSON.libraryError(
                    req, title: String(localized: L10n.libLoadFailed), body: why, canRetry: false))
        }) else { return }
        // A running-titles refresh must not cut a list fetch short; only a new fetch does.
        if refreshOnly {
            Task { [weak self] in
                let status = await LibraryClient.statusIfAnswered(target)
                self?.pushStatus(status, serial: serial, fp: fp)
            }
            return
        }
        artTask?.cancel()
        artShown = []
        shelfArt = nil
        bridge.push(.libraryBegin, "{}")
        // The Running row stands from the shelf's first frame, before the host is asked.
        if let up = nowPlaying.games(for: host) {
            bridge.push(.libraryRunning, ConsoleJSON.runningGames(up))
        }
        // The session binary's console wakes on the same switch, and never a host that no probe
        // has answered for: Home fetches at start, and that is no wish to play.
        let autoWake = (UserDefaults.standard.object(forKey: DefaultsKey.autoWake) as? Bool
            ?? SettingDefault.autoWake) && store.probedAsked.contains(host.id)
        // The console plays as a remembered pick only, so its shelf is that profile's.
        let profile = host.pickedProfile.flatMap { $0.remember ? $0.id : nil }
        let events = LibraryLoad.run(
            target: target, hostID: host.id.uuidString, wakeMacs: host.wakeMacs, autoWake: autoWake,
            profile: profile)
        fetching = Task { [weak self] in
            var since: UInt64?
            for await event in events {
                guard let self, openShelf.accepts(.answer(serial: serial), fp: fp) else { return }
                switch event {
                case .cached(let cached):
                    bridge.push(.libraryCached, ConsoleJSON.libraryGames(req, cached.games))
                    // The cached covers go up with the cached shelf, not after the host's answer.
                    loadArt(cached.games, target: target, cachedOnly: true)
                case .waking:
                    bridge.push(.libraryStale, "1")
                case .fetched(let games, let seq):
                    bridge.push(.libraryGames, ConsoleJSON.libraryGames(req, games))
                    let phase = games.isEmpty ? "Empty" : "Ready"
                    bridge.push(.libraryPhase, ConsoleJSON.libraryPhase(req, phase))
                    loadArt(games, target: target)
                    since = seq
                case .failed(_, hadCache: true):
                    // The cached shelf stays up, marked offline, with the covers the cache held.
                    bridge.push(.libraryStale, "2")
                case .failed(let error, hadCache: false):
                    bridge.push(
                        .libraryPhase,
                        ConsoleJSON.libraryError(
                            req, title: String(localized: L10n.libLoadFailed),
                            body: error.errorDescription ?? "", canRetry: true,
                            pair: error.pairsAgain))
                case .status(let answer):
                    pushStatus(answer, serial: serial, fp: fp)
                }
            }
            guard let since, !Task.isCancelled else { return }
            let changes = LibraryLoad.changes(
                target: target, hostID: host.id.uuidString, profile: profile, since: since)
            for await change in changes {
                guard let self, openShelf.accepts(.answer(serial: serial), fp: fp) else { return }
                bridge.push(.libraryGames, ConsoleJSON.libraryGames(req, change.games))
                loadArt(change.games, target: target)
            }
        }
    }

    /// The shelf the console has open: the last `FetchLibrary`'s host and its list fetch.
    private var openShelf: FetchGuard { FetchGuard(fp: fetchReq.fp, serial: fetchSerial) }

    /// What the host runs and downloads, while the shelf it was read for is open. A read the
    /// host didn't answer (nil) changes nothing, so a live download keeps its badge and its poll.
    private func pushStatus(
        _ status: (games: [RunningGame], downloads: [HostDownload], grants: UInt32?)?,
        serial: Int, fp: String
    ) {
        guard let status, openShelf.accepts(.answer(serial: serial), fp: fp) else { return }
        bridge.push(.libraryDownloads, ConsoleJSON.downloads(status.downloads, grants: status.grants))
        bridge.push(.libraryRunning, ConsoleJSON.runningGames(status.games))
    }

    /// Posters, as they arrive. The shell decodes each at the size it draws. `cachedOnly`
    /// asks the disk cache alone, for a shelf whose host has not answered.
    private func loadArt(_ games: [GameEntry], target: MgmtTarget, cachedOnly: Bool = false) {
        let loader = LibraryArtLoader(target)
        let titles = games.map { ($0.id, $0.art) }
        shelfArt = (loader, Dictionary(titles, uniquingKeysWith: { _, last in last }))
        pushArt(games) { url in
            if cachedOnly { return await loader.cached(for: url) }
            return try? await loader.data(for: url)
        }
    }

    /// Answers the pages' picture asks from the open shelf, each on a task of its own, so that a
    /// slow one holds up no other.
    func answerPictureAsks() {
        for ask in bridge.pictureAsks() {
            let serial = fetchSerial
            let loader = shelfArt?.loader
            let art = shelfArt?.titles[ask.id]
            let named: String? =
                switch ask.kind {
                case "hero": art?.hero
                case "header": art?.header
                default: art?.logo
                }
            Task { [weak self] in
                var bytes: Data?
                if let loader, let url = named.flatMap({ URL(string: $0) }) {
                    bytes = try? await loader.data(for: url)
                }
                // A newer fetch owns the shelf by now.
                guard let self, serial == fetchSerial else { return }
                bridge.picture(id: ask.id, kind: ask.kind, bytes: bytes)
            }
        }
    }

    /// Each title's first poster that loads. A title this fetch already has a poster for is
    /// skipped.
    private func pushArt(_ games: [GameEntry], poster: @escaping @Sendable (URL) async -> Data?) {
        artTask?.cancel()
        artTask = Task { [weak self] in
            for game in games {
                guard let self, !Task.isCancelled else { return }
                if artShown.contains(game.id) { continue }
                guard let bytes = await Self.firstPoster(game, poster) else { continue }
                // A newer fetch owns the shelf and its `artShown` by now.
                if Task.isCancelled { return }
                bridge.art(id: game.id, bytes: bytes)
                artShown.insert(game.id)
            }
        }
    }

    /// The capsule first, then the header: the same order the touch grid takes.
    private static func firstPoster(
        _ game: GameEntry, _ poster: (URL) async -> Data?
    ) async -> Data? {
        for url in game.art.posterCandidates {
            if let bytes = await poster(url) { return bytes }
        }
        return nil
    }

    // MARK: - hide for me

    /// Hide or show a title for the profile this device is the person of. What the host took,
    /// the cached catalog follows at once: a shown title as the last hidden list had it. The
    /// shell moves the title and shows the line.
    private func setHidden(
        addr: String, mgmt: UInt16, fp: String, profile: String, name: String, appID: String,
        title: String, hidden: Bool
    ) {
        let answer: (Bool, String) -> Void = { [weak self] done, notice in
            self?.bridge.push(
                .hide,
                ConsoleJSON.hideAnswer(
                    fp: fp, profile: profile, appID: appID, hidden: hidden, done: done,
                    notice: notice))
        }
        guard let host = host(fp: fp, addr: addr, port: 0) else {
            return answer(false, String(localized: L10n.appleHostNotSaved))
        }
        guard let target = MgmtTarget.make(host: host, port: mgmt)
            .target(orSay: { answer(false, $0) })
        else { return }
        Task { [weak self] in
            let outcome = await HideForMe.setHidden(
                appID, hidden: hidden, profile: profile, on: target)
            if outcome == .done {
                let back = hidden ? nil : self?.hiddenSeen.first { $0.id == appID }
                await LibraryCache.shared?.noteHidden(
                    appID, back: back, hostID: host.id.uuidString, profile: profile)
            }
            answer(outcome == .done, outcome.notice(hidden: hidden, title: title, name: name))
        }
    }

    /// What a profile hides, for the shell's hidden shelf, then their posters as a shelf's come.
    private func fetchHidden(addr: String, mgmt: UInt16, fp: String, profile: String) {
        let answer: ([GameEntry]?, String) -> Void = { [weak self] games, why in
            self?.bridge.push(
                .hidden, ConsoleJSON.hiddenList(fp: fp, profile: profile, games: games, why: why))
        }
        guard let host = host(fp: fp, addr: addr, port: 0) else {
            return answer(nil, String(localized: L10n.appleHostNotSaved))
        }
        guard let target = MgmtTarget.make(host: host, port: mgmt)
            .target(orSay: { answer(nil, $0) })
        else { return }
        Task { [weak self] in
            let games: [GameEntry]
            do {
                games = try await HideForMe.hidden(profile: profile, on: target)
            } catch {
                return answer(nil, (error as? LocalizedError)?.errorDescription ?? "\(error)")
            }
            self?.hiddenSeen = games
            answer(games, "")
            let loader = LibraryArtLoader(target)
            for game in games {
                guard let bytes = await Self.firstPoster(game, { try? await loader.data(for: $0) })
                else { continue }
                self?.bridge.art(id: game.id, bytes: bytes)
            }
        }
    }

    // MARK: - hosts

    /// The host's profile list, handed back to the shell's connect or Switch-profile screen.
    private func fetchProfiles(addr: String, mgmt: UInt16, fp: String) {
        guard let host = host(fp: fp, addr: addr, port: 0) else {
            pushProfiles(fp, ["Failed": String(localized: L10n.appleHostNotSaved)])
            return
        }
        Task { [weak self] in
            let answer = await ProfileFetch.list(host, mgmt: mgmt)
            switch answer {
            case .listed(let rows?):
                let data = try? JSONEncoder().encode(rows)
                let json = data.flatMap { try? JSONSerialization.jsonObject(with: $0) } ?? []
                self?.pushProfiles(fp, ["Listed": json])
            case .listed(nil):
                self?.pushProfiles(fp, "NoProfiles")
            case .failed:
                self?.pushProfiles(fp, ["Failed": String(localized: L10n.profileLoadFailed)])
            }
        }
    }

    /// A profile's picture for the faces the shell draws. A read that fails leaves the initials.
    private func fetchAvatar(addr: String, mgmt: UInt16, fp: String, url: String) {
        guard let host = host(fp: fp, addr: addr, port: 0),
              case .success(let target) = MgmtTarget.make(host: host, port: mgmt),
              let resolved = LibraryClient.pictureURL(url, on: target)
        else { return }
        let loader = LibraryArtLoader(target)
        Task { [weak self] in
            guard let bytes = try? await loader.data(for: resolved) else { return }
            self?.bridge.avatar(url: url, bytes: bytes)
        }
    }

    /// Starts a profile's stopped seat. A seat that does not start is pushed as `seatWake`; the
    /// shell polls `FetchProfiles` for one that does.
    private func wakeProfile(addr: String, mgmt: UInt16, fp: String, id: String) {
        guard let host = host(fp: fp, addr: addr, port: 0) else { return }
        Task { [weak self] in
            do {
                try await ProfileFetch.wake(host, mgmt: mgmt, id: id)
            } catch {
                self?.bridge.push(.seatWake, ConsoleJSON.seatWake(fp: fp, id: id, error))
            }
        }
    }

    private func pushProfiles(_ fp: String, _ answer: Any) {
        bridge.push(.profiles, ConsoleJSON.string(["fp_hex": fp, "answer": answer]))
    }

    /// The console's entry goes through the form's rules: the address is stored bare, and a
    /// pasted port wins over the field. A saved host that answers there takes the address
    /// (`HostStore.addTyped`), said in a notice.
    private func saveHost(name: String, addr: String, port: UInt16) {
        var host = StoredHost(name: "", address: "")
        HostFormDraft(name: name, address: addr, port: String(port)).apply(to: &host)
        Task { [weak self] in
            guard let self, let joined = await store.addTyped(host) else { return }
            notice(L10n.hostsAddressJoined(host: joined.displayName))
            pushHosts()
        }
    }

    private func updateHost(key: String, name: String, addr: String, port: UInt16) {
        guard var host = host(key: key) else { return }
        HostFormDraft(name: name, address: addr, port: String(port)).apply(to: &host)
        store.update(host)
    }

    /// One edit of a saved host's Addresses list, by the rule the host's own page uses. No
    /// `port` is the host's own, which only an added address may leave out.
    private func editAddresses(
        _ command: ConsoleBridge.Command, key: String, addr: String, port: UInt16?
    ) {
        guard var host = host(key: key) else { return }
        let port = port ?? host.port
        switch command {
        case .addHostAddress: host.giveAddress(addr, port: port)
        case .removeHostAddress: host.removeAddress(addr, port: port)
        default: host.move(to: addr, port: port)
        }
        store.update(host)
    }

    /// The host's default binding, or with `game` that one title's. A nil `preset` clears either.
    private func bindPreset(key: String, game: String?, preset: String?) {
        guard var host = host(key: key) else { return }
        if let game {
            host.bindGamePreset(game, presetID: preset)
        } else {
            host.presetID = preset
        }
        store.update(host)
    }

    /// Wake the host on row `key`; with `thenConnect`, connect once it answers, with the preset
    /// a pinned card's key carries.
    private func wake(key: String, thenConnect: Bool) {
        guard let host = host(key: key) else { return }
        let preset = PresetSelection(presetID: ConsoleJSON.preset(ofKey: key))
        waker.start(
            host: host, connectsAfter: thenConnect, macs: host.wakeMacs, lastIP: host.address,
            isOnline: { [weak self] in
                guard let self, await store.isReachable(host, discovery: discovery)
                else { return false }
                // The wake card reads this set.
                store.probedOnline.insert(host.id)
                return true
            },
            onOnline: { [weak self] in
                guard let self else { return }
                bridge.push(.wake, "null")
                // Only a remembered pick plays unasked, as the console's own connect.
                let remembered = host.pickedProfile.flatMap { $0.remember ? $0.id : nil }
                if thenConnect { actions.connect(host, preset, .send(remembered)) }
            })
    }

    /// The wake card the shell draws, from the waker's own state: under the console's `Wake`
    /// for that row, else unasked, which the console shows only with no card of its own up.
    func pushWake() {
        guard let waking = waker.waking, let host = store.hosts.first(where: { $0.id == waking.hostID })
        else {
            bridge.push(.wake, "null")
            return
        }
        let fp = host.pinnedSHA256?.map { String(format: "%02x", $0) }.joined() ?? ""
        let key = ConsoleJSON.rowKey(fp, host.address, host.port)
        let req = wakeReq.flatMap { $0.key == key ? $0.req : nil } ?? ConsoleJSON.unasked
        bridge.push(
            .wake,
            ConsoleJSON.wake(
                req: req, key: key, name: waking.hostName,
                seconds: waking.seconds, timedOut: waking.timedOut,
                online: store.probedOnline.contains(host.id),
                thenConnect: waking.connectsAfter))
    }

    // MARK: - pairing, logs and host actions

    private func pair(addr: String, port: UInt16, pin: String, deviceName: String, req: Any) {
        bridge.push(.pair, ConsoleJSON.pairBusy(req))
        accessRequest = UUID() // a request still waiting answers no screen now
        ceremony.run(host: addr, port: port, pin: pin, clientName: deviceName) { [weak self] host in
            self?.paired(addr: addr, port: port, as: host, req: req)
        }
    }

    /// What is stated of the host the console names by `fp`: by the link whose pairing the app
    /// raised here, else by the advert at `addr:port`.
    private func stated(fp: String, addr: String, port: UInt16) -> HostPins? {
        let advert = discovery.hosts.first { $0.host == addr && $0.port == port }?.pins
        return [pairPins, advert].compactMap { $0 }.first { $0.name.hexLower == fp.lowercased() }
            ?? HostPins(fp: fp, pq: nil)
    }

    /// No PIN: wait for the host's operator, held to the saved record's pins or the advert's. The
    /// Pair screen shows the wait's code once the host asked. Never streams.
    private func requestAccess(
        addr: String, port: UInt16, fpHex: String, deviceName: String, req: Any
    ) {
        bridge.push(.pair, ConsoleJSON.pairBusy(req))
        let token = UUID()
        accessRequest = token
        let pins = store.hosts.pins(
            for: host(fp: fpHex, addr: addr, port: port)
                ?? StoredHost(name: "", address: addr, port: port),
            stated: stated(fp: fpHex, addr: addr, port: port))
        let name = deviceName.isEmpty ? DeviceName.current : deviceName
        let asked: OnPending = { [weak self] code in
            Task { @MainActor in
                guard let self, self.accessRequest == token else { return }
                self.show(deviceCode: code)
            }
        }
        Task { @MainActor [weak self] in
            let result = await Task.detached(priority: .userInitiated) {
                Result {
                    // The console offers a request only for a host that advertised one.
                    guard let pins else { throw PunktfunkClientError.invalidPin }
                    return try PunktfunkKit.requestAccess(
                        host: addr, port: port,
                        identity: ClientIdentityStore.shared.loadForPairing(),
                        pq: ClientIdentityStore.postQuantum.loadForPairing(), pins: pins,
                        name: name, onPending: asked)
                }
            }.value
            guard let self, accessRequest == token else { return }
            switch result {
            case .success(let host):
                paired(addr: addr, port: port, as: host, req: req)
            case .failure(let error):
                let hostName = host(fp: "", addr: addr, port: port)?.displayName ?? addr
                let why = ConnectOffer.failureMessage(
                    error, hostName: hostName, pinned: false, requestAccess: true,
                    callerRecovers: false)
                bridge.push(.pair, ConsoleJSON.pairFailed(req, why ?? ""))
            }
        }
    }

    /// Pin what the pairing gave and tell the Pair screen that sent `req`. The record is the one
    /// a command naming that fingerprint at `addr:port` means (`ConsoleJSON.host`), else the
    /// advert there, saved as a tap on it would.
    private func paired(addr: String, port: UInt16, as paired: PairedHost, req: Any) {
        let fp = paired.fingerprint.map { String(format: "%02x", $0) }.joined()
        let host = self.host(fp: fp, addr: addr, port: port)
            ?? saveAdvert(addr: addr, port: port, fp: fp)
        let kept = store.pin(host.id, fingerprint: paired.fingerprint, pqPin: paired.pqPin)
        actions.paired(kept ?? host, paired)
        bridge.push(.pair, ConsoleJSON.pairPaired(req, key: fp))
        pushHosts()
    }

    /// The advert at `addr:port` that answered as `fp`, or a bare record when it has gone quiet.
    private func saveAdvert(addr: String, port: UInt16, fp: String) -> StoredHost {
        let advert = discovery.hosts.first {
            $0.host == addr && $0.port == port && $0.matches(pin: fp, address: addr, port: port)
        }
        let host = advert.map(StoredHost.init(advert:))
            ?? StoredHost(name: "", address: addr, port: port)
        store.add(host)
        return host
    }

    private func sendLogs(fp: String, addr: String) {
        guard let host = host(fp: fp, addr: addr, port: 0) else { return }
        Task { [weak self] in
            let sent = await SendLogs.toHost(host)
            self?.notice(sent.message)
        }
    }

    /// End a title this device launched, as `profile` on a split side, say how it went, then
    /// re-read what the host runs so the poster's badge follows.
    private func endGame(
        addr: String, mgmt: UInt16, fp: String, appID: String, title: String, profile: String?
    ) {
        guard let host = host(fp: fp, addr: addr, port: 0),
              let target = MgmtTarget.make(host: host, port: mgmt).target(orSay: notice)
        else { return }
        Task { [weak self] in
            let outcome = await LibraryClient.endGame(appID: appID, as: profile, on: target)
            self?.notice(outcome.notice(title: title))
            self?.fetchLibrary(addr: addr, mgmt: mgmt, fp: fp, refreshOnly: true)
        }
    }

    /// Start, resume, pause or remove a title's download, say how it went, then re-read the host:
    /// the whole catalog after a removal (the tile turns to "not installed"), else `/status`.
    private func changeInstall(
        addr: String, mgmt: UInt16, fp: String, appID: String, title: String, action: InstallAction
    ) {
        guard let host = host(fp: fp, addr: addr, port: 0),
              let target = MgmtTarget.make(host: host, port: mgmt).target(orSay: notice)
        else { return }
        Task { [weak self] in
            let outcome = await LibraryClient.changeInstall(appID: appID, action: action, on: target)
            self?.notice(outcome.notice(action, title: title))
            let removed = outcome == .done && action == .remove
            self?.fetchLibrary(addr: addr, mgmt: mgmt, fp: fp, refreshOnly: !removed)
        }
    }

    /// Write a Screen row's pick on the host, as `profile` on a split side. Only a refusal says
    /// anything: the pick shows on the card once the rows come back.
    private func setScreen(
        fp: String, mgmt: UInt16, pick: ScreenPick?, label: String, profile: String?
    ) {
        guard let host = host(fp: fp, addr: "", port: 0), let pick else { return }
        Task { [weak self] in
            if let why = await self?.screens.pick(
                pick, label: label, as: profile, on: host, port: mgmt)
            {
                self?.notice(why)
            }
        }
    }

    /// The notice is `HostPower.invoke`'s sentence, the one the host card shows.
    private func hostAction(fp: String, id: String) {
        guard let host = host(fp: fp, addr: "", port: 0),
            let action = power.actions(for: host).first(where: { $0.id == id })
        else { return }
        Task { [weak self] in
            guard let outcome = await self?.power.invoke(action, on: host) else { return }
            self?.notice(outcome.message)
        }
    }
}
