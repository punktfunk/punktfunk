// InputCapture's static keymap tables: HID usage → Windows VK (the GCKeyboard path off macOS,
// and UIKit's shortcut recorder) and, on macOS, NSEvent.keyCode → Windows VK (the NSEvent path).

#if os(macOS)
import Carbon.HIToolbox
#endif
import Foundation
import PunktfunkShared

extension InputCapture {
    /// The Windows VK of a HID usage (a UIKit `UIKey.keyCode` raw value), for the Shortcuts
    /// page's recorder.
    public nonisolated static func vk(hidUsage: Int) -> UInt32? {
        hidToVK[ISOKeyboard.position(of: hidUsage)]
    }

    #if os(macOS)
    /// The Windows VK of an `NSEvent.keyCode` under the active layout. Main thread only.
    public nonisolated static func vk(keyCode: UInt16) -> UInt32? {
        vk(keyCode: keyCode, leftOfZ: graveTypes)
    }

    /// ISO layouts put the key left of Z on kVK_ANSI_Grave and the one left of 1 on
    /// kVK_ISO_Section, the reverse of `keyCodeToVK`. `leftOfZ` is what the layout types on
    /// kVK_ANSI_Grave, asked for those two keys alone. The macOS host applies the same rule
    /// (`is_iso_key`): these are the characters left of Z on the layouts macOS ships, and a US
    /// or British layout types its backtick there.
    nonisolated static func vk(keyCode: UInt16, leftOfZ: () -> String?) -> UInt32? {
        let (grave, section) = (UInt16(kVK_ANSI_Grave), UInt16(kVK_ISO_Section))
        guard keyCode == grave || keyCode == section, ["<", "\\", "í", "]", "ù", "ż"].contains(leftOfZ())
        else { return keyCodeToVK[keyCode] }
        return keyCodeToVK[keyCode == grave ? section : grave]
    }

    /// What the active layout types on kVK_ANSI_Grave with no modifier; nil without key data.
    private nonisolated static func graveTypes() -> String? {
        TISCopyCurrentKeyboardLayoutInputSource().flatMap { keyData(of: $0.takeRetainedValue()) }
            .flatMap { types(UInt16(kVK_ANSI_Grave), on: $0, keyboard: UInt32(LMGetKbdType())) }
    }

    /// The key data of a layout macOS ships, installed or not. Main thread only.
    nonisolated static func layoutData(id: String) -> Data? {
        let named = [kTISPropertyInputSourceID as String: id] as CFDictionary
        let found = TISCreateInputSourceList(named, true)?.takeRetainedValue() as? [TISInputSource]
        return found?.first.flatMap(keyData)
    }

