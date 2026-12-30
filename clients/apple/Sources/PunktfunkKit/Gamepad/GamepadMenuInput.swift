// Left-stick/dpad menu navigation outside a stream: the console, and the trust card.
//
// Polls every controller at 60 Hz while one is attached, instead of installing
// `valueChangedHandler`/`pressedChangedHandler` callbacks: handlers installed here outside a
// stream have not fired on-device, while a poll reads the same controller (as
// `ControllerTestView`'s "Input" card does). Being read-only, it cannot conflict with the
// handlers `GamepadCapture` installs once a stream starts.
//
// The button set mirrors a console launcher: A confirms, B backs out, Y is a screen's secondary
// action, X a tertiary one, the shoulders (L1/R1) and the triggers (L2/R2) are optional fast
// steps, and ☰ and ⧉ are events of their own. Directional moves and trigger pulls auto-repeat
// while held, after an initial delay; every button is edge-triggered (fires once per press).
//
// Every controller on its side that no stream holds steers (`PadSides.menuReads`), merged into one
// `Snapshot` as the desktop merges them: buttons and dpad OR'd, the stick and each trigger from
// whoever has it furthest. A controller Change order waits on does not steer: its first press goes to the
// player rules alone. The Steam Controller 2 that `Sc2MenuPad` reads directly on iOS, visionOS
// and tvOS, where GameController surfaces no such device, joins the merge. A poll also tells the
// rules each controller's press.

import Combine
import Foundation
import GameController

@MainActor
public final class GamepadMenuInput {
    public enum Direction: Equatable, Sendable {
        case up, down, left, right
    }

    /// One poll's worth of pad, from either source. Only what a menu navigates with: the left
    /// stick, the dpad, the triggers, and the eight buttons the screens bind.
    struct Snapshot: Equatable {
        var confirm = false // A
        var back = false // B
        var secondary = false // Y
        var tertiary = false // X
        var leftShoulder = false
        var rightShoulder = false
        var menu = false // ☰
        var view = false // ⧉
        /// The triggers, 0…1.
        var leftTrigger: Float = 0
        var rightTrigger: Float = 0
        /// Left stick, −1…1, +y up (GameController's convention, and the SC2's).
        var x: Float = 0
        var y: Float = 0
        var up = false
        var down = false
        var left = false
        var right = false
        /// Any button, or a stick past half its travel: a press as the player rules count one.
        var pressing = false

        init() {}

        init(_ gamepad: GCExtendedGamepad) {
            // By place: the bottom button confirms on every pad, a Switch Pro's B included.
            confirm = gamepad.button(at: .a).isPressed
            back = gamepad.button(at: .b).isPressed
            secondary = gamepad.button(at: .y).isPressed
            tertiary = gamepad.button(at: .x).isPressed
            leftShoulder = gamepad.leftShoulder.isPressed
            rightShoulder = gamepad.rightShoulder.isPressed
            menu = gamepad.buttonMenu.isPressed
            view = gamepad.buttonOptions?.isPressed == true
            leftTrigger = gamepad.leftTrigger.value
            rightTrigger = gamepad.rightTrigger.value
            x = gamepad.leftThumbstick.xAxis.value
            y = gamepad.leftThumbstick.yAxis.value
            // Discrete `.isPressed`, not the dpad's combined axis: only the former is confirmed
            // on-device.
            up = gamepad.dpad.up.isPressed
            down = gamepad.dpad.down.isPressed
            left = gamepad.dpad.left.isPressed
            right = gamepad.dpad.right.isPressed
            let sticks = [gamepad.leftThumbstick, gamepad.rightThumbstick, gamepad.dpad]
            pressing = sticks.contains { abs($0.xAxis.value) > 0.5 || abs($0.yAxis.value) > 0.5 }
                || gamepad.controller?.physicalInputProfile.buttons.values.contains { $0.isPressed } == true
        }

