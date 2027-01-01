#if os(macOS)
import AppKit
import XCTest

@testable import PunktfunkKit

/// Pins the macOS ⌘-chord passthrough — the rule deciding which keyDowns `InputCapture`'s local
/// monitor takes off AppKit and forwards to the host instead of letting a menu key equivalent
/// claim them. Two things are worth a test rather than a comment:
///
///  * ⌘Q reaching the host at all. That is the whole point — it is the compositor chord on
///    Hyprland/KDE/GNOME, and left to AppKit it quits the client.
///  * ⌘⎋ NOT reaching it, under every combination. It is the way out of a captured stream;
///    forward it and the user is locked in.
///
/// The mouse model is deliberately absent from the rule (and from its signature): the chords are
/// forwarded under the desktop model too, as they are on the SDL clients. Gating it there would
/// read as a broken client — ⌘Q would quit Punktfunk instead of reaching Hyprland.
final class CommandChordTests: XCTestCase {
    // kVK_ANSI_* — physical positions, layout-independent (the same constants the monitor uses).
    private let q: UInt16 = 12, w: UInt16 = 13, h: UInt16 = 4, m: UInt16 = 46
    private let f: UInt16 = 3, esc: UInt16 = 53, leftArrow: UInt16 = 123

    /// Captured with the setting on — the shipping default.
    private func forwards(
        _ keyCode: UInt16, _ flags: NSEvent.ModifierFlags,
        forwarding: Bool = true, inhibit: Bool = true
    ) -> Bool {
        InputCapture.forwardsCommandChord(
            keyCode: keyCode, flags: flags, forwarding: forwarding,
            inhibitShortcuts: inhibit)
    }

    func testCommandChordsGoToTheHostWhileCaptured() {
        XCTAssertTrue(forwards(q, .command)) // ⌘Q — the compositor chord
        XCTAssertTrue(forwards(w, .command))
        XCTAssertTrue(forwards(h, .command))
        XCTAssertTrue(forwards(m, .command))
        XCTAssertTrue(forwards(q, [.command, .shift])) // ⇧⌘Q
        XCTAssertTrue(forwards(m, [.command, .control, .option, .shift]))
    }

    func testTheEscapeHatchIsNeverForwarded() {
        XCTAssertFalse(forwards(esc, .command))
    }

    /// Capturing system shortcuts includes the Mac's own fullscreen chord; the monitor keeps ⌃⌘F
    /// only with the setting off.
    func testFullscreenChordGoesToTheHostWithTheSetting() {
        XCTAssertTrue(forwards(f, [.control, .command]))
        XCTAssertFalse(forwards(f, [.control, .command], inhibit: false))
    }

    /// The reservation is exact: ⌘⎋ specifically, not "anything with Esc in it".
    func testNeighbouringChordsAreNotReserved() {
        XCTAssertTrue(forwards(esc, [.command, .shift]))
        XCTAssertTrue(forwards(f, .command))
    }

    func testNothingWithoutCommandIsClaimedHere() {
        // The ⌃⌥⇧ family and bare keys reach the monitor's earlier blocks / the responder chain.
        XCTAssertFalse(forwards(q, [.control, .option, .shift]))
        XCTAssertFalse(forwards(q, []))
        XCTAssertFalse(forwards(esc, []))
    }

    func testReleasedCaptureLeavesTheMenuAlone() {
        // Not forwarding = the user is in the local UI: ⌘Q must quit the app, ⌘W close the window.
        XCTAssertFalse(forwards(q, .command, forwarding: false))
        XCTAssertFalse(forwards(w, .command, forwarding: false))
    }

    func testTheCrossClientSettingTurnsItOff() {
        XCTAssertFalse(forwards(q, .command, inhibit: false))
    }

    /// `deviceIndependentFlagsMask` also carries Caps Lock and the `.function`/`.numericPad` bits
    /// every arrow key sets, so comparing it for equality would stop chords being recognized in
    /// exactly the states a user does not connect to their keyboard: Caps Lock on, or the chord
    /// spelled with an arrow. `chordFlags` isolates the four real modifiers.
    func testCapsLockAndArrowBitsDoNotChangeAChord() throws {
        let capsQ = try XCTUnwrap(keyEvent(q, [.command, .capsLock]))
        XCTAssertEqual(InputCapture.chordFlags(capsQ), .command)
        XCTAssertTrue(forwards(q, InputCapture.chordFlags(capsQ)))

        // ⌘⎋ with Caps Lock on is still the escape hatch, not a chord for the host.
        let capsEsc = try XCTUnwrap(keyEvent(esc, [.command, .capsLock]))
        XCTAssertEqual(InputCapture.chordFlags(capsEsc), .command)
        XCTAssertFalse(forwards(esc, InputCapture.chordFlags(capsEsc)))

        // ⌘← — arrows set .function|.numericPad, which say nothing about the chord.
        let cmdLeft = try XCTUnwrap(keyEvent(leftArrow, [.command, .function, .numericPad]))
        XCTAssertEqual(InputCapture.chordFlags(cmdLeft), .command)
        XCTAssertTrue(forwards(leftArrow, InputCapture.chordFlags(cmdLeft)))
    }

