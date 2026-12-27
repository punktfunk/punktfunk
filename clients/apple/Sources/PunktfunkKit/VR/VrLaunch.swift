// What the Mac app needs around a VR stream: what this Mac sees of a headset and when a started
// stream may open it, and the VR lines of the stats overlay. `VrStreamDriver` ties them to the
// app.

#if os(macOS)
import AppKit
import Foundation
import PunktfunkCore

/// What this Mac sees of a PS VR2.
struct VrHeadsetFacts: Equatable {
    /// Its USB interfaces are registered.
    var usb = false
    var display = VrDisplay.Place.nowhere
    /// A USB port of this Mac is stuck, as `look` found it.
    private(set) var portStuck = false

    /// A stream can open the headset and take its display.
    var complete: Bool { usb && display == .desktop }
    var seen: Bool { usb || display != .nowhere }

    /// Reads `ports` while the headset has a display but no USB: only then is a stuck port likely
    /// the headset's.
    mutating func look(at ports: () -> [UsbPort]) {
        portStuck = !usb && display != .nowhere && ports().contains(where: \.stuck)
    }

    /// What to tell the player to see to; nil when `complete`. Without USB or a stuck port a
    /// display off the desktop counts for nothing: the headset may be off.
    var missing: VrHeadsetMissing? {
        switch (usb, display) {
        case (true, .desktop): nil
        case (true, .offDesktop): .desktop
        case (true, .nowhere): .display
        case (false, _) where portStuck: .port
        case (false, .desktop): .usb
        case (false, _): .headset
        }
    }
}

/// What a VR stream that waits for the headset still needs.
public enum VrHeadsetMissing: Sendable, Equatable {
    /// The headset is off or not connected.
    case headset
    /// Its display is there, its USB is not.
    case usb
    /// Its display is there, and the USB port it is probably in made no device of it.
    case port
    /// Its USB is there, its display is not.
    case display
    /// macOS keeps its display off the desktop, where no app can draw on it.
    case desktop

    var message: String {
        switch self {
        case .headset: String(localized: L10n.appleVrWaitHeadsetBody)
        case .usb: String(localized: L10n.appleVrWaitUsbBody)
        case .port: String(localized: L10n.appleVrWaitPortBody)
        case .display: String(localized: L10n.appleVrWaitDisplayBody)
        case .desktop: String(localized: L10n.appleVrWaitDesktopBody)
        }
    }
}

/// When a started VR stream may open the headset. The facts and a clock in seconds go in, the
/// step comes out; `VrStreamDriver` does what it says. It notes facts between streams too, so a
/// start with the headset already up opens it at once.
struct VrHeadsetWait {
    enum Step: Equatable {
        case open
        /// Keep waiting; nil while there is nothing yet to tell the player to do.
        case wait(VrHeadsetMissing?)
        /// Ask macOS to put the display on the desktop, tell `askReturned`, and keep waiting.
        case ask
    }

    /// The age at which facts count. macOS can take a display off the desktop again up to a
    /// second after it came, and the headset's USB and display come one after the other.
    static let settleS = 2.0
    /// Opens tried for a headset that came up during the wait, before its end is shown.
    static let opens = 3
    /// Asks made for a display off the desktop before the player is told. On macOS 27.3 Control
    /// Center takes the display back after the first and leaves it after the second; two are
    /// spare. Each waits `settleS`, by when Control Center is done with the one before.
    static let asks = 4

    private(set) var facts = VrHeadsetFacts()
    private var since = -TimeInterval.infinity
    private var waited = false
    private var opened = 0
    private var asked = 0
    private var shown: VrHeadsetMissing?
    private var brought = false
    private var advised = false

    /// An ask of this start put the display on the desktop, so the app may take it off again. Not
    /// once the player was told to choose Extended Display: then that choice may keep it there.
    var broughtDisplay: Bool { brought && !advised }

    mutating func note(_ facts: VrHeadsetFacts, at now: TimeInterval) {
        guard facts != self.facts else { return }
        self.facts = facts
        since = now
        if !facts.complete { opened = 0 }
    }

