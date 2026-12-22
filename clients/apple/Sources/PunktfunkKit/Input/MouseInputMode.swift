/// How a physical mouse drives the host — the cross-client mouse model (the SDL clients'
/// `MouseMode` / `Settings::mouse_mode`, design/remote-desktop-sweep.md M1). Stored stringly
/// under `DefaultsKey.mouseMode`.
public enum MouseInputMode: String, CaseIterable, Sendable {
    /// Pointer capture (disassociated, hidden cursor, relative deltas) — the game model: the
    /// only cursor you see is the host's. `SettingDefault.mouseMode` picks the default.
    case capture
    /// Absolute pointer, uncaptured: the cursor enters and leaves the stream freely and
    /// motion is forwarded as absolute positions through the letterbox. The remote desktop
    /// model. In Game Mode the mouse stays in `capture` whatever is chosen (`MouseModel`).
    case desktop
}

/// The mouse model a session runs: the player's choice, except in Game Mode, where the mouse stays
/// in the capture model. The choice outlives Game Mode, so it applies again on the next desktop.
struct MouseModel: Equatable {
    /// The saved setting at session start, then what the player last toggled to.
    private(set) var choice: MouseInputMode
    /// The stream runs on gamescope: the capture model holds.
    private(set) var pinned: Bool

    init(choice: MouseInputMode, on compositor: PunktfunkConnection.Compositor) {
        self.choice = choice
        pinned = Self.pins(compositor)
    }

    var effective: MouseInputMode { pinned ? .capture : choice }

    /// The stream moved to `compositor`.
    mutating func follow(_ compositor: PunktfunkConnection.Compositor) {
        pinned = Self.pins(compositor)
    }

    /// The player's flip between the two models. Refused while pinned, and the choice stands.
    mutating func toggle() -> Bool {
        guard !pinned else { return false }
        choice = choice == .desktop ? .capture : .desktop
        return true
    }

    private static func pins(_ compositor: PunktfunkConnection.Compositor) -> Bool {
        compositor == .gamescope
    }
}