    private nonisolated static func keyData(of source: TISInputSource) -> Data? {
        TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData)
            .map { Unmanaged<CFData>.fromOpaque($0).takeUnretainedValue() as Data }
    }

    /// What a key types with no modifier on a layout; a dead key, its accent.
    nonisolated static func types(_ keyCode: UInt16, on layout: Data, keyboard: UInt32) -> String? {
        var dead: UInt32 = 0
        var length = 0
        var units = [UniChar](repeating: 0, count: 4)
        let status = layout.withUnsafeBytes { bytes in
            UCKeyTranslate(
                bytes.bindMemory(to: UCKeyboardLayout.self).baseAddress, keyCode,
                UInt16(kUCKeyActionDown), 0, keyboard,
                OptionBits(kUCKeyTranslateNoDeadKeysMask), &dead, units.count, &length, &units)
        }
        return status == noErr ? String(utf16CodeUnits: units, count: length) : nil
    }
    #endif

    /// Remap one modifier VK for the session's [`ModifierLayout`] just before it goes on the wire.
    /// `.mac` and every non-modifier VK pass through. Each other layout trades two roles and
    /// keeps the side:
    ///   `.windows`       L Command 0x5B ↔ L Alt 0xA4      ·   R Command 0x5C ↔ R Alt 0xA5
    ///   `.macShortcuts`  L Command 0x5B ↔ L Control 0xA2  ·   R Command 0x5C ↔ R Control 0xA3
    /// It applies ONLY at the send boundary (`InputCapture.emitKey`): press/release bookkeeping
    /// and the client's own ⌘ shortcuts read the physical VK. Each trade is its own inverse, so
    /// a key that went down remapped goes up remapped and no modifier sticks on the host.
    nonisolated static func applyModifierLayout(_ vk: UInt32, _ layout: ModifierLayout) -> UInt32 {
        switch (layout, vk) {
        case (.windows, 0x5B): return 0xA4 // L Command → L Alt (VK_LWIN → VK_LMENU)
        case (.windows, 0x5C): return 0xA5 // R Command → R Alt (VK_RWIN → VK_RMENU)
        case (.windows, 0xA4): return 0x5B // L Option  → L Win (VK_LMENU → VK_LWIN)
        case (.windows, 0xA5): return 0x5C // R Option  → R Win (VK_RMENU → VK_RWIN)
        case (.macShortcuts, 0x5B): return 0xA2 // L Command → L Ctrl (VK_LWIN → VK_LCONTROL)
        case (.macShortcuts, 0x5C): return 0xA3 // R Command → R Ctrl (VK_RWIN → VK_RCONTROL)
        case (.macShortcuts, 0xA2): return 0x5B // L Control → L Win (VK_LCONTROL → VK_LWIN)
        case (.macShortcuts, 0xA3): return 0x5C // R Control → R Win (VK_RCONTROL → VK_RWIN)
        default: return vk
        }
    }
    /// HID usage (GCKeyCode raw) → Windows VK (the host maps VK → evdev; every VK emitted
    /// here exists in pf-inject's inject/keymap.rs::vk_to_evdev — extend the two together).
    nonisolated static let hidToVK: [Int: UInt32] = {
        var m: [Int: UInt32] = [:]
        // a–z: HID 0x04..0x1D → VK 'A'..'Z'.
        for i in 0..<26 { m[0x04 + i] = UInt32(0x41 + i) }
        // 1–9: HID 0x1E..0x26 → VK '1'..'9'; then 0: HID 0x27 → VK '0' (set separately —
        // the '0' key sits AFTER '9' in HID but its VK 0x30 sits BEFORE '1' (0x31)).
        for i in 0..<9 { m[0x1E + i] = UInt32(0x31 + i) }
        m[0x27] = 0x30
        m[0x28] = 0x0D // return
        m[0x29] = 0x1B // escape
        m[0x2A] = 0x08 // backspace
        m[0x2B] = 0x09 // tab
        m[0x2C] = 0x20 // space
        m[0x2D] = 0xBD; m[0x2E] = 0xBB // - =
        m[0x2F] = 0xDB; m[0x30] = 0xDD; m[0x31] = 0xDC // [ ] backslash
        m[0x32] = 0xDC // the key left of Enter on a PC ISO board: # in German, a backslash's place
        m[0x33] = 0xBA; m[0x34] = 0xDE; m[0x35] = 0xC0 // ; ' `
        m[0x36] = 0xBC; m[0x37] = 0xBE; m[0x38] = 0xBF // , . /
        m[0x39] = 0x14 // caps lock
        // F1..F12: HID 0x3A..0x45 → VK 0x70..0x7B.
        for i in 0..<12 { m[0x3A + i] = UInt32(0x70 + i) }
        // F13..F24: HID 0x68..0x73 → VK 0x7C..0x87.
        for i in 0..<12 { m[0x68 + i] = UInt32(0x7C + i) }
        m[0x46] = 0x2C; m[0x47] = 0x91; m[0x48] = 0x13 // printscreen scrolllock pause
        m[0x4F] = 0x27; m[0x50] = 0x25; m[0x51] = 0x28; m[0x52] = 0x26 // arrows R L D U
        m[0x49] = 0x2D; m[0x4A] = 0x24; m[0x4B] = 0x21 // insert home pageup
        m[0x4C] = 0x2E; m[0x4D] = 0x23; m[0x4E] = 0x22 // delete end pagedown
        // Keypad: NumLock, / * - +, Enter, 1..9, 0, decimal. KP Enter goes as
        // VK_SEPARATOR (0x6C) — this host maps it to KEY_KPENTER (Windows itself would
        // send VK_RETURN+extended, which vk_to_evdev can't distinguish).
        m[0x53] = 0x90
        m[0x54] = 0x6F; m[0x55] = 0x6A; m[0x56] = 0x6D; m[0x57] = 0x6B
        m[0x58] = 0x6C
        for i in 0..<9 { m[0x59 + i] = UInt32(0x61 + i) }
        m[0x62] = 0x60; m[0x63] = 0x6E
        m[0x64] = 0xE2 // ISO 102nd key (<> next to left shift on ISO layouts)
        m[0x65] = 0x5D // menu/application
        // IME keys: Korean 한/영 and 한자 (also JIS かな/英数), JIS 変換 無変換 カタカナ/ひらがな.
        m[0x90] = 0x15; m[0x91] = 0x19
        m[0x8A] = 0x1C; m[0x8B] = 0x1D; m[0x88] = 0xF2
        // The keys a US board lacks: JIS ろ (also ABNT2 /?), ABNT2 keypad ., JIS ¥.
        m[0x87] = 0xC1; m[0x85] = 0xC2; m[0x89] = 0xE1
        m[0xE0] = 0xA2; m[0xE1] = 0xA0; m[0xE2] = 0xA4; m[0xE3] = 0x5B // Lctrl Lshift Lalt Lcmd
        m[0xE4] = 0xA3; m[0xE5] = 0xA1; m[0xE6] = 0xA5; m[0xE7] = 0x5C // Rctrl Rshift Ralt Rcmd
        return m
    }()

    #if os(macOS)
    /// NSEvent.keyCode (Carbon virtual keycode, kVK_*) → Windows VK. The macOS NSEvent key
    /// path is keyed by keyCode (a layout-independent hardware position), NOT by HID usage,
    /// so it needs its own table — but it emits the EXACT SAME Windows VK integers `hidToVK`
    /// already produces for each physical key (A→0x41, Return→0x0D, KeypadEnter→0x6C, …), so
    /// the host's vk_to_evdev (keymap.rs) accepts both with zero change. Modifier keys come
    /// via flagsChanged (handleFlagsChanged), not keyDown, so they're absent here. Keys with
    /// no host evdev arm (KeypadEquals, the Fn key) are omitted → nil → swallowed.
    nonisolated static let keyCodeToVK: [UInt16: UInt32] = {
        var m: [UInt16: UInt32] = [:]
        // Letters — kVK_ANSI_A..Z (scattered keycodes) → VK 'A'..'Z'.
        m[0x00] = 0x41; m[0x01] = 0x53; m[0x02] = 0x44; m[0x03] = 0x46 // A S D F
        m[0x04] = 0x48; m[0x05] = 0x47; m[0x06] = 0x5A; m[0x07] = 0x58 // H G Z X
        m[0x08] = 0x43; m[0x09] = 0x56; m[0x0B] = 0x42; m[0x0C] = 0x51 // C V B Q
        m[0x0D] = 0x57; m[0x0E] = 0x45; m[0x0F] = 0x52; m[0x10] = 0x59 // W E R Y
        m[0x11] = 0x54; m[0x1F] = 0x4F; m[0x20] = 0x55; m[0x22] = 0x49 // T O U I
        m[0x23] = 0x50; m[0x25] = 0x4C; m[0x26] = 0x4A; m[0x28] = 0x4B // P L J K
        m[0x2D] = 0x4E; m[0x2E] = 0x4D // N M
        // Digit row — kVK_ANSI_1..0 (scattered) → VK '1'..'9','0'.
        m[0x12] = 0x31; m[0x13] = 0x32; m[0x14] = 0x33; m[0x15] = 0x34 // 1 2 3 4
        m[0x16] = 0x36; m[0x17] = 0x35; m[0x19] = 0x39; m[0x1A] = 0x37 // 6 5 9 7
        m[0x1C] = 0x38; m[0x1D] = 0x30 // 8 0
        // Whitespace / control.
        m[0x24] = 0x0D // return
        m[0x30] = 0x09 // tab
        m[0x31] = 0x20 // space
        m[0x33] = 0x08 // delete (backspace)
        m[0x35] = 0x1B // escape
        m[0x75] = 0x2E // forward delete (VK_DELETE)
        m[0x39] = 0x14 // caps lock
        // Punctuation (US ANSI) + ISO 102nd key.
        m[0x1B] = 0xBD; m[0x18] = 0xBB // - = (OEM_MINUS OEM_PLUS)
        m[0x21] = 0xDB; m[0x1E] = 0xDD; m[0x2A] = 0xDC // [ ] backslash (OEM_4 6 5)
        m[0x29] = 0xBA; m[0x27] = 0xDE; m[0x32] = 0xC0 // ; ' ` (OEM_1 7 3)
        m[0x2B] = 0xBC; m[0x2F] = 0xBE; m[0x2C] = 0xBF // , . / (OEM_COMMA PERIOD 2)
        m[0x0A] = 0xE2 // kVK_ISO_Section (OEM_102); `vk(keyCode:)` trades it with ` on ISO layouts
        // JIS ¥ ろ keypad-comma かな 英数: the VKs `hidToVK` sends for HID 0x89 0x87 0x85 0x90 0x91.
        m[0x5D] = 0xE1; m[0x5E] = 0xC1; m[0x5F] = 0xC2; m[0x68] = 0x15; m[0x66] = 0x19
        // Function keys F1..F12 (scattered) → VK 0x70..0x7B.
        m[0x7A] = 0x70; m[0x78] = 0x71; m[0x63] = 0x72; m[0x76] = 0x73 // F1 F2 F3 F4
        m[0x60] = 0x74; m[0x61] = 0x75; m[0x62] = 0x76; m[0x64] = 0x77 // F5 F6 F7 F8
        m[0x65] = 0x78; m[0x6D] = 0x79; m[0x67] = 0x7A; m[0x6F] = 0x7B // F9 F10 F11 F12
        // F13 F14 F15 are where macOS puts a PC keyboard's Print Screen, Scroll Lock and Pause,
        // and a Mac host maps them back. 0x6E is a PC keyboard's Menu key.
        m[0x69] = 0x2C; m[0x6B] = 0x91; m[0x71] = 0x13; m[0x6E] = 0x5D
        m[0x6A] = 0x7F; m[0x40] = 0x80; m[0x4F] = 0x81; m[0x50] = 0x82; m[0x5A] = 0x83 // F16–F20
        // Arrows.
        m[0x7B] = 0x25; m[0x7C] = 0x27; m[0x7D] = 0x28; m[0x7E] = 0x26 // left right down up
        // Nav cluster (Apple keycodes; Help sits where Insert is).
        m[0x72] = 0x2D; m[0x73] = 0x24; m[0x74] = 0x21 // insert home pageup
        m[0x77] = 0x23; m[0x79] = 0x22 // end pagedown (forward-delete handled above)
        // Keypad — kVK_ANSI_Keypad0..9 (scattered) → VK_NUMPAD0..9, plus the operators.
        m[0x52] = 0x60; m[0x53] = 0x61; m[0x54] = 0x62; m[0x55] = 0x63 // KP0 KP1 KP2 KP3
        m[0x56] = 0x64; m[0x57] = 0x65; m[0x58] = 0x66; m[0x59] = 0x67 // KP4 KP5 KP6 KP7
        m[0x5B] = 0x68; m[0x5C] = 0x69 // KP8 KP9
        m[0x41] = 0x6E; m[0x43] = 0x6A; m[0x45] = 0x6B // KP decimal multiply plus
        m[0x4E] = 0x6D; m[0x4B] = 0x6F // KP minus divide
        m[0x4C] = 0x6C // KP enter → VK_SEPARATOR (host maps to KEY_KPENTER, matching hidToVK)
        m[0x47] = 0x90 // KP clear sits where NumLock is → VK_NUMLOCK. (KP equals 0x51 dropped.)
        return m
    }()

    /// NSEvent.keyCode of each modifier key (kVK_Shift & co. — modifiers arrive only as
    /// flagsChanged) → its Windows VK plus the `NSEvent.modifierFlags` bits that describe
    /// it: `classMask` is the device-INDEPENDENT NX_*MASK for the modifier class,
    /// `deviceBit`/`siblingBit` the device-dependent bits (LOW 16 bits, NX_DEVICE*KEYMASK
    /// in IOLLEvent.h) for this key and its opposite-side twin. Consumed by
    /// `resolveModifier`, which explains why both kinds of bit are needed.
    nonisolated static let modifierBits:
        [UInt16: (vk: UInt32, classMask: UInt, deviceBit: UInt, siblingBit: UInt)] = [
            56: (0xA0, 0x2_0000, 0x2, 0x4), // left shift → VK_LSHIFT
            60: (0xA1, 0x2_0000, 0x4, 0x2), // right shift → VK_RSHIFT
            59: (0xA2, 0x4_0000, 0x1, 0x2000), // left control → VK_LCONTROL
            62: (0xA3, 0x4_0000, 0x2000, 0x1), // right control → VK_RCONTROL
            58: (0xA4, 0x8_0000, 0x20, 0x40), // left option → VK_LMENU
            61: (0xA5, 0x8_0000, 0x40, 0x20), // right option → VK_RMENU
            55: (0x5B, 0x10_0000, 0x8, 0x10), // left command → VK_LWIN
            54: (0x5C, 0x10_0000, 0x10, 0x8), // right command → VK_RWIN
        ]
    #endif
}

