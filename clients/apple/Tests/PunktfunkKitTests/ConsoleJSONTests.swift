import GameController
import XCTest

@testable import PunktfunkKit
import PunktfunkShared

/// What this client hands the console. The shapes are the Rust model's, so the assertions are
/// about the keys those structs deserialize — a renamed key here is a row that silently empties.
final class ConsoleJSONTests: XCTestCase {
    private func host(name: String, paired: Bool = true) -> StoredHost {
        var h = StoredHost(name: name, address: "192.168.1.10")
        h.port = 9777
        h.pinnedSHA256 = paired ? Data([0xab, 0xcd]) : nil
        h.macAddresses = ["aa:bb:cc:dd:ee:ff"]
        h.osChain = "linux/fedora"
        h.lastConnected = Date(timeIntervalSince1970: 1_700_000_000)
        return h
    }

    private func rows(_ json: String) throws -> [[String: Any]] {
        let data = try XCTUnwrap(json.data(using: .utf8))
        return try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [[String: Any]])
    }

    /// The console reads `keep_addr` on every row, so a host that never set it still carries it.
    func testHostRowsCarryKeepAddr() throws {
        var kept = host(name: "Kept")
        kept.keepAddress = true
        let plain = host(name: "Plain", paired: false)
        let stranger = DiscoveredHost(
            id: "Den", name: "Den", host: "192.168.1.77", port: 9777, fingerprintHex: "ef01",
            pqFingerprintHex: nil,
            requiresPairing: false, allowsTofu: false, macAddresses: [], osChain: "", mgmtPort: nil)
        let rows = try rows(ConsoleJSON.hostRows(
            saved: [kept, plain], discovered: [stranger], online: [], presets: []))
        XCTAssertEqual(rows.map { $0["keep_addr"] as? Bool }, [true, false, false])
    }

    /// A paired host, its pinned preset card and a discovered stranger, in carousel order.
    func testHostRowsCarryTheModelsKeys() throws {
        var saved = host(name: "Desk")
        saved.pinnedPresetIDs = ["p1"]
        saved.gamePresets = ["halo": "p1"]
        let preset = StreamPreset(name: "Couch", id: "p1")
        let game = try JSONDecoder().decode(
            RunningGame.self,
            from: Data(#"{"app_id":"halo","title":"Halo","state":"running","endable":true}"#.utf8))
        let json = ConsoleJSON.hostRows(
            saved: [saved], discovered: [], online: [saved.id], presets: [preset],
            resume: ["abcd": game])
        let rows = try rows(json)
        XCTAssertEqual(rows.count, 2, "the host and its pinned card")
        for row in rows {
            XCTAssertEqual(row["resume"] as? [String: String], ["id": "halo", "title": "Halo"])
        }

        let row = rows[0]
        XCTAssertEqual(row["key"] as? String, "abcd", "a paired row is keyed by fingerprint")
        XCTAssertEqual(row["id"] as? String, saved.id.uuidString)
        XCTAssertEqual(row["name"] as? String, "Desk")
        XCTAssertEqual(row["port"] as? Int, 9777)
        XCTAssertEqual(row["paired"] as? Bool, true)
        XCTAssertEqual(row["online"] as? Bool, true)
        XCTAssertEqual(row["can_wake"] as? Bool, false, "an online host is not woken")
        XCTAssertEqual(row["os"] as? String, "linux/fedora")
        XCTAssertEqual(row["last_used"] as? Int, 1_700_000_000)
        XCTAssertTrue(row["pin"] is NSNull, "the primary tile carries no pin")
        XCTAssertEqual(
            row["game_presets"] as? [String: String], ["halo": "p1"],
            "the bind screen marks a title's preset from this map")

        let card = rows[1]
        XCTAssertEqual(
            card["key"] as? String, "abcd\u{0}p1", "a pinned card's key rides the preset id")
        XCTAssertEqual((card["pin"] as? [String: Any])?["name"] as? String, "Couch")
        XCTAssertTrue(card["bound_preset"] is NSNull)
    }

    /// `clients/shared/host-row-vectors.json`: the rows the Kotlin and desktop producers send
    /// too, so a player moving between devices finds one carousel. Every field a row builder
    /// derives is compared; a key this client leaves out reads as the Rust model's default. A case
    /// that names this device's own host is the desktop's: this client never runs one.
    func testHostRowsMatchTheSharedVectors() throws {
        let doc = try sharedVectors("host-row-vectors.json")
        let defaults: [String: Any] = [
            "id": NSNull(), "clipboard_sync": false, "keep_addr": false, "auto_wake_off": false,
            "game_presets": [String: String](), "profile": NSNull(), "local": false,
            "addrs": [Any](),
        ]
        for c in try XCTUnwrap(doc["cases"] as? [[String: Any]]) where c["here"] is NSNull {
            let name = c["name"] as? String ?? "?"
            var ids: [String: UUID] = [:]
            let saved = try XCTUnwrap(c["saved"] as? [[String: Any]], name).map { h in
                let id = UUID()
                ids[h["id"] as? String ?? ""] = id
                // A pin is the pairing here: the vectors pair exactly the records with one.
                let fp = h["fp"] as? String ?? ""
                var host = StoredHost(
                    id: id, name: h["name"] as? String ?? "", address: h["addr"] as? String ?? "",
                    port: UInt16(h["port"] as? Int ?? 0),
                    pinnedSHA256: fp.isEmpty ? nil : Data(hex: fp),
                    lastConnected: (h["last_used"] as? Int).map {
                        Date(timeIntervalSince1970: TimeInterval($0))
                    },
                    mgmtPort: (h["mgmt_port"] as? Int).map { UInt16($0) },
                    macAddresses: h["mac"] as? [String], clipboardSync: h["clipboard"] as? Bool,
                    presetID: h["preset"] as? String, pinnedPresetIDs: h["pins"] as? [String],
                    addedAt: (h["added"] as? Int).map { Date(timeIntervalSince1970: TimeInterval($0)) },
                    osChain: h["os"] as? String, gamePresets: h["game_presets"] as? [String: String],
                    keepAddress: h["keep_addr"] as? Bool)
                let given = (h["added_addrs"] as? [[String: Any]] ?? []).map {
                    HostEndpoint(
                        address: $0["addr"] as? String ?? "", port: UInt16($0["port"] as? Int ?? 0))
                }
                host.addedAddresses = given.isEmpty ? nil : given
                host.pickedProfile = (h["profile"] as? [String: Any]).map {
                    ProfilePick(
                        id: $0["id"] as? String ?? "", displayName: $0["display_name"] as? String ?? "",
                        remember: $0["remember"] as? Bool ?? false)
                }
                return host
            }
            let discovered = try XCTUnwrap(c["discovered"] as? [[String: Any]], name).map { d in
                DiscoveredHost(
                    id: d["name"] as? String ?? "", name: d["name"] as? String ?? "",
                    host: d["addr"] as? String ?? "", port: UInt16(d["port"] as? Int ?? 0),
                    fingerprintHex: (d["fp"] as? String).flatMap { $0.isEmpty ? nil : $0 },
                    pqFingerprintHex: nil,
                    requiresPairing: false, allowsTofu: false, macAddresses: [],
                    osChain: d["os"] as? String ?? "",
                    mgmtPort: (d["mgmt_port"] as? Int).map { UInt16($0) })
            }
            let online = Set((c["online"] as? [String] ?? []).compactMap { ids[$0] })
            let presets = (c["presets"] as? [String] ?? []).map { StreamPreset(name: $0, id: $0) }
            let got = try rows(ConsoleJSON.hostRows(
                saved: saved, discovered: discovered, online: online, presets: presets,
                autoWake: try XCTUnwrap(c["auto_wake"] as? Bool, name)))
            let want = try XCTUnwrap(c["rows"] as? [[String: Any]], name)
            XCTAssertEqual(got.count, want.count, "\(name) row count")
            for (i, (w, g)) in zip(want, got).enumerated() {
                let at = "\(name) row \(i)"
                for (k, expected) in w {
                    var expected = expected
                    let written: Any
                    switch k {
                    case "pin", "bound_preset":
                        written = (g[k] as? [String: Any])?["id"] ?? NSNull()
                    case "id":
                        // This client mints its own record ids; the vector's name each one.
                        expected = (expected as? String).flatMap { ids[$0]?.uuidString } ?? NSNull()
                        written = g[k] ?? NSNull()
                    default:
                        written = g[k] ?? defaults[k] ?? NSNull()
                    }
                    XCTAssertTrue(
                        (written as AnyObject).isEqual(expected), "\(at) \(k): \(written) ≠ \(expected)")
                }
            }
        }
    }

    /// An unpaired host that is offline and has a MAC offers Wake, and is keyed by address.
    func testAnOfflineHostOffersWake() throws {
        let saved = host(name: "Attic", paired: false)
        let row = try XCTUnwrap(
            rows(ConsoleJSON.hostRows(saved: [saved], discovered: [], online: [], presets: []))
                .first)
        XCTAssertEqual(row["key"] as? String, "192.168.1.10:9777")
        XCTAssertEqual(row["paired"] as? Bool, false)
        XCTAssertEqual(row["can_wake"] as? Bool, true)
    }

    /// A host no probe has answered for says so, and is not called asleep.
    func testAHostNotYetProbedSaysUnasked() throws {
        let saved = host(name: "Attic")
        let row = try XCTUnwrap(
            rows(ConsoleJSON.hostRows(
                saved: [saved], discovered: [], online: [], presets: [], asked: [])).first)
        XCTAssertEqual(row["unasked"] as? Bool, true)
        XCTAssertEqual(row["can_wake"] as? Bool, false)
    }

    /// The pads push in `bridge::PadsJson`'s shape: the legend names the active pad, battery
    /// is a percentage or null.
    func testPadsCarryTheCardsFields() throws {
        let pad = ConsoleJSON.Pad(
            name: "DualSense", key: "DualSense|Gamepad", pref: 2, detail: "Gamepad",
            forwarded: true, rumble: true, battery: 0.42, charging: false)
        var wired = pad
        wired.key = "Xbox|Gamepad"
        wired.battery = nil
        let data = try XCTUnwrap(ConsoleJSON.pads([pad, wired], active: pad).data(using: .utf8))
        let doc = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(doc["label"] as? String, "DualSense")
        XCTAssertEqual(doc["pref"] as? Int, 2)
        let pads = try XCTUnwrap(doc["pads"] as? [[String: Any]])
        XCTAssertEqual(pads.first?["key"] as? String, "DualSense|Gamepad")
        XCTAssertEqual((pads.first?["battery"] as? [String: Any])?["percent"] as? Int, 42)
        XCTAssertTrue(pads.last?["battery"] is NSNull)
    }

    /// A GameController pad's input test: the bits a stream would send, by the drawing's names.
    /// No pad under test still carries the B hold that ends it.
    @MainActor func testAPadTestReadsWhatAStreamSends() throws {
        let read = { (g: GCExtendedGamepad?, leave: Bool) -> [String: Any] in
            let data = try XCTUnwrap(ConsoleJSON.padTest(g, leave: leave).data(using: .utf8))
            return try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        }
        let g = try XCTUnwrap(GCController.withExtendedGamepad().extendedGamepad)
        g.buttonA.setValue(1)
        g.leftShoulder.setValue(1)
        g.rightTrigger.setValue(1)
        g.leftThumbstick.setValueForXAxis(0, yAxis: 1)
        let doc = try read(g, false)
        XCTAssertEqual(doc["held"] as? [String], ["A", "LB", "RT"])
        XCTAssertEqual(doc["leave"] as? Bool, false)
        let axes = try XCTUnwrap(doc["axes"] as? [[Any]])
        XCTAssertEqual(axes[1][1] as? Double, -1, "GameController's +y is up, the test's down")
        XCTAssertEqual(axes.count, 6, "no touchpad, no finger")
        XCTAssertEqual(try read(nil, true)["leave"] as? Bool, true)
    }

    /// The launch hold over a stream that captured a Steam Controller 2 names that controller,
    /// whatever else is connected, until the stream lets go of it. Another side's console keeps
    /// its own.
    func testTheLegendNamesTheCapturedSteamController() throws {
        let ds = ConsoleJSON.Pad(
            name: "DualSense", key: "DualSense|Gamepad", pref: 2, detail: "Gamepad",
            forwarded: true, rumble: true, battery: nil, charging: false)
        let (here, beside) = (UUID(), UUID())
        func pref(_ hold: GamepadManager.Sc2Hold?, active: ConsoleJSON.Pad?, on side: UUID) throws -> Int? {
            let json = ConsoleJSON.pads([], active: active, captured: hold?.kind(on: side))
            let doc = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any]
            return doc?["pref"] as? Int
        }
        let steam = Int(PunktfunkConnection.GamepadType.steamController2.rawValue)
        var hold = GamepadManager.Sc2Hold(side: here, kind: .steamController2)
        XCTAssertEqual(try pref(hold, active: nil, on: here), steam)
        XCTAssertEqual(try pref(hold, active: ds, on: here), steam)
        XCTAssertNil(try pref(hold, active: nil, on: beside))
        XCTAssertEqual(try pref(hold, active: ds, on: beside), 2)
        hold.kind = nil // it powered off
        XCTAssertNil(try pref(hold, active: nil, on: here))
        XCTAssertEqual(try pref(hold, active: ds, on: here), 2)
        XCTAssertEqual(try pref(nil, active: ds, on: here), 2, "the stream ended")
    }

    /// The manager keeps the capture's pad for its own side, from the claim to the power-off or
    /// the stream's end. A hold that ends unclaimed still tells the console to push its legend.
    @MainActor
    func testTheManagerNamesTheCaptureOnItsSideOnly() {
        let manager = GamepadManager.shared
        let (here, beside) = (UUID(), UUID())
        defer { manager.claimSc2(0, kind: nil); manager.holdSc2Hardware(for: nil) }
        manager.holdSc2Hardware(for: here)
        var pushes = 0
        let watching = manager.objectWillChange.sink { pushes += 1 }
        manager.holdSc2Hardware(for: nil)
        XCTAssertGreaterThan(pushes, 0, "it ended unclaimed")
        watching.cancel()

        manager.holdSc2Hardware(for: here)
        manager.claimSc2(1, kind: .steamController2)
        XCTAssertEqual(manager.steamController2Claims, 1)
        XCTAssertEqual(manager.capturedSc2Kind(on: here), .steamController2)
        XCTAssertNil(manager.capturedSc2Kind(on: beside))
        manager.claimSc2(0, kind: nil)
        XCTAssertNil(manager.capturedSc2Kind(on: here), "it powered off")
        manager.claimSc2(1, kind: .steamController)
        manager.holdSc2Hardware(for: nil)
        XCTAssertNil(manager.capturedSc2Kind(on: here), "the stream ended")
    }

    /// The iOS SC2 menu pad's input test: the GameController path's names and signs.
    func testSc2PadTestUsesTheGameControllerNames() throws {
        var s = Sc2Device.State()
        s.buttons = Sc2Device.btnA | Sc2Device.btnView | Sc2Device.btnMenu | Sc2Device.btnDpadUp
        s.lsY = 32767
        s.rt = 255
        let data = try XCTUnwrap(ConsoleJSON.padTest(sc2: s).data(using: .utf8))
        let doc = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(doc["held"] as? [String], ["A", "Back", "Start", "Up", "RT"])
        let axes = try XCTUnwrap(doc["axes"] as? [[Any]])
        XCTAssertEqual(axes[1][0] as? String, "LY")
        XCTAssertEqual(axes[1][1] as? Double, -1)
        XCTAssertEqual(axes[5][1] as? Double, 1)
        XCTAssertEqual(axes.count, 6, "no touch, no trackpad axes")
    }

    /// The SC2's grips, ⋯ and trackpads by the drawing's names; a finger only on a touched pad.
    func testSc2PadTestCarriesGripsAndTrackpads() throws {
        var s = Sc2Device.State()
        s.buttons = Sc2Device.btnL4 | Sc2Device.btnR5 | Sc2Device.btnQAM
            | Sc2Device.btnLPadClick | Sc2Device.btnLPadTouch
        s.lpadX = -16384
        s.lpadY = 16384
        s.rpadX = 9000 // untouched: no finger
        let data = try XCTUnwrap(
            ConsoleJSON.padTest(sc2: s, kind: .steamController2).data(using: .utf8))
        let doc = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(doc["held"] as? [String], ["Misc", "L4", "R5", "LPad"])
        XCTAssertEqual(
            doc["pref"] as? Int, Int(PunktfunkConnection.GamepadType.steamController2.rawValue))
        let axes = try XCTUnwrap(doc["axes"] as? [[Any]])
        XCTAssertEqual(axes.count, 8)
        XCTAssertEqual(axes[6][0] as? String, "LPadX")
        XCTAssertEqual(axes[6][1] as? Double, -0.5)
        XCTAssertEqual(axes[7][0] as? String, "LPadY")
        XCTAssertEqual(axes[7][1] as? Double, -0.5, "device +y up, the test's down")
    }

    /// The Recent and Most played sorts read `stats`; a title the host never launched has none.
    func testLibraryGamesCarryPlayStats() throws {
        let wire = #"""
            [{"id": "steam:1", "store": "steam", "title": "Played", "art": {},
              "stats": {"last_played_unix_ms": 1757160000000, "play_time_ms": 5400000,
                        "last_run_ms": 2700000, "launch_count": 12}},
             {"id": "steam:2", "store": "steam", "title": "Never", "art": {}}]
            """#
        let games = try JSONDecoder().decode([GameEntry].self, from: Data(wire.utf8))
        let push = ConsoleJSON.libraryGames(ConsoleJSON.unasked, games)
        let doc = try JSONSerialization.jsonObject(with: Data(push.utf8)) as? [String: Any]
        let out = try XCTUnwrap(doc?["games"] as? [[String: Any]])
        let stats = try XCTUnwrap(out.first?["stats"] as? [String: Any])
        XCTAssertEqual(stats["last_played_unix_ms"] as? UInt64, 1_757_160_000_000)
        XCTAssertEqual(stats["play_time_ms"] as? UInt64, 5_400_000)
        XCTAssertEqual(stats["launch_count"] as? Int, 12)
        XCTAssertTrue(out.last?["stats"] is NSNull)
    }

    /// The console builds a resource name from `icon`: only `[a-z0-9-]`, as core checks it.
    func testLibraryGamesDropANonAsciiIcon() throws {
        let wire = #"""
            [{"id": "a", "store": "steam", "title": "A", "art": {}, "icon": "steam-2"},
             {"id": "b", "store": "steam", "title": "B", "art": {}, "icon": "café"},
             {"id": "c", "store": "steam", "title": "C", "art": {}, "icon": "x٣"}]
            """#
        let games = try JSONDecoder().decode([GameEntry].self, from: Data(wire.utf8))
        let push = ConsoleJSON.libraryGames(ConsoleJSON.unasked, games)
        let doc = try JSONSerialization.jsonObject(with: Data(push.utf8)) as? [String: Any]
        let icons = try XCTUnwrap(doc?["games"] as? [[String: Any]]).map { $0["icon"] as? String }
        XCTAssertEqual(icons, ["steam-2", "", ""])
    }

    /// The Pair screen offers a request for access only on a row with a fingerprint. A host that
    /// asked to pair again takes the PIN alone, whatever its record holds.
    func testThePairScreenOffersARequestOnlyWithPins() throws {
        let (saved, name) = (host(name: "Desk"), Data(repeating: 0xab, count: 32))
        func shown(_ pins: HostPins?) throws -> String? {
            let json = ConsoleJSON.pairEntry(saved, pins: pins, presets: [])
            let entry = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any]
            return (entry?["pair"] as? [String: Any])?["fp_hex"] as? String
        }
        XCTAssertEqual(try shown(nil), "")
        XCTAssertEqual(try shown(HostPins(name: name, pq: nil)), name.hexLower)
    }

    func testKnownHostsCarryWhatALinkNeeds() throws {
        let saved = host(name: "Desk")
        let data = try XCTUnwrap(ConsoleJSON.knownHosts([saved]).data(using: .utf8))
        let doc = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        let entry = try XCTUnwrap((doc["hosts"] as? [[String: Any]])?.first)
        XCTAssertEqual(entry["fp_hex"] as? String, "abcd")
        XCTAssertEqual(entry["mac"] as? [String], ["aa:bb:cc:dd:ee:ff"])
        XCTAssertEqual(entry["id"] as? String, saved.id.uuidString)
    }

    /// The settings document: the app's keys over the console's own, and the two that are
    /// stored as wire integers here but named in the console.
    func testSettingsDocumentCarriesBothSides() throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "console-json-tests"))
        defaults.removePersistentDomain(forName: "console-json-tests")
        // A key only the console owns (this client has no decoder pick), from an earlier save.
        defaults.set(["decoder": "native-vulkan"], forKey: ConsoleSettings.documentKey)
        defaults.set(2, forKey: DefaultsKey.compositor)
        defaults.set(48_000, forKey: DefaultsKey.bitrateKbps)
        defaults.set("off", forKey: DefaultsKey.statsVerbosity)

        let doc = ConsoleSettings.document(defaults)
        XCTAssertEqual(
            doc["decoder"] as? String, "native-vulkan", "the console's own key survives")
        XCTAssertEqual(doc["bitrate_kbps"] as? Int, 48_000)
        XCTAssertEqual(doc["compositor"] as? String, "wlroots", "the wire integer is named")
        XCTAssertEqual(doc["show_stats"] as? Bool, false, "derived from the tier")
        XCTAssertEqual(doc["hdr_enabled"] as? Bool, true, "an unwritten key reads as the app does")

        ConsoleSettings.apply(
            ["bitrate_kbps": 20_000, "compositor": "gamescope", "vsync": true], defaults)
        XCTAssertEqual(defaults.integer(forKey: DefaultsKey.bitrateKbps), 20_000)
        XCTAssertEqual(defaults.integer(forKey: DefaultsKey.compositor), 4)
        XCTAssertTrue(defaults.bool(forKey: DefaultsKey.vsync))
        defaults.removePersistentDomain(forName: "console-json-tests")
    }

    /// The console's document has no `default_host` key once the player clears the default
    /// (the Rust field skips `None`), so a save without the key clears this app's default too.
    func testAConsoleSaveWithoutADefaultHostClearsIt() throws {
        let suite = "console-default-host-tests"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defaults.removePersistentDomain(forName: suite)
        defer { defaults.removePersistentDomain(forName: suite) }

        ConsoleSettings.apply(["default_host": "desk"], defaults)
        XCTAssertEqual(defaults.string(forKey: DefaultsKey.defaultHost), "desk")
        ConsoleSettings.apply(["vsync": true], defaults)
        XCTAssertEqual(defaults.string(forKey: DefaultsKey.defaultHost), "")
        XCTAssertTrue(ConsoleSettings.document(defaults)["default_host"] is NSNull)
    }

    /// A JSON null is no property-list value, and storing one raises: the base document is
    /// kept without them, at any depth.
    func testASavedDocumentIsStoredWithoutItsNulls() throws {
        let suite = "console-null-tests"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defaults.removePersistentDomain(forName: suite)
        defer { defaults.removePersistentDomain(forName: suite) }

        ConsoleSettings.apply(
            ["decoder": NSNull(), "vsync": true,
             "pads": ["a": ["speaker_volume": NSNull(), "name": "couch"]]],
            defaults)
        let stored = try XCTUnwrap(defaults.dictionary(forKey: ConsoleSettings.documentKey))
        XCTAssertNil(stored["decoder"])
        XCTAssertEqual(stored["vsync"] as? Bool, true)
        let pad = (stored["pads"] as? [String: [String: Any]])?["a"]
        XCTAssertEqual(pad?["name"] as? String, "couch")
        XCTAssertNil(pad?["speaker_volume"])
    }

    /// A preset the console saved lands on this app's copy: the console's keys set or clear,
    /// the compositor comes back as its wire number, and an override only this app edits stays.
    func testAConsoleSaveKeepsWhatOnlyThisAppEdits() {
        var base = SettingsOverlay()
        base.modifierLayout = "pc"
        base.codec = "hevc"
        base.bitrateKbps = 20_000
        let merged = ConsoleJSON.overlay(
            ["bitrate_kbps": 50_000, "compositor": "gamescope", "hdr_enabled": false],
            over: base)
        XCTAssertEqual(merged.bitrateKbps, 50_000)
        XCTAssertEqual(merged.compositor, 4)
        XCTAssertEqual(merged.hdrEnabled, false)
        XCTAssertNil(merged.codec, "the console cleared it")
        XCTAssertEqual(merged.modifierLayout, "pc", "only this app edits it")
    }

    /// The console's preset editor reads, sets and clears the host screen, and a card's preset
    /// chip carries it for the card's Screen section.
    func testTheHostScreenCrossesTheBridge() throws {
        var pinned = SettingsOverlay()
        pinned.hostScreen = "second"
        let set = ConsoleJSON.overlay(["host_screen": "monitor:DP-1"], over: pinned)
        XCTAssertEqual(set.hostScreen, "monitor:DP-1")
        XCTAssertNil(ConsoleJSON.overlay([:], over: pinned).hostScreen, "the console cleared it")

        var saved = host(name: "Desk")
        saved.presetID = "p1"
        let preset = StreamPreset(name: "Couch", id: "p1", overrides: pinned)
        let row = try XCTUnwrap(
            rows(ConsoleJSON.hostRows(
                saved: [saved], discovered: [], online: [saved.id], presets: [preset])).first)
        let chip = try XCTUnwrap(row["bound_preset"] as? [String: Any])
        XCTAssertEqual(chip["host_screen"] as? String, "second")
        let catalog = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(ConsoleJSON.presets([preset]).utf8))
                as? [[String: Any]])
        let overrides = try XCTUnwrap(catalog.first?["overrides"] as? [String: Any])
        XCTAssertEqual(overrides["host_screen"] as? String, "second")
    }

    /// `clients/shared/console-bridge-vectors.json`: the models this client writes match its
    /// samples, each answer under its command sample's `req`, and the menu, phase and push
    /// codes match its table. `Phase` has no retired code.
    func testBridgeShapesMatchTheSharedVectors() throws {
        let doc = try sharedVectors("console-bridge-vectors.json")
        let models = try XCTUnwrap(doc["models"] as? [String: [Any]])
        let commands = try XCTUnwrap(doc["commands"] as? [Any])
        func req(_ command: String) throws -> Any {
            let body = commands.lazy.compactMap { ($0 as? [String: Any])?[command] }.first
            return try XCTUnwrap((body as? [String: Any])?["req"], "\(command) carries a req")
        }
        // Every key written is in the sample with its value; one left out is one Rust defaults.
        func within(_ got: Any, _ want: Any) -> Bool {
            if let g = got as? [String: Any], let w = want as? [String: Any] {
                return g.allSatisfy { k, v in w[k].map { within(v, $0) } ?? false }
            }
            if let g = got as? [Any], let w = want as? [Any] {
                return g.count == w.count && zip(g, w).allSatisfy { within($0, $1) }
            }
            return (got as AnyObject).isEqual(want)
        }
        func check(_ model: String, _ i: Int, _ written: String, exact: Bool = true) throws {
            let got = try JSONSerialization.jsonObject(
                with: Data(written.utf8), options: .fragmentsAllowed)
            let want = try XCTUnwrap(models[model]?[i], "\(model)[\(i)]")
            let same = exact ? (got as AnyObject).isEqual(want) : within(got, want)
            XCTAssertTrue(same, "\(model)[\(i)] wrote \(written)")
        }

        let pair = try req("Pair")
        try check("PairStatus", 1, ConsoleJSON.pairBusy(pair))
        try check("PairStatus", 2, ConsoleJSON.pairFailed(pair, "Wrong PIN."))
        try check("PairStatus", 3, ConsoleJSON.pairPaired(pair, key: "ab12"))
        try check(
            "WakeStatus", 0,
            ConsoleJSON.wake(
                req: try req("Wake"), key: "ab12", name: "Desk", seconds: 12, timedOut: false,
                online: true, thenConnect: true))
        let fetch = try req("FetchLibrary")
        try check("PhasePush", 2, ConsoleJSON.libraryPhase(fetch, "Ready"))
        try check(
            "PhasePush", 3,
            ConsoleJSON.libraryError(
                fetch, title: "Not paired", body: "Pair this device first.", canRetry: false))
        try check(
            "PhasePush", 4,
            ConsoleJSON.libraryError(
                fetch, title: "Not paired", body: "Pair this device first.", canRetry: false,
                pair: true))
        let wire = #"{"id": "steam:570", "store": "steam", "title": "Dota 2", "art": {}}"#
        let dota = try JSONDecoder().decode(GameEntry.self, from: Data(wire.utf8))
        try check("GamesPush", 0, ConsoleJSON.libraryGames(fetch, [dota]))
        let cyberpunk = try JSONDecoder().decode(GameEntry.self, from: Data(#"""
            {"id": "steam:1091500", "store": "steam", "title": "Cyberpunk 2077", "art": {},
             "age_ratings": ["PEGI 18", "ESRB M"],
             "overrides": {"name": "1080p60 DualSense", "lines": 1080, "hz": 60,
                           "gamepad": "dualsense"}}
            """#.utf8))
        try check("GamesPush", 1, ConsoleJSON.libraryGames(fetch, [cyberpunk]))
        let portal = try JSONDecoder().decode(GameEntry.self, from: Data(#"""
            {"id": "steam:620", "store": "steam", "title": "Portal 2",
             "art": {"portrait": "https://10.0.0.2:47990/p.jpg",
                     "hero": "https://10.0.0.2:47990/h.jpg",
                     "header": "https://cdn.example/w.jpg", "logo": "https://cdn.example/l.png"}}
            """#.utf8))
        try check("GamesPush", 2, ConsoleJSON.libraryGames(fetch, [portal]))
        // A cover alone is written too. `dota` above has no picture, and its row no `art`.
        let doom = try JSONDecoder().decode(GameEntry.self, from: Data(#"""
            {"id": "custom:doom", "store": "custom", "title": "Doom",
             "art": {"portrait": "https://10.0.0.2:47990/doom.jpg"}}
            """#.utf8))
        try check("GamesPush", 3, ConsoleJSON.libraryGames(fetch, [doom]))
        let downloads = [
            HostDownload(
                appID: "steam:570", state: "downloading", doneBytes: 1_048_576,
                totalBytes: 4_194_304, rateBps: 524_288, etaS: 6, phase: "File 2 of 3"),
            HostDownload(appID: "steam:620", state: "failed", error: "The disk is full."),
        ]
        try check("DownloadsPush", 0, ConsoleJSON.downloads(downloads, grants: 255))
        let sc2 = ConsoleJSON.Pad(
            name: "Steam Controller", key: "sc2:1", pref: 0, detail: "28DE:1302 · gamepad",
            forwarded: true, rumble: true, battery: nil, charging: false)
        try check("PadsJson", 0, ConsoleJSON.pads([sc2], active: sc2), exact: false)
        let ds = ConsoleJSON.Pad(
            name: "DualSense", key: "054C:0CE6:DualSense", pref: 2, detail: "054C:0CE6 · gamepad",
            forwarded: true, rumble: true, battery: 0.42, charging: false)
        try check(
            "PadsJson", 1,
            ConsoleJSON.pads([ds], active: ds, others: [(name: "Keyboard", kind: "keyboard")]),
            exact: false)
        try check("PadsJson", 2, ConsoleJSON.pads([], active: nil, bluetoothOff: true))
        // Two pads the player rules count: one placed and acting, one in a game with no wire
        // pad left.
        var first = ConsoleJSON.Pad(
            name: "DualSense", key: "054C:0CE6:DualSense", pref: 2, detail: "054C:0CE6 · gamepad",
            forwarded: true, rumble: true, battery: nil, charging: false)
        (first.id, first.number, first.placed, first.acting) = ("7", 2, true, true)
        var resting = ConsoleJSON.Pad(
            name: "Xbox Wireless Controller", key: "045E:0B13:Xbox Wireless Controller", pref: 1,
            detail: "045E:0B13 · gamepad", forwarded: true, rumble: true, battery: nil,
            charging: false)
        (resting.id, resting.leftOut) = ("9", true)
        try check("PadsJson", 3, ConsoleJSON.pads([first, resting], active: first), exact: false)
        let rows = try JSONSerialization.jsonObject(
            with: Data(ConsoleJSON.pads([first, resting], active: first).utf8)) as? [String: Any]
        let leftOut = (rows?["pads"] as? [[String: Any]])?.map { $0["left_out"] as? Bool }
        XCTAssertEqual(leftOut, [nil, true], "a pad left out of the game says so")

        let codes = try XCTUnwrap(doc["codes"] as? [String: [String]])
        func camel(_ name: String) -> String {
            let words = name.split(separator: "_")
            return words.prefix(1).joined() + words.dropFirst().map(\.capitalized).joined()
        }
        for (code, name) in try XCTUnwrap(codes["menu"]).enumerated() {
            let menu = ConsoleBridge.Menu(rawValue: UInt8(code))
            XCTAssertEqual(menu.map { "\($0)" }, camel(name), "menu \(code)")
        }
        XCTAssertNil(ConsoleBridge.Menu(rawValue: UInt8(codes["menu"]?.count ?? 0)))
        for (code, name) in try XCTUnwrap(codes["push"]).enumerated() {
            let push = ConsoleBridge.Push(rawValue: UInt8(code))
            XCTAssertEqual(push.map { "\($0)" }, camel(name), "push \(code)")
        }
        XCTAssertNil(ConsoleBridge.Push(rawValue: UInt8(codes["push"]?.count ?? 0)))
        let dialEnd = try XCTUnwrap((doc["pushes"] as? [String: Any])?["dial_end"])
        let locked = try JSONSerialization.jsonObject(
            with: Data(ConsoleJSON.dialRefused("profile-locked", said: "Wrong password.").utf8))
        XCTAssertTrue((locked as AnyObject).isEqual(dialEnd), "dial_end")
        let seatWake = try XCTUnwrap((doc["pushes"] as? [String: Any])?["seat_wake"])
        let refused = try JSONSerialization.jsonObject(
            with: Data(ConsoleJSON.seatWake(fp: "ab12", id: "a1b2c3d4e5f6", LibraryError.http(403)).utf8))
        XCTAssertTrue((refused as AnyObject).isEqual(seatWake), "seat_wake")
        for (code, name) in try XCTUnwrap(codes["phase"]).enumerated() {
            let phase = ConsoleBridge.Phase(rawValue: UInt8(code))
            XCTAssertEqual(
                phase.map { "\($0)" }, name == "retired" ? nil : camel(name), "phase \(code)")
        }
    }

    /// A pad session is answered under its command's `req`: live as the shared sample, `null` once
    /// it is over. A leave under another `req` is not its own.
    func testAPadSessionAnswersUnderItsOwnRequest() throws {
        let doc = try sharedVectors("console-bridge-vectors.json")
        let commands = try XCTUnwrap(doc["commands"] as? [Any])
        func req(_ command: String) throws -> Any {
            let body = commands.lazy.compactMap { ($0 as? [String: Any])?[command] }.first
            return try XCTUnwrap((body as? [String: Any])?["req"], "\(command) carries a req")
        }
        func phase(_ written: String) throws -> AnyObject? {
            let got = try JSONSerialization.jsonObject(with: Data(written.utf8)) as? [String: Any]
            return got?["phase"] as AnyObject?
        }
        let pad = ConsolePadSession(req: try req("PadSession"))
        let live = pad.push(.controlling, leave: "Hold Start and Select to leave.")
        let sample = try XCTUnwrap((doc["pushes"] as? [String: Any])?["pad_session"])
        let got = try JSONSerialization.jsonObject(with: Data(live.utf8))
        XCTAssertTrue((got as AnyObject).isEqual(sample), "pad_session wrote \(live)")
        XCTAssertEqual(try phase(pad.push(.connecting)) as? String, "Connecting")
        XCTAssertEqual(try phase(pad.push(.connecting, approval: true)) as? String, "AwaitingApproval")
        XCTAssertTrue(try phase(pad.push(.idle)) is NSNull)

        XCTAssertTrue(pad.owns(try req("LeavePadSession")))
        XCTAssertFalse(pad.owns(["host": "ab12", "epoch": 7] as [String: Any]))
    }

    /// The answers to `FetchHidden` and `SetHidden` match the bridge's `HiddenAnswer` and
    /// `HideAnswer` samples, each answer under the command sample's host and profile.
    func testHideAnswersMatchTheSharedVectors() throws {
        let doc = try sharedVectors("console-bridge-vectors.json")
        let models = try XCTUnwrap(doc["models"] as? [String: [Any]])
        let commands = try XCTUnwrap(doc["commands"] as? [Any])
        let fetch = try XCTUnwrap(
            commands.lazy.compactMap { ($0 as? [String: Any])?["FetchHidden"] as? [String: Any] }
                .first)
        func object(_ written: String) throws -> [String: Any] {
            try XCTUnwrap(JSONSerialization.jsonObject(with: Data(written.utf8)) as? [String: Any])
        }
        func same(_ got: Any?, _ model: String, _ i: Int) {
            let want = models[model]?[i]
            XCTAssertTrue((got as AnyObject?)?.isEqual(want) ?? false, "\(model)[\(i)] wrote \(String(describing: got))")
        }

        let (fp, profile) = (fetch["fp_hex"] as? String ?? "", fetch["profile"] as? String ?? "")
        let wire = #"{"id": "steam:70", "store": "steam", "title": "Half-Life", "art": {}}"#
        let halfLife = try JSONDecoder().decode(GameEntry.self, from: Data(wire.utf8))
        let listed = try object(ConsoleJSON.hiddenList(fp: fp, profile: profile, games: [halfLife]))
        XCTAssertEqual(listed["fp_hex"] as? String, "ab12")
        XCTAssertEqual(listed["profile"] as? String, "a1b2c3d4e5f6")
        same(listed["answer"], "HiddenAnswer", 0)
        same(try object(ConsoleJSON.hiddenList(fp: fp, profile: profile, games: []))["answer"], "HiddenAnswer", 1)
        let failed = ConsoleJSON.hiddenList(
            fp: fp, profile: profile, games: nil, why: "Couldn't reach the host.")
        same(try object(failed)["answer"], "HiddenAnswer", 2)

        let done = HideForMe.Outcome.done.notice(hidden: true, title: "Dota 2", name: "Kid")
        same(
            try object(ConsoleJSON.hideAnswer(
                fp: fp, profile: profile, appID: "steam:570", hidden: true, done: true, notice: done)),
            "HideAnswer", 0)
        let said = "This device can't change this profile. Ask the host's owner to change it in the web console."
        same(
            try object(ConsoleJSON.hideAnswer(
                fp: fp, profile: profile, appID: "steam:570", hidden: false, done: false,
                notice: HideForMe.Outcome.refused(said).notice(hidden: false, title: "Dota 2", name: "Kid"))),
            "HideAnswer", 1)
    }

    /// One of the `clients/shared` vector files.
    private func sharedVectors(_ file: String) throws -> [String: Any] {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // PunktfunkKitTests
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // apple
            .deletingLastPathComponent() // clients
            .appendingPathComponent("shared/\(file)")
        return try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
    }
}

private extension Data {
    /// Bytes from lowercase hex; the vectors spell fingerprints that way.
    init(hex: String) {
        let chars = Array(hex)
        self.init(stride(from: 0, to: chars.count, by: 2).compactMap {
            UInt8(String(chars[$0 ..< Swift.min($0 + 2, chars.count)]), radix: 16)
        })
    }
}