    /// A forwarded chord is only useful if the key has a host VK — the monitor swallows either
    /// way, so an unmapped one would silently do nothing. Spot-check the common ⌘ letters.
    func testTheCommonChordKeysMapToHostVKs() {
        XCTAssertEqual(InputCapture.keyCodeToVK[q], 0x51) // VK 'Q'
        XCTAssertEqual(InputCapture.keyCodeToVK[w], 0x57) // VK 'W'
        XCTAssertEqual(InputCapture.keyCodeToVK[h], 0x48) // VK 'H'
        XCTAssertEqual(InputCapture.keyCodeToVK[m], 0x4D) // VK 'M'
        XCTAssertEqual(InputCapture.keyCodeToVK[leftArrow], 0x25) // VK_LEFT
    }

    /// The Mac's global shortcuts are off only while a capture holds them AND the main thread
    /// answers — a hung client must not keep ⌥⌘⎋ from the user.
    func testSystemShortcutsAreOffOnlyWhileHeldByALiveApp() {
        XCTAssertTrue(SystemHotKeys.shouldBeOff(holders: 1, mainSilentFor: 0.5))
        XCTAssertFalse(SystemHotKeys.shouldBeOff(holders: 0, mainSilentFor: 0))
        XCTAssertFalse(SystemHotKeys.shouldBeOff(holders: 1, mainSilentFor: 2.5))
    }

