// Which Windows VK each PHYSICAL modifier key forwards to the host. The mapping is by position
// and side: a left key stays left, a right key stays right, and Shift never moves.
//
// `.mac` sends the keys as the OS reports them. `.windows` trades the Alt and Super roles between
// ⌥ Option and ⌘ Command, so the key nearest the space bar is Alt, as on a PC keyboard.
// `.macShortcuts` trades Control and Super between ⌘ Command and ⌃ Control, so a ⌘ chord
// reaches the host as its Ctrl chord.
//
// Lives in PunktfunkShared because both the Settings UI (PunktfunkClient) and the wire-boundary
// remap (`InputCapture.applyModifierLayout`, PunktfunkKit) resolve it.

import Foundation

/// How the physical ⌃ Control / ⌥ Option / ⌘ Command keys map to host modifiers. The raw values
/// are stable on disk — rename the cases freely, never the strings.
public enum ModifierLayout: String, CaseIterable, Sendable {
    /// Apple positions: ⌥ Option → Alt, ⌘ Command → Super/Windows, as the OS reports them (the
    /// identity mapping in `InputCapture.applyModifierLayout`).
    case mac
    /// Windows positions: the key nearest the space bar (⌘ Command) → Alt, the next one (⌥ Option)
    /// → the Windows/Super key. Side (left/right) is preserved.
    case windows
    /// ⌘ Command → Control and ⌃ Control → the Windows/Super key; ⌥ Option stays Alt. Side
    /// (left/right) is preserved.
    case macShortcuts = "mac_shortcuts"

    /// User-facing label (Settings picker).
    public var label: String {
        switch self {
        case .mac: return String(localized: L10n.applePlayerModifierLayoutMac)
        case .windows: return String(localized: L10n.applePlayerModifierLayoutWindows)
        case .macShortcuts: return String(localized: L10n.applePlayerModifierLayoutMacShortcuts)
        }
    }

    /// A one-line explanation for the setting's footer.
    public var detail: String {
        switch self {
        case .mac:
            return String(localized: L10n.applePlayerModifierLayoutMacHint)
        case .windows:
            return String(localized: L10n.applePlayerModifierLayoutWindowsHint)
        case .macShortcuts:
            return String(localized: L10n.applePlayerModifierLayoutMacShortcutsHint)
        }
    }
}