/// Whether the hardware keyboard reports its two extra ISO keys the wrong way round. HID gives
/// the key left of 1 usage 0x35 and the one left of Z usage 0x64. Apple's own ISO keyboards
/// send the reverse and the system puts it right in what a key types, so the characters tell.
/// The last answer is stored: GameController can report a key before UIKit says what it types.
enum ISOKeyboard {
    private static let leftOf1 = 0x35
    private static let leftOfZ = 0x64

    /// What `usage` typing `text` says about the two keys; nil when it settles nothing. A
    /// backslash can be either key. § is left of 1 on a British and a Swedish Apple keyboard
    /// alike, and the British one keeps its usages, as on a Mac.
    static func reversed(usage: Int, types text: String) -> Bool? {
        let onlyLeftOfZ = ["<", ">", "í", "ù", "ż"].contains(text.lowercased())
        let onlyLeftOf1 = ["^", "°", "@", "#", "²", "º", "ª", "0"].contains(text)
        switch usage {
        case leftOf1 where !text.isEmpty: return onlyLeftOfZ
        case leftOfZ where onlyLeftOfZ || onlyLeftOf1: return onlyLeftOf1
        default: return nil
        }
    }

    static func saw(usage: Int, types text: String, in store: UserDefaults = .standard) {
        guard let now = reversed(usage: usage, types: text),
              now != store.bool(forKey: DefaultsKey.isoKeysReversed) else { return }
        store.set(now, forKey: DefaultsKey.isoKeysReversed)
    }

