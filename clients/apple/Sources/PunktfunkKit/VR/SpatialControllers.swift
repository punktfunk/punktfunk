// The two PS VR2 Sense controllers of a VR stream on a Vision Pro, where the system reads them and
// places them in the room: which controller is which hand, its inputs and its pose into the state the
// host gets, and the host's pulses to its motor. The values are `SpatialRules.swift`'s.
// `SpatialHardware.swift` is GameController and ARKit, behind the two protocols here. This file builds for
// the Mac too, where `SpatialControllersTests` and `VisionVrSessionTests` drive it with fakes.

#if os(macOS) || os(visionOS)
import Foundation
import os
import PunktfunkCore

/// One controller. Its calls come from one queue, but for `hand`.
protocol SpatialDevice: AnyObject, Sendable {
    /// Which hand it is made for; nil for neither. Throws while the system does not know it.
    func hand() async throws -> SenseHand?
    /// Hands on the inputs as they are and then each change until `close`, in order, on a queue of its
    /// own.
    func open(onInputs: @escaping @Sendable (SpatialInputs) -> Void)
    func play(_ step: SpatialPulses.Step)
    /// Gives the controller back to the system and returns at once. `released` ends once its motor was
    /// told to stop too.
    func close(in released: DispatchGroup)
}

/// The system's side of both controllers.
protocol SpatialSystem: AnyObject, Sendable {
    /// Tells of each controller that is connected and of each that comes or leaves, on any queue.
    func start(found: @escaping @Sendable (SpatialDevice) -> Void, left: @escaping @Sendable (SpatialDevice) -> Void)
    func stop()
    /// Has these controllers placed in the room from now on, and no other. Nothing starts once
    /// `isWanted` is false.
    func follow(_ devices: [SpatialDevice], isWanted: @escaping @Sendable () -> Bool) async throws
    /// Where `device` is at `ns` on `CLOCK_UPTIME_RAW`. Nil until it is followed and was seen.
    func anchor(of device: SpatialDevice, at ns: Int64) -> SpatialAnchor?
}

private let spatialLog = ClientLog(category: "vr")

/// The controllers of one VR stream. The first one of each hand has it until it leaves. A controller's
/// inputs go out once the system says which hand it is for, also while nothing places it.
///
/// What an input or a state touches is under `hands`; everything else belongs to `queue`.
final class SpatialControllers: VisionVrControllers, @unchecked Sendable {
    /// The system can refuse a controller that just connected. It is asked again after each of these
    /// waits, and then not before a controller comes or leaves, `trackAgain` or `trackingAllowed`: a refusal
    /// that lasts so long is the player's.
    static let retryWaitsS = [0.25, 0.5, 1, 2, 4]
    /// A tracking that the system stops sooner than this after its start counts as refused, or one that
    /// never holds would be started without end. Longer than all the waits together.
    static let steadyNs: Int64 = 10_000_000_000

    private struct Hand {
        var device: SpatialDevice?
        /// Nil until the first ones came.
        var inputs: SpatialInputs?
        var buttons: SpatialButtons
        /// Both hands pause together.
        var isPaused = false
    }

    private struct Known {
        let device: SpatialDevice
        var hand: SenseHand?
    }

    private let system: SpatialSystem
    private let retryWaitsS: [Double]
    private let now: @Sendable () -> Int64
    private let queue = DispatchQueue(label: "io.unom.punktfunk.vr-spatial", qos: .userInteractive)
    /// By `SenseHand`.
    private let hands = OSAllocatedUnfairLock(uncheckedState: SenseHand.allCases.map {
        Hand(buttons: SpatialButtons(hasLongPress: $0 == .left))
    })
    /// The number of the open that lasts; nil while closed.
    private let opening = OSAllocatedUnfairLock<Int?>(initialState: nil)
    private var openings = 0
    private var onReport: @Sendable () -> Void = {}
    /// The connected controllers, the first one first.
    private var known: [Known] = []
    /// By `SenseHand`.
    private var pulses = SenseHand.allCases.map { _ in SpatialPulses() }
    /// The controllers that `system` was last asked to track, and whether it is still at it. None once
    /// it refused or stopped.
    private var followed: [SpatialDevice] = []
    private var isAsking = false
    /// Counts the starts, so that a retry gives way to a start that came before it.
    private var starts = 0
    /// How many starts in a row were refused before the last one, and when that was over.
    private var tries = 0
    private var startedNs: Int64 = 0

    init(system: SpatialSystem, retryWaitsS: [Double] = SpatialControllers.retryWaitsS,
         now: @escaping @Sendable () -> Int64 = { VrClock.uptimeNowNs() }) {
        (self.system, self.retryWaitsS, self.now) = (system, retryWaitsS, now)
    }

    // MARK: The surface of `VisionVrControllers`