    /// The watchdog end to end, against WindowServer: hang main, the shortcuts come back; main
    /// answers again, they go off again; release, they are back for good.
    func testAHungMainThreadGivesTheSystemShortcutsBack() throws {
        try XCTSkipIf(ProcessInfo.processInfo.environment["CI"] != nil, "toggles this Mac's shortcuts")
        SystemHotKeys.hold()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.3))
        XCTAssertTrue(SystemHotKeys.isOff)
        Thread.sleep(forTimeInterval: 3) // main hangs
        XCTAssertFalse(SystemHotKeys.isOff)
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 1))
        XCTAssertTrue(SystemHotKeys.isOff)
        SystemHotKeys.release()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.3))
        XCTAssertFalse(SystemHotKeys.isOff)
    }

    /// Captured, ⌘Space, ⌘Tab and Mission Control arrive as ordinary key events and need host
    /// VKs: the key path ignores an unmapped keyCode.
    func testTheSystemShortcutKeysMapToHostVKs() {
        XCTAssertEqual(InputCapture.keyCodeToVK[49], 0x20) // Space (⌘Space)
        XCTAssertEqual(InputCapture.keyCodeToVK[48], 0x09) // Tab (⌘Tab)
        XCTAssertEqual(InputCapture.keyCodeToVK[126], 0x26) // Up arrow (⌃↑ Mission Control)
    }

    /// A Mac JIS board sends the VKs an iPad sends for the same keys: kVK_JIS_* → HID usage.
    func testTheJISKeysMapLikeTheHIDPath() {
        let kvkToHID: [UInt16: Int] = [0x5D: 0x89, 0x5E: 0x87, 0x5F: 0x85, 0x68: 0x90, 0x66: 0x91]
        for (kvk, hid) in kvkToHID {
            XCTAssertNotNil(InputCapture.hidToVK[hid])
            XCTAssertEqual(InputCapture.keyCodeToVK[kvk], InputCapture.hidToVK[hid], "kVK \(kvk)")
        }
    }

    /// The key left of Z is OEM_102 and the one left of 1 is OEM_3 on an ISO layout; a layout
    /// with its backtick on kVK_ANSI_Grave keeps the table. No other key asks for the layout.
    func testTheISOKeyFollowsTheLayout() {
        for iso in ["<", "\\", "í", "]"] {
            XCTAssertEqual(InputCapture.vk(keyCode: 0x32, leftOfZ: { iso }), 0xE2)
            XCTAssertEqual(InputCapture.vk(keyCode: 0x0A, leftOfZ: { iso }), 0xC0)
        }
        for other in ["`", "₩", nil] {
            XCTAssertEqual(InputCapture.vk(keyCode: 0x32, leftOfZ: { other }), 0xC0)
            XCTAssertEqual(InputCapture.vk(keyCode: 0x0A, leftOfZ: { other }), 0xE2)
        }
        XCTAssertEqual(InputCapture.vk(keyCode: 0, leftOfZ: { XCTFail("asked"); return nil }), 0x41)
    }

    /// A PC keyboard's Print Screen, Scroll Lock, Pause and Menu reach the host from a Mac as they
    /// do from an iPad, and so does its ISO # key.
    func testAPCKeyboardsExtraKeysMapLikeTheHIDPath() {
        let kvkToHID: [UInt16: Int] = [0x69: 0x46, 0x6B: 0x47, 0x71: 0x48, 0x6E: 0x65, 0x2A: 0x32]
        for (kvk, hid) in kvkToHID {
            XCTAssertNotNil(InputCapture.hidToVK[hid])
            XCTAssertEqual(InputCapture.keyCodeToVK[kvk], InputCapture.hidToVK[hid], "kVK \(kvk)")
        }
    }

    /// F16–F20 on a Mac send the VKs an iPad sends for the same keys: kVK_F16... → HID usage.
    func testTheHighFunctionKeysMapLikeTheHIDPath() {
        let kvkToHID: [UInt16: Int] = [0x6A: 0x6B, 0x40: 0x6C, 0x4F: 0x6D, 0x50: 0x6E, 0x5A: 0x6F]
        for (kvk, hid) in kvkToHID {
            XCTAssertEqual(InputCapture.keyCodeToVK[kvk], InputCapture.hidToVK[hid], "kVK \(kvk)")
        }
        XCTAssertEqual(InputCapture.hidToVK[0x6B], 0x7F) // F16
        XCTAssertEqual(InputCapture.hidToVK[0x73], 0x87) // F24
    }

    /// What the two ISO keys type says whether the keyboard reports them reversed, and the
    /// answer holds until a key says otherwise.
    func testAReversedISOKeyboardIsToldByWhatItTypes() throws {
        let rows: [(Int, String, Bool?)] = [
            (0x35, "<", true), (0x64, "^", true), (0x64, "@", true), // Apple, German and French
            (0x64, "<", false), (0x35, "^", false), (0x35, "`", false), // PC, and any ANSI board
            (0x35, "í", true), (0x64, "í", false), // Hungarian, Apple and PC
            (0x64, "\\", nil), (0x64, "§", nil), (0x64, "«", nil), (0x64, "", nil), (0x04, "<", nil),
        ]
        for (usage, text, want) in rows {
            XCTAssertEqual(ISOKeyboard.reversed(usage: usage, types: text), want, "\(usage) \(text)")
        }
        let name = "punktfunk.tests.iso"
        let store = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { store.removePersistentDomain(forName: name) }
        XCTAssertEqual(ISOKeyboard.position(of: 0x35, in: store), 0x35)
        ISOKeyboard.saw(usage: 0x35, types: "<", in: store)
        ISOKeyboard.saw(usage: 0x64, types: "§", in: store)
        XCTAssertEqual(ISOKeyboard.position(of: 0x35, in: store), 0x64)
        XCTAssertEqual(ISOKeyboard.position(of: 0x64, in: store), 0x35)
        XCTAssertEqual(ISOKeyboard.position(of: 0x04, in: store), 0x04)
    }

    /// What macOS itself types must be what a PC keyboard prints on the key each VK names. A
    /// table checked only against the host's own would pass with both wrong the same way.
    func testEachVKIsTheKeyThatPrintsItsCharacter() throws {
        let printed: [String: [UInt32: String]] = [
            "German": [0xE2: "<", 0xC0: "^", 0x59: "z", 0x5A: "y", 0xDC: "#", 0xBA: "ö", 0xDE: "ä", 0xBD: "ß"],
            "Italian-Pro": [0xE2: "<", 0xC0: "\\", 0xBA: "ò", 0xDE: "à", 0xDC: "ù"],
            "French-PC": [0xE2: "<", 0xC0: "²", 0x41: "q", 0x51: "a", 0xBA: "m", 0xDE: "ù"],
            "Spanish-ISO": [0xE2: "<", 0xC0: "º", 0xBA: "ñ"],
            "Hungarian": [0xE2: "í", 0xC0: "0", 0x59: "z"],
            "RussianWin": [0xE2: "]", 0xC0: "ё", 0x51: "й"],
            "US": [0xC0: "`", 0xDC: "\\", 0x59: "y", 0xBA: ";"],
        ]
        for (layout, keys) in printed {
            let data = try XCTUnwrap(InputCapture.layoutData(id: "com.apple.keylayout.\(layout)"), layout)
            let types = { (code: UInt16) in InputCapture.types(code, on: data, keyboard: 41) } // ISO
            let codes = InputCapture.keyCodeToVK.keys.filter { $0 < 0x34 }
            for (vk, want) in keys {
                let code = codes.first { InputCapture.vk(keyCode: $0, leftOfZ: { types(0x32) }) == vk }
                XCTAssertEqual(types(try XCTUnwrap(code)), want, "\(layout) VK \(String(vk, radix: 16))")
            }
        }
    }

    // Release ownership follows the forwarded physical key, not the current modifier chord
    func testTrackedReleasesIgnoreModifierChanges() throws {
        for flags: NSEvent.ModifierFlags in [.command, [], .control, [.control, .command]] {
            var tracked: Set<UInt32> = [0x46]
            let event = try XCTUnwrap(keyEvent(f, flags, type: .keyUp))
            XCTAssertEqual(InputCapture.takeRelease(
                event, forwarding: true, pressedVKs: [0x46], chordVKs: &tracked), 0x46)
            XCTAssertTrue(tracked.isEmpty)
        }
    }

    // One key's release cannot clear another held chord key or generate a duplicate release
    func testRepeatedTapsClaimEachReleaseOnce() throws {
        var tracked: Set<UInt32> = [0x51, 0x57]
        let event = try XCTUnwrap(keyEvent(w, .command, type: .keyUp))
        for _ in 0..<3 {
            tracked.insert(0x57)
            XCTAssertEqual(InputCapture.takeRelease(
                event, forwarding: true, pressedVKs: [0x51, 0x57], chordVKs: &tracked), 0x57)
            XCTAssertEqual(tracked, [0x51])
            XCTAssertNil(InputCapture.takeRelease(
                event, forwarding: true, pressedVKs: [0x51], chordVKs: &tracked))
        }
    }

    // Held-key repeats keep their release outstanding for the eventual physical key-up
    func testHeldKeyRepeatDoesNotTakeReleaseOwnership() throws {
        var tracked: Set<UInt32> = [0x57]
        let repeatedDown = try XCTUnwrap(keyEvent(w, .command, isRepeat: true))
        XCTAssertNil(InputCapture.takeRelease(
            repeatedDown, forwarding: true, pressedVKs: [0x57], chordVKs: &tracked))
        XCTAssertEqual(tracked, [0x57])
        let release = try XCTUnwrap(keyEvent(w, .command, type: .keyUp))
        XCTAssertEqual(InputCapture.takeRelease(
            release, forwarding: true, pressedVKs: [0x57], chordVKs: &tracked), 0x57)
    }

    // A key held before ⌘ went down still reaches the host when it is released under ⌘
    func testAHeldKeyReleasedUnderCommandIsTaken() throws {
        var tracked: Set<UInt32> = []
        let underCommand = try XCTUnwrap(keyEvent(leftArrow, .command, type: .keyUp))
        XCTAssertEqual(InputCapture.takeRelease(
            underCommand, forwarding: true, pressedVKs: [0x25], chordVKs: &tracked), 0x25)
        let plain = try XCTUnwrap(keyEvent(leftArrow, [], type: .keyUp))
        XCTAssertNil(InputCapture.takeRelease(
            plain, forwarding: true, pressedVKs: [0x25], chordVKs: &tracked))
    }

    // Unowned releases and local input retain the responder-chain path
    func testUntrackedAndReleasedCaptureKeysPassThrough() throws {
        var tracked: Set<UInt32> = [0x57]
        let untracked = try XCTUnwrap(keyEvent(q, .command, type: .keyUp))
        XCTAssertNil(InputCapture.takeRelease(
            untracked, forwarding: true, pressedVKs: [0x57], chordVKs: &tracked))
        let released = try XCTUnwrap(keyEvent(w, .command, type: .keyUp))
        XCTAssertNil(InputCapture.takeRelease(
            released, forwarding: false, pressedVKs: [0x57], chordVKs: &tracked))
        XCTAssertEqual(tracked, [0x57])
    }

    // Construct physical key events without keyboard layout or window dependencies
    private func keyEvent(
        _ keyCode: UInt16, _ flags: NSEvent.ModifierFlags,
        type: NSEvent.EventType = .keyDown, isRepeat: Bool = false
    ) -> NSEvent? {
        NSEvent.keyEvent(
            with: type, location: .zero, modifierFlags: flags, timestamp: 0,
            windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "",
            isARepeat: isRepeat, keyCode: keyCode)
    }
}
#endif