    /// The usage of the key's place, which `hidToVK` reads. Every key but the two is itself.
    static func position(of usage: Int, in store: UserDefaults = .standard) -> Int {
        guard usage == leftOf1 || usage == leftOfZ,
              store.bool(forKey: DefaultsKey.isoKeysReversed) else { return usage }
        return leftOf1 + leftOfZ - usage
    }
}

/// US-layout character → Windows VK for the on-screen keyboard (`StreamLayerUIView`'s
/// UIKeyInput). Unlike every other key source, `insertText` delivers CHARACTERS, not key
/// positions, so this is the inverse of a US layout: `shift` means "wrap in VK_LSHIFT so the
/// host types the shifted symbol". Same contract as `hidToVK`: emit only VKs the host's
/// vk_to_evdev knows; anything unmapped is dropped by the caller. Built on every platform, so
/// the keyboard row's rules (`KeyRowEngine`) test on the Mac.
enum SoftKeyMap {
    static func vk(for ch: Character) -> (vk: UInt32, shift: Bool)? {
        guard let ascii = ch.asciiValue else { return nil }
        switch ascii {
        case UInt8(ascii: "a")...UInt8(ascii: "z"): return (UInt32(ascii) - 0x20, false)
        case UInt8(ascii: "A")...UInt8(ascii: "Z"): return (UInt32(ascii), true)
        case UInt8(ascii: "0")...UInt8(ascii: "9"): return (UInt32(ascii), false)
        case 0x0A, 0x0D: return (0x0D, false) // return
        case 0x09: return (0x09, false) // tab
        case 0x20: return (0x20, false) // space
        default: return symbols[ch]
        }
    }

    /// US punctuation, plain and shifted, on the OEM VKs (mirrors `hidToVK`'s OEM block) plus
    /// the shifted digit row.
    private static let symbols: [Character: (vk: UInt32, shift: Bool)] = [
        "-": (0xBD, false), "_": (0xBD, true),
        "=": (0xBB, false), "+": (0xBB, true),
        "[": (0xDB, false), "{": (0xDB, true),
        "]": (0xDD, false), "}": (0xDD, true),
        "\\": (0xDC, false), "|": (0xDC, true),
        ";": (0xBA, false), ":": (0xBA, true),
        "'": (0xDE, false), "\"": (0xDE, true),
        "`": (0xC0, false), "~": (0xC0, true),
        ",": (0xBC, false), "<": (0xBC, true),
        ".": (0xBE, false), ">": (0xBE, true),
        "/": (0xBF, false), "?": (0xBF, true),
        "!": (0x31, true), "@": (0x32, true), "#": (0x33, true), "$": (0x34, true),
        "%": (0x35, true), "^": (0x36, true), "&": (0x37, true), "*": (0x38, true),
        "(": (0x39, true), ")": (0x30, true),
    ]
}