        /// A parsed SC2 state report. The sticks are the device's raw i16 and the triggers
        /// 0…255, scaled to the same ranges the GameController path delivers.
        init(sc2 state: Sc2Device.State) {
            func held(_ bit: UInt32) -> Bool { state.buttons & bit != 0 }
            confirm = held(Sc2Device.btnA)
            back = held(Sc2Device.btnB)
            secondary = held(Sc2Device.btnY)
            tertiary = held(Sc2Device.btnX)
            leftShoulder = held(Sc2Device.btnLB)
            rightShoulder = held(Sc2Device.btnRB)
            menu = held(Sc2Device.btnMenu)
            view = held(Sc2Device.btnView)
            leftTrigger = Float(state.lt) / 255
            rightTrigger = Float(state.rt) / 255
            x = Float(state.lsX) / 32767
            y = Float(state.lsY) / 32767
            up = held(Sc2Device.btnDpadUp)
            down = held(Sc2Device.btnDpadDown)
            left = held(Sc2Device.btnDpadLeft)
            right = held(Sc2Device.btnDpadRight)
            pressing = state.buttons != 0 || abs(x) > 0.5 || abs(y) > 0.5
                || leftTrigger > 0.5 || rightTrigger > 0.5
        }

        /// Every steering pad as one (pf-client-core's `merge_samples`): buttons and dpad OR'd,
        /// the stick and each trigger from whoever has it furthest, so two pads pushing at once
        /// read as one hand instead of cancelling, and one repeat clock steps the list.
        static func merged(_ pads: [Snapshot]) -> Snapshot {
            var out = Snapshot()
            var best: Float = -1
            for p in pads {
                out.confirm = out.confirm || p.confirm
                out.back = out.back || p.back
                out.secondary = out.secondary || p.secondary
                out.tertiary = out.tertiary || p.tertiary
                out.leftShoulder = out.leftShoulder || p.leftShoulder
                out.rightShoulder = out.rightShoulder || p.rightShoulder
                out.menu = out.menu || p.menu
                out.view = out.view || p.view
                out.leftTrigger = max(out.leftTrigger, p.leftTrigger)
                out.rightTrigger = max(out.rightTrigger, p.rightTrigger)
                out.up = out.up || p.up
                out.down = out.down || p.down
                out.left = out.left || p.left
                out.right = out.right || p.right
                out.pressing = out.pressing || p.pressing
                let size = p.x * p.x + p.y * p.y
                if size > best {
                    best = size
                    (out.x, out.y) = (p.x, p.y)
                }
            }
            return out
        }
    }

    /// One trigger as a press. It fires past half its travel, then at the pace of a held
    /// direction until it is back at 0.3 (pf-client-core's `MENU_RELEASE`): a slow pull is one
    /// press.
    @MainActor
    struct Pull {
        private var held = false
        /// When it fires again while held.
        private var next: TimeInterval = 0

        /// Take over a trigger held right now. It fires only once it was let go.
        mutating func adopt(_ travel: Float) {
            held = travel > 0.5
            next = .infinity
        }

        /// Whether a trigger this far down fires at `now`.
        mutating func fires(_ travel: Float, at now: TimeInterval) -> Bool {
            let was = held
            held = travel > (was ? 0.3 : 0.5)
            guard held, !was || now >= next else { return false }
            next = now + (was ? GamepadMenuInput.repeatInterval : GamepadMenuInput.initialRepeatDelay)
            return true
        }
    }

    /// The pads that steer this poll: all of them but those Change order waits on (`awaits`).
    static func steering(
        _ pads: [(id: Int32, pad: Snapshot)], awaits: (Int32) -> Bool
    ) -> [(id: Int32, pad: Snapshot)] {
        pads.filter { !awaits($0.id) }
    }