    func open(onReport: @escaping @Sendable () -> Void) {
        queue.async { [self] in
            guard !isOpen else { return }
            openings += 1
            opening.withLock { [openings] in $0 = openings }
            self.onReport = onReport
            // The log names each controller found after this line.
            spatialLog.info("spatial controllers wanted")
            // One that the system found for an earlier open is told on this queue after a later one.
            let isWanted = lasting()
            system.start(
                found: { [weak self] device in self?.queue.async { if isWanted() { self?.found(device) } } },
                left: { [weak self] device in self?.queue.async { if isWanted() { self?.left(device) } } })
        }
    }

    /// For the session, which owns the ARKit session and hears its events: the provider that it was last
    /// given has stopped. Has both controllers tracked anew.
    func trackAgain() {
        queue.async { [self] in
            guard isOpen else { return }
            followed = []
            // `asked` sees to it once the start under way is over.
            guard !isAsking else { return }
            if now() - startedNs < Self.steadyNs { followLater("stopped by the system") } else { follow() }
        }
    }

    /// The player's answer starts the tries anew: at once, or after the start under way when that was still
    /// refused. A tracking that holds goes on.
    func trackingAllowed() {
        queue.async { [self] in
            guard isOpen else { return }
            tries = 0
            follow()
        }
    }

    func close(in released: DispatchGroup) {
        released.enter()
        queue.async { [self] in
            if isOpen {
                opening.withLock { $0 = nil }
                system.stop()
                (known, followed) = ([], [])
                settle(in: released)
                pulses = pulses.map { _ in SpatialPulses() }
                onReport = {}
            }
            released.leave()
        }
    }

    /// For the session, while its scene is not active: the system's own overlays may have the controllers
    /// then. From the return of `pause` on every state has them with no button down, and both motors
    /// stop. They stay the stream's and stay tracked. `resume` ends it; a button that is held through
    /// it goes down with the next change of its controller. A pause outlasts `close` and `open`.
    func pause() {
        let ns = now()
        hands.withLockUnchecked { hands in
            for n in hands.indices {
                hands[n].isPaused = true
                hands[n].inputs = hands[n].inputs?.released
                hands[n].buttons.letGo()
            }
            hands[0].buttons.take(rightStick: .zero, at: ns)
        }
        queue.async { [self] in
            pulses = pulses.map { _ in SpatialPulses() }
            for hand in SenseHand.allCases { device(of: hand)?.play(.stop) }
        }
    }

    func resume() {
        hands.withLockUnchecked { hands in
            for n in hands.indices { hands[n].isPaused = false }
        }
    }

    /// GameController tells of a change and of a disconnect, and of nothing between. So a controller
    /// that is connected reports in every state: the host lets go of one silent for half a second.
    func add(to state: inout PunktfunkVrState, at ns: Int64, toHostNs: Int64) {
        let seenNs = now()
        for hand in SenseHand.allCases {
            let (device, controller) = hands.withLockUnchecked { hands -> (SpatialDevice?, PunktfunkVrController?) in
                let n = Int(hand.rawValue)
                hands[n].buttons.look(at: seenNs)
                let reportedNs = UInt64(clamping: seenNs &+ toHostNs)
                return (hands[n].device, hands[n].inputs?.wire(edges: hands[n].buttons.edges, reportedNs: reportedNs))
            }
            guard let device, let controller else { continue }
            // Only a complete state carries poses.
            let isComplete = state.present & UInt8(PUNKTFUNK_VR_STATE_COMPLETE) != 0
            let body = isComplete ? system.anchor(of: device, at: ns)?.body()?.c : nil
            switch hand {
            case .left:
                state.left = controller
                state.present |= UInt8(PUNKTFUNK_VR_STATE_LEFT)
                if let body { (state.left_hand, state.present) = (body, state.present | UInt8(PUNKTFUNK_VR_STATE_LEFT_HAND)) }
            case .right:
                state.right = controller
                state.present |= UInt8(PUNKTFUNK_VR_STATE_RIGHT)
                if let body { (state.right_hand, state.present) = (body, state.present | UInt8(PUNKTFUNK_VR_STATE_RIGHT_HAND)) }
            }
        }
    }

    func play(_ output: PunktfunkVrOutput) {
        guard !hands.withLockUnchecked({ $0[0].isPaused }) else { return }
        let ns = now()
        queue.async { [self] in
            guard isOpen, let hand = SenseHand(rawValue: output.hand),
                  let step = pulses[Int(hand.rawValue)].take(output, at: ns) else { return }
            device(of: hand)?.play(step)
        }
    }

    private var isOpen: Bool { opening.withLock { $0 } != nil }

    /// Whether the open of this moment still lasts, on any queue.
    private func lasting() -> @Sendable () -> Bool {
        let number = opening.withLock { $0 }
        return { [opening] in number != nil && opening.withLock { $0 } == number }
    }

    // MARK: Which controller has each hand, on `queue`

    private func device(of hand: SenseHand) -> SpatialDevice? {
        hands.withLockUnchecked { $0[Int(hand.rawValue)].device }
    }

    private func found(_ device: SpatialDevice) {
        guard !known.contains(where: { $0.device === device }) else { return }
        known.append(Known(device: device))
        askHand(of: device, tries: 0)
    }

