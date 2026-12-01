import XCTest

import PunktfunkShared
@testable import PunktfunkKit

/// Pins the location-based modifier remap (`InputCapture.applyModifierLayout`): each layout
/// trades two roles between two physical keys per side and leaves every other key alone.
final class ModifierLayoutMappingTests: XCTestCase {
    // The six physical modifier VKs a layout can move.
    private let lWin: UInt32 = 0x5B, rWin: UInt32 = 0x5C
    private let lAlt: UInt32 = 0xA4, rAlt: UInt32 = 0xA5
    private let lCtrl: UInt32 = 0xA2, rCtrl: UInt32 = 0xA3

    func testMacLayoutIsIdentity() {
        for vk: UInt32 in [lWin, rWin, lAlt, rAlt, 0xA0, 0xA2, 0x41, 0x1B] {
            XCTAssertEqual(InputCapture.applyModifierLayout(vk, .mac), vk)
        }
    }

    func testWindowsLayoutSwapsAltAndSuperPerSide() {
        XCTAssertEqual(InputCapture.applyModifierLayout(lWin, .windows), lAlt) // L ⌘ → L Alt
        XCTAssertEqual(InputCapture.applyModifierLayout(rWin, .windows), rAlt) // R ⌘ → R Alt
        XCTAssertEqual(InputCapture.applyModifierLayout(lAlt, .windows), lWin) // L ⌥ → L Win
        XCTAssertEqual(InputCapture.applyModifierLayout(rAlt, .windows), rWin) // R ⌥ → R Win
    }

    func testWindowsLayoutKeepsSideNeverCrossesLeftRight() {
        // A left key never becomes a right VK or vice-versa.
        XCTAssertNotEqual(InputCapture.applyModifierLayout(lWin, .windows), rAlt)
        XCTAssertNotEqual(InputCapture.applyModifierLayout(rWin, .windows), lAlt)
    }

    func testWindowsLayoutLeavesControlShiftAndRegularKeys() {
        for vk: UInt32 in [
            0xA0, 0xA1, // L/R Shift
            0xA2, 0xA3, // L/R Control
            0x41, 0x5A, // A, Z
            0x1B, 0x0D, // Esc, Return
        ] {
            XCTAssertEqual(InputCapture.applyModifierLayout(vk, .windows), vk)
        }
    }

    func testMacShortcutsLayoutSwapsControlAndSuperPerSide() {
        XCTAssertEqual(InputCapture.applyModifierLayout(lWin, .macShortcuts), lCtrl) // L ⌘ → L Ctrl
        XCTAssertEqual(InputCapture.applyModifierLayout(rWin, .macShortcuts), rCtrl) // R ⌘ → R Ctrl
        XCTAssertEqual(InputCapture.applyModifierLayout(lCtrl, .macShortcuts), lWin) // L ⌃ → L Win
        XCTAssertEqual(InputCapture.applyModifierLayout(rCtrl, .macShortcuts), rWin) // R ⌃ → R Win
    }

    func testMacShortcutsLayoutLeavesOptionShiftAndRegularKeys() {
        for vk: UInt32 in [lAlt, rAlt, 0xA0, 0xA1, 0x43, 0x56, 0x1B] {
            XCTAssertEqual(InputCapture.applyModifierLayout(vk, .macShortcuts), vk)
        }
    }

    func testEveryRemapIsItsOwnInverse() {
        // A key that went down remapped goes up remapped: no modifier sticks on the host.
        for layout in ModifierLayout.allCases {
            for vk: UInt32 in [lWin, rWin, lAlt, rAlt, lCtrl, rCtrl] {
                let once = InputCapture.applyModifierLayout(vk, layout)
                XCTAssertEqual(InputCapture.applyModifierLayout(once, layout), vk)
            }
        }
    }

    func testStoredNamesNeverChange() {
        XCTAssertEqual(ModifierLayout.allCases.map(\.rawValue), ["mac", "windows", "mac_shortcuts"])
    }
}