    private let manager: GamepadManager
    /// The side whose console or prompt this steers: it reads the controllers placed there. Nil
    /// reads every controller no stream holds.
    public var side: UUID?
    /// While set, only these controllers steer, on whatever side, and none a stream holds: a
    /// map open for one controller hears only it.
    public var only: Set<Int32>?
    /// While set, Back is the one press passed on: a map open for the keyboard closes with it.
    public var backAlone = false
    private var pollTimer: Timer?
    /// Whether a pad the poll can read is attached: the two sources `livePads` reads.
    private var padWatch: AnyCancellable?
    private var isActive = false
    /// Seed the pressed-state trackers from the LIVE controller on the first poll after a
    /// (re)start, firing nothing. Screens hand the controller off (a keyboard closes, a cover
    /// dismisses) while the user is still holding the very button that triggered the handoff —
    /// without this, the next screen's first poll would read that held button as a fresh edge
    /// and act on the same press twice (e.g. the B that closed the keyboard also backing out
    /// of the screen underneath).
    private var needsSnapshot = false
    private var currentDirection: Direction?
    private var repeatTimer: Timer?
    private var wasConfirmPressed = false
    private var wasSecondaryPressed = false
    private var wasTertiaryPressed = false
    private var wasBackPressed = false
    private var wasLeftShoulderPressed = false
    private var wasRightShoulderPressed = false
    private var wasMenuPressed = false
    private var wasViewPressed = false
    private var leftPull = Pull()
    private var rightPull = Pull()
    /// The pads that steered the last poll. When they change, what they hold is adopted.
    private var steered: [Int32] = []
    /// The controller that raised the last event, by the player rules' handle: where its haptic
    /// cue plays. Nil before the first event.
    public private(set) var acted: Int32?
    /// The pads pressing at the last poll: the rules hear each press once, on its rising edge.
    private var pressing: Set<Int32> = []

    /// Discrete directional move — already debounced (fires once on a fresh press, then repeats
    /// on a hold after an initial delay, like a standard menu).
    public var onMove: ((Direction) -> Void)?
    /// Button A (or equivalent primary action) — edge-triggered, fires once per press.
    public var onConfirm: (() -> Void)?
    /// Button Y (or equivalent secondary action, e.g. "open library") — edge-triggered.
    public var onSecondary: (() -> Void)?
    /// Button X (or equivalent tertiary action, e.g. "settings" / "delete") — edge-triggered.
    public var onTertiary: (() -> Void)?
    /// Button B (or equivalent back/dismiss) — edge-triggered.
    public var onBack: (() -> Void)?
    /// Shoulder buttons (L1 `false` / R1 `true`) — edge-triggered fast-jump steps, optional per
    /// screen. Unset ⇒ the shoulders do nothing.
    public var onShoulder: ((Bool) -> Void)?
    /// ☰, the Menu or Start button, with the handle of a controller that pressed it —
    /// edge-triggered. Unset ⇒ it does nothing.
    public var onMenu: ((Int32) -> Void)?
    /// ⧉, the Options button: View, Create or −, by brand — edge-triggered. Unset ⇒ it does
    /// nothing.
    public var onView: (() -> Void)?
    /// The triggers (L2 `false` / R2 `true`): one step per pull, then repeating while held.
    /// Unset ⇒ they do nothing.
    public var onTrigger: ((Bool) -> Void)?

    /// Dead zone, per stick axis: an axis at or below this in size reads as neutral.
    private let deadzone: Float = 0.5
    static let initialRepeatDelay: TimeInterval = 0.38
    static let repeatInterval: TimeInterval = 0.16
    private let pollInterval: TimeInterval = 1.0 / 60.0

    public init(manager: GamepadManager) {
        self.manager = manager
    }

    /// An owner that drops this without `stop()` leaves no timer on the run loop.
    isolated deinit { stop() }

    /// Reads the pad from now on. The poll runs only while a pad is attached, so with none
    /// nothing wakes the main thread.
    public func start() {
        guard !isActive else { return }
        isActive = true
        padWatch = manager.$active.combineLatest(manager.$sc2MenuAttached)
            .map { active, sc2 in active != nil || sc2 }
            .removeDuplicates()
            .sink { [weak self] attached in
                MainActor.assumeIsolated { self?.polls(attached) }
            }
    }