    private func left(_ device: SpatialDevice) {
        known.removeAll { $0.device === device }
        settle()
    }

    private func askHand(of device: SpatialDevice, tries: Int) {
        Task { [weak self] in
            let answer: Result<SenseHand?, Error>
            do { answer = .success(try await device.hand()) } catch { answer = .failure(error) }
            self?.queue.async { [weak self] in self?.answered(answer, for: device, tries: tries) }
        }
    }

    private func answered(_ answer: Result<SenseHand?, Error>, for device: SpatialDevice, tries: Int) {
        guard let n = known.firstIndex(where: { $0.device === device }) else { return }
        switch answer {
        case .success(let hand?):
            known[n].hand = hand
            settle()
        case .success(nil):
            spatialLog.warning("spatial controller is for neither hand, left out")
        case .failure(let error):
            again(after: tries, "spatial controller not known: \(error)") { $0.askHand(of: device, tries: tries + 1) }
        }
    }

    /// Runs `block` after the wait that follows `tries` tries, if there is one. The log has the first
    /// refusal and the last.
    private func again(after tries: Int, _ why: String, _ block: @escaping (SpatialControllers) -> Void) {
        guard tries < retryWaitsS.count else {
            return spatialLog.warning("\(why), given up after \(tries + 1) tries")
        }
        if tries == 0 { spatialLog.warning("\(why)") }
        queue.asyncAfter(deadline: .now() + retryWaitsS[tries]) { [weak self, isWanted = lasting()] in
            if let self, isWanted() { block(self) }
        }
    }

    /// Gives each hand the first controller known for it. `released` waits for those that had one.
    private func settle(in released: DispatchGroup = DispatchGroup()) {
        for hand in SenseHand.allCases {
            let old = device(of: hand), new = known.first { $0.hand == hand }?.device
            guard old !== new else { continue }
            hands.withLockUnchecked { hands in
                let n = Int(hand.rawValue)
                (hands[n].device, hands[n].inputs) = (new, nil)
                hands[n].buttons.letGo()
                if hand == .right { hands[0].buttons.take(rightStick: .zero, at: now()) }
            }
            if let old {
                old.close(in: released)
                spatialLog.info("spatial controller released hand=\(hand)")
            }
            guard let new else { continue }
            spatialLog.info("spatial controller taken hand=\(hand)")
            new.open { [weak self, onReport] inputs in
                if self?.heard(inputs, from: new, hand) == true { onReport() }
            }
            if let rest = pulses[Int(hand.rawValue)].rest(at: now()) { new.play(rest) }
        }
        follow()
    }

    /// The device's own queue. Every change of a button comes through here, in order. False for a
    /// device that no longer has the hand.
    private func heard(_ inputs: SpatialInputs, from device: SpatialDevice, _ hand: SenseHand) -> Bool {
        let ns = now()
        return hands.withLockUnchecked { hands in
            let n = Int(hand.rawValue)
            guard hands[n].device === device else { return false }
            let inputs = hands[n].isPaused ? inputs.released : inputs
            hands[n].inputs = inputs
            hands[n].buttons.take(inputs.pressed, at: ns)
            // The left hand's long press asks for the right stick.
            if hand == .right {
                hands[0].buttons.take(rightStick: inputs.stick, isPressed: inputs.pressed.contains(.stick), at: ns)
            }
            return true
        }
    }

    // MARK: The place in the room, on `queue`

    /// Asks for the hands' controllers to be tracked when one of them is not. One that left changes
    /// nothing: a new start would lose the other one for a moment. One question at a time: what comes
    /// meanwhile is asked for after it.
    private func follow(tries: Int = 0) {
        let wanted = SenseHand.allCases.compactMap(device(of:))
        guard !isAsking, hasNew(wanted, since: followed) else { return }
        (isAsking, followed, starts, self.tries) = (true, wanted, starts + 1, tries)
        Task { [weak self, system, isWanted = lasting()] in
            var failure: Error?
            do { try await system.follow(wanted, isWanted: isWanted) } catch { failure = error }
            self?.queue.async { [weak self, failure] in self?.asked(failure, for: wanted) }
        }
    }

    private func asked(_ failure: Error?, for asked: [SpatialDevice]) {
        (isAsking, startedNs) = (false, now())
        guard isOpen else { return }
        if failure != nil { followed = [] }
        // A controller that came meanwhile is a new question, also when this one was the last try.
        if !followed.isEmpty || hasNew(SenseHand.allCases.compactMap(device(of:)), since: asked) { return follow() }
        followLater(failure.map { "\($0)" } ?? "stopped by the system")
    }

    /// Tries the start that was refused again after its wait.
    private func followLater(_ why: String) {
        again(after: tries, "spatial controllers not tracked: \(why)") { [starts, tries] in
            if $0.starts == starts { $0.follow(tries: tries + 1) }
        }
    }

    private func hasNew(_ devices: [SpatialDevice], since old: [SpatialDevice]) -> Bool {
        devices.contains { new in !old.contains { $0 === new } }
    }
}
#endif