    /// A new stream was asked for.
    mutating func begin() {
        (waited, opened, asked, shown) = (false, 0, 0, nil)
        (brought, advised) = (false, false)
    }

    /// An ask came back at `now`, which can be a while after the step: the next one waits from
    /// here. Without a way to ask, the player is told next.
    mutating func askReturned(_ answer: VrDisplay.Asked, at now: TimeInterval) {
        since = now
        if answer == .taken { brought = true }
        if answer == .unavailable { asked = Self.asks }
    }

    mutating func step(at now: TimeInterval) -> Step {
        let settled = now - since >= Self.settleS
        if facts.complete, settled {
            opened += 1
            return .open
        }
        waited = true
        // Only a settled loss counts as an unplug: an ask may drop the display for a moment, and a
        // loose cable the USB. Counting those would ask without end.
        if settled, !facts.usb || facts.missing == .display { asked = 0 }
        // A display plugged in again stands where macOS puts it.
        if settled, facts.display == .nowhere { brought = false }
        if settled, facts.missing == .desktop, asked < Self.asks {
            asked += 1
            shown = nil
            return .ask
        }
        if facts.complete { shown = nil } else if settled { shown = facts.missing }
        if shown == .desktop { advised = true }
        return .wait(shown)
    }

    /// Whether a stream that ended before it dialed the host waits for the headset again. One
    /// that lost the headset does. One that could not open it does while the headset may still be
    /// starting: it came up during this wait, and tries are left.
    mutating func waitsAgain(after end: VrStreamEnd, at now: TimeInterval) -> Bool {
        guard end != .stopped else { return false }
        let lost = end == .headsetLeft || end == .displayGone
        guard !facts.complete || ((waited || lost) && opened < Self.opens) else { return false }
        since = now
        (waited, shown) = (true, nil)
        return true
    }
}

/// Watches what this Mac sees of a PS VR2. It only watches and sends the headset nothing.
/// `onChange` runs on the main thread with the facts.
@MainActor
final class VrHeadsetWatch {
    private var facts = VrHeadsetFacts(display: VrDisplay.place())
    private let onChange: (VrHeadsetFacts) -> Void
    private var device: Psvr2Device?
    private var observer: NSObjectProtocol?

    init(onChange: @escaping (VrHeadsetFacts) -> Void) {
        self.onChange = onChange
        observer = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main
        ) { [weak self] _ in MainActor.assumeIsolated { self?.lookAgain() } }
        device = Psvr2Device { [weak self] present in
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    self?.facts.usb = present
                    self?.lookAgain()
                }
            }
        }
        onChange(facts)
    }

    /// Reads where the display is, and the USB ports. macOS posts nothing for a display it keeps
    /// off the desktop or for a stuck port, so a waiting stream asks.
    func lookAgain() {
        facts.display = VrDisplay.place()
        facts.look(at: UsbPort.all)
        onChange(facts)
    }
}

/// The stats overlay's VR lines, after the core's own: missed refreshes at every tier, frames
/// held and frames without a pose from Normal up. The frames count from the stream's start, the
/// refreshes from the last change of the panel's rate.
enum VrStatsLines {
    static func lines(_ s: VrStreamStats, tier: StatsVerbosity) -> [PunktfunkConnection.HudLine] {
        guard tier != .off else { return [] }
        let p = s.present
        let share = p.refreshes > 0 ? Double(p.missedRefreshes) / Double(p.refreshes) * 100 : 0
        var out = [PunktfunkConnection.HudLine(
            role: .detail,
            text: L10n.appleOverlayVrMissed(
                value: "\(p.missedRefreshes) (\(String(format: "%.1f", share))%)"))]
        guard tier != .compact else { return out }
        out.append(.init(role: .detail, text: L10n.appleOverlayVrHeld(value: "\(s.framesHeldForGeneration)")))
        out.append(.init(role: .detail, text: L10n.appleOverlayVrNoPose(value: "\(s.framesWithoutRenderPose)")))
        return out
    }
}
#endif