    /// Starts the poll for an attached pad, with a fresh `needsSnapshot`, or stops it and lets
    /// go of a held direction once none is attached.
    private func polls(_ attached: Bool) {
        guard attached else {
            pollTimer?.invalidate()
            pollTimer = nil
            updateDirection(nil)
            return
        }
        guard pollTimer == nil else { return }
        needsSnapshot = true
        let timer = Timer(timeInterval: pollInterval, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.poll() }
        }
        RunLoop.main.add(timer, forMode: .common)
        pollTimer = timer
    }

    public func stop() {
        isActive = false
        padWatch = nil
        pollTimer?.invalidate()
        pollTimer = nil
        repeatTimer?.invalidate()
        repeatTimer = nil
        currentDirection = nil
        steered = []
        pressing = []
        wasConfirmPressed = false
        wasSecondaryPressed = false
        wasTertiaryPressed = false
        wasBackPressed = false
        wasLeftShoulderPressed = false
        wasRightShoulderPressed = false
        wasMenuPressed = false
        wasViewPressed = false
        leftPull = Pull()
        rightPull = Pull()
    }

    /// Reads the live pads fresh every tick (no persistent binding to a specific controller
    /// needed) — a disconnect/reconnect or a controller switch is just picked up on the next poll.
    /// A pad a stream hands back changes who steers, so what it holds is adopted.
    private func poll() {
        guard isActive else { return }
        let pads = livePads()
        for p in pads where p.pad.pressing && !pressing.contains(p.id) {
            manager.pressed(handle: p.id)
        }
        pressing = Set(pads.filter(\.pad.pressing).map(\.id))
        // Asked after the presses: one that lets a pad into Change order changes who steers,
        // so what it holds is adopted, not fired.
        let steer = Self.steering(pads, awaits: manager.awaits)
        if steer.map(\.id) != steered {
            steered = steer.map(\.id)
            needsSnapshot = true
        }
        guard !steer.isEmpty else {
            // The controller went away mid-press. Returning here would leave a held direction's
            // repeat timer running forever, walking the list to its end and bumping there every
            // repeat interval — visible whenever the console UI stays up without a pad.
            updateDirection(nil)
            return
        }
        let pad = Snapshot.merged(steer.map(\.pad))

        if needsSnapshot {
            // Adopt whatever is held right now without firing (see `needsSnapshot`): a button
            // must be RELEASED after a handoff before it can act here, and a held direction only
            // keeps moving once it changes or re-engages.
            needsSnapshot = false
            wasConfirmPressed = pad.confirm
            wasSecondaryPressed = pad.secondary
            wasTertiaryPressed = pad.tertiary
            wasBackPressed = pad.back
            wasLeftShoulderPressed = pad.leftShoulder
            wasRightShoulderPressed = pad.rightShoulder
            wasMenuPressed = pad.menu
            wasViewPressed = pad.view
            leftPull.adopt(pad.leftTrigger)
            rightPull.adopt(pad.rightTrigger)
            currentDirection = directionFrom(pad)
            return
        }

        let all = !backAlone
        edge(\.confirm, of: steer, &wasConfirmPressed) { _ in if all { onConfirm?() } }
        edge(\.secondary, of: steer, &wasSecondaryPressed) { _ in if all { onSecondary?() } }
        edge(\.tertiary, of: steer, &wasTertiaryPressed) { _ in if all { onTertiary?() } }
        edge(\.back, of: steer, &wasBackPressed) { _ in onBack?() }
        edge(\.leftShoulder, of: steer, &wasLeftShoulderPressed) { _ in if all { onShoulder?(false) } }
        edge(\.rightShoulder, of: steer, &wasRightShoulderPressed) { _ in if all { onShoulder?(true) } }
        edge(\.menu, of: steer, &wasMenuPressed) { if all { onMenu?($0) } }
        edge(\.view, of: steer, &wasViewPressed) { _ in if all { onView?() } }
        pull(\.leftTrigger, of: steer, &leftPull) { if all { onTrigger?(false) } }
        pull(\.rightTrigger, of: steer, &rightPull) { if all { onTrigger?(true) } }

        let direction = all ? directionFrom(pad) : nil
        if direction != nil, direction != currentDirection,
            let by = steer.first(where: { directionFrom($0.pad) == direction })
        {
            acted = by.id
        }
        updateDirection(direction)
    }

    /// Every pad this reads this tick, by the player rules' handle. The SC2 reader's pad is one
    /// GameController cannot see at all, so no device is read twice. It has handle 0 while the
    /// rules do not count it: on a Mac, whose twin has the card, and beside a stream.
    private func livePads() -> [(id: Int32, pad: Snapshot)] {
        let sides = manager.sides
        let reads = { [side, only] (id: Int32) in
            guard let only else { return sides.menuReads(id, side: side) }
            return only.contains(id) && sides.stream(holding: id) == nil
        }
        var pads: [(id: Int32, pad: Snapshot)] = manager.forwarded.compactMap { dc in
            guard let id = manager.handle(for: dc), reads(id),
                  let g = dc.controller.extendedGamepad else { return nil }
            return (id, Snapshot(g))
        }
        let steam = manager.sc2Pad ?? 0
        if reads(steam), let sc2 = manager.sc2MenuState {
            pads.append((steam, Snapshot(sc2: sc2)))
        }
        return pads
    }

    /// Whether a pad that drives these menus holds B, polled while the input test has the pads.
    public var backHeld: Bool { livePads().contains { $0.pad.back } }

    /// Fire `action` with the handle of the controller that pressed `button`, once it is down on
    /// any of `pads` and was up on all. `was` tracks the last state.
    private func edge(
        _ button: KeyPath<Snapshot, Bool>, of pads: [(id: Int32, pad: Snapshot)],
        _ was: inout Bool, _ action: (Int32) -> Void
    ) {
        let by = pads.first { $0.pad[keyPath: button] }?.id
        if let by, !was {
            acted = by
            action(by)
        }
        was = by != nil
    }

    /// Run `action` when `trigger` fires, read from the pad of `pads` that has it furthest down.
    private func pull(
        _ trigger: KeyPath<Snapshot, Float>, of pads: [(id: Int32, pad: Snapshot)],
        _ state: inout Pull, _ action: () -> Void
    ) {
        guard let by = pads.max(by: { $0.pad[keyPath: trigger] < $1.pad[keyPath: trigger] }),
              state.fires(by.pad[keyPath: trigger], at: ProcessInfo.processInfo.systemUptime)
        else { return }
        acted = by.id
        action()
    }

    /// The current requested direction: the left stick is the primary/natural input; the dpad is
    /// an alternative.
    private func directionFrom(_ pad: Snapshot) -> Direction? {
        let x = pad.x
        let y = pad.y
        // HYSTERESIS: an engaged direction stays engaged until ITS OWN input releases, even if the
        // other axis is momentarily larger. Without this a single flick to the right passed through
        // samples where |y| > |x| on the way out of the dead zone and read as UP, then RIGHT — two
        // moves for one gesture. Invisible on the carousels (their vertical axis is inert or a
        // menu), a "random jump" on any 2-D field such as the library grid.
        if let current = currentDirection {
            let held: Bool
            switch current {
            case .left: held = (x < -deadzone && abs(x) >= abs(y) * 0.5) || pad.left
            case .right: held = (x > deadzone && abs(x) >= abs(y) * 0.5) || pad.right
            case .up: held = (y > deadzone && abs(y) >= abs(x) * 0.5) || pad.up
            case .down: held = (y < -deadzone && abs(y) >= abs(x) * 0.5) || pad.down
            }
            if held { return current }
        }
        // Horizontal wins an exact |x| == |y| diagonal tie (>=), matching the SDL core and Android
        // nav so a perfect 45° push resolves to the same direction on every client.
        if abs(x) >= abs(y), abs(x) > deadzone {
            return x > 0 ? .right : .left
        } else if abs(y) > deadzone {
            return y > 0 ? .up : .down
        }
        if pad.left { return .left }
        if pad.right { return .right }
        if pad.up { return .up }
        if pad.down { return .down }
        return nil
    }

    private func updateDirection(_ direction: Direction?) {
        guard direction != currentDirection else { return }
        repeatTimer?.invalidate()
        repeatTimer = nil
        currentDirection = direction
        guard let direction else { return }
        onMove?(direction)
        // First repeat after a longer delay (so a quick tap doesn't double-move), then steady.
        let timer = Timer(timeInterval: Self.initialRepeatDelay, repeats: false) { [weak self] _ in
            Task { @MainActor in
                // Re-checked after the hop: a `stop()` landing in this window has already
                // invalidated the one-shot, and without this it would install a repeat on a
                // stopped poller — which then drives a screen that is no longer on top.
                guard let self, self.isActive else { return }
                self.repeatTimer?.invalidate()
                let repeating = Timer(timeInterval: Self.repeatInterval, repeats: true) { [weak self] _ in
                    Task { @MainActor in self?.onMove?(direction) }
                }
                RunLoop.main.add(repeating, forMode: .common)
                self.repeatTimer = repeating
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        repeatTimer = timer
    }
}
