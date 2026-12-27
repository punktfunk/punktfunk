// The rules of the two PS VR2 Sense controllers on a Vision Pro: what the system says of a controller
// into the wire's values, the long press that opens SteamVR's dashboard, the grip pose, and what a
// motor is told. "Spatial" is Apple's word for a controller that ARKit can place in the room. Nothing
// here calls GameController or ARKit: `SpatialControllers` does, through `SpatialSystem`.
// `SpatialRulesTests` holds the rules.

#if os(macOS) || os(visionOS)
import Foundation
import PunktfunkCore
import simd

/// The wire's buttons, by `PUNKTFUNK_VR_BUTTON_*` bit. A bit's number is the place of the button's
/// count in `PunktfunkVrController.edges`.
struct VrButtons: OptionSet, Sendable {
    let rawValue: UInt8

    static let trigger = VrButtons(rawValue: UInt8(PUNKTFUNK_VR_BUTTON_TRIGGER))
    static let grip = VrButtons(rawValue: UInt8(PUNKTFUNK_VR_BUTTON_GRIP))
    static let stick = VrButtons(rawValue: UInt8(PUNKTFUNK_VR_BUTTON_STICK))
    static let system = VrButtons(rawValue: UInt8(PUNKTFUNK_VR_BUTTON_SYSTEM))
    static let menu = VrButtons(rawValue: UInt8(PUNKTFUNK_VR_BUTTON_MENU))
    static let lower = VrButtons(rawValue: UInt8(PUNKTFUNK_VR_BUTTON_LOWER))
    static let upper = VrButtons(rawValue: UInt8(PUNKTFUNK_VR_BUTTON_UPPER))
}

/// The inputs of one controller at one moment, as GameController gives them.
struct SpatialInputs: Equatable, Sendable {
    enum Power: Sendable { case unknown, battery, charging, full }

    var pressed: VrButtons = []
    /// The buttons whose touch sensor says that a finger rests on them.
    var touched: VrButtons = []
    /// 0 released to 1 fully pulled.
    var trigger: Float = 0
    /// −1 to 1, x right, y away from the player.
    var stick = SIMD2<Float>.zero
    /// 0 empty to 1 full. GameController also says 0 when it does not know.
    var charge: Float = 0
    var power = Power.unknown

    /// The same controller with every finger off it.
    var released: SpatialInputs { SpatialInputs(charge: charge, power: power) }

    /// Adds what one of GameController's names for `button` says. A button can go by more than one name:
    /// it is down when any of them is.
    mutating func add(_ button: VrButtons, isPressed: Bool, isTouched: Bool) {
        if isPressed { pressed.insert(button) }
        if isTouched { touched.insert(button) }
    }

    /// The wire's controller, but for its counts and its time. GameController has no distance of a
    /// finger, so "near" is a touch. A button need not have a touch sensor, and what presses it touches it.
    func wire(edges: SIMD8<UInt8>, reportedNs: UInt64) -> PunktfunkVrController {
        let touched = touched.union(pressed)
        var c = PunktfunkVrController()
        c.model = UInt16(PUNKTFUNK_VR_MODEL_PSVR2_SENSE)
        // The system drives the motor alone: it takes no trigger effect for a spatial controller.
        c.plays = UInt8(PUNKTFUNK_VR_PLAYS_PULSES)
        c.charge = charge > 0 ? UInt8((min(charge, 1) * 100).rounded()) : UInt8(PUNKTFUNK_VR_BATTERY_UNKNOWN)
        c.power = switch power {
        case .unknown: UInt8(PUNKTFUNK_VR_POWER_UNKNOWN)
        case .battery: UInt8(PUNKTFUNK_VR_POWER_BATTERY)
        case .charging: UInt8(PUNKTFUNK_VR_POWER_CHARGING)
        case .full: UInt8(PUNKTFUNK_VR_POWER_FULL)
        }
        c.touched = touched.rawValue
        c.edges = (edges[0], edges[1], edges[2], edges[3], edges[4], edges[5], edges[6], edges[7])
        c.reported_ns = reportedNs
        c.stick = (stick.x, stick.y)
        c.trigger = trigger
        c.grip = pressed.contains(.grip) ? 1 : 0
        c.trigger_near = touched.contains(.trigger) ? 1 : 0
        c.grip_near = touched.contains(.grip) ? 1 : 0
        return c
    }
}

/// The press and release counts of one hand's buttons. They go on when its controller leaves and
/// another one comes, as the host counts them over the session.
///
/// visionOS keeps the PS button for itself. So on the hand with the long press, the left one, holding
/// the menu button for `longPressNs` presses the system button too, which opens SteamVR's dashboard. Both
/// go up together. The menu button itself passes through as it is: with the right stick the host makes a
/// flat game's D-pad of it, and with that stick's click the touchpad's. So a hold during which the right
/// stick leaves its rest or is pressed never is a long press.
struct SpatialButtons: Sendable {
    /// Longer than a tap of a menu button takes, and short enough that a player who holds it for the
    /// dashboard does not let go first.
    static let longPressNs: Int64 = 1_000_000_000
    /// A stick at rest is pushed less far than this, in any direction. The host judges a stick that was
    /// let go by the same length.
    static let stickRest: Float = 0.25

    let hasLongPress: Bool
    /// By button number. Odd is held.
    private(set) var edges = SIMD8<UInt8>.zero
    /// The buttons held, as counted.
    private var held: VrButtons = []
    /// Since when the menu button is held, while that can still become a long press.
    private var menuSinceNs: Int64?
    private var isStickAtRest = true

    init(hasLongPress: Bool) { self.hasLongPress = hasLongPress }

    /// `pressed` are the buttons down from `ns` on. Each change has to come through here, in order: a
    /// press and its release between two states count both.
    mutating func take(_ pressed: VrButtons, at ns: Int64) {
        look(at: ns)
        var down = pressed
        if !pressed.contains(.menu) {
            menuSinceNs = nil
        } else if held.contains(.menu) {
            down.formUnion(held.intersection(.system))
        } else if hasLongPress, isStickAtRest {
            menuSinceNs = ns
        }
        count(down)
    }

    /// The right stick is at `stick` from `ns` on, and pressed in or not.
    mutating func take(rightStick stick: SIMD2<Float>, isPressed: Bool = false, at ns: Int64) {
        look(at: ns)
        isStickAtRest = !isPressed && simd_length(stick) < Self.stickRest
        if !isStickAtRest { menuSinceNs = nil }
    }

    /// Presses the system button once the menu button was held long enough. No report comes while a
    /// finger holds still, so each state asks.
    mutating func look(at ns: Int64) {
        guard let since = menuSinceNs, ns - since >= Self.longPressNs else { return }
        count(held.union(.system))
    }

    /// The controller is gone, and so is every finger on it.
    mutating func letGo() {
        menuSinceNs = nil
        count([])
    }

    private mutating func count(_ down: VrButtons) {
        let changed = down.symmetricDifference(held)
        for n in 0..<8 where changed.rawValue & (1 << n) != 0 { edges[n] &+= 1 }
        held = down
    }
}

/// Where one controller is at one moment, as ARKit has it, in the axes of the ARKit session. Those are
/// the wire's tracking axes too: metres, right-handed, +y up, the origin at floor height.
struct SpatialAnchor: Sendable {
    /// ARKit's own names.
    enum Tracking: Sendable {
        case untracked, orientationTracked, positionOrientationTracked, positionOrientationTrackedLowAccuracy
    }

    /// From OpenXR's grip pose, which the wire carries, to Apple's `grip` location. Neither Apple nor the
    /// SDK says how the two differ. Identity takes them for the same: a hand that sits or points wrong in
    /// SteamVR is put right here, by a turn in the first three columns and metres in the last.
    static let gripFromPose = matrix_identity_float4x4

    /// Turns the controller's axes into the session's.
    var originFromController: simd_float4x4
    /// Where Apple's `grip` location is on the controller.
    var controllerFromGrip: simd_float4x4
    /// Of the controller's origin, along the controller's own axes: m/s, and rad/s as axis × rate.
    var velocity: SIMD3<Float>
    var angularVelocity: SIMD3<Float>
    var tracking: Tracking

    /// The wire's hand. Nil when a number is not finite: the host refuses a whole state for one.
    func body(gripFromPose: simd_float4x4 = SpatialAnchor.gripFromPose) -> VrBody? {
        let hand = originFromController * controllerFromGrip * gripFromPose
        let turn = simd_quatf(originFromController)
        let rate = turn.act(angularVelocity)
        let arm = hand.position - originFromController.position
        // With the turn alone tracked, a speed is a guess that would carry the hand away.
        let speed = tracking == .orientationTracked ? .zero : turn.act(velocity) + cross(rate, arm)
        let orientation = simd_quatf(hand).normalized
        let sum = hand.position.sum() + orientation.vector.sum() + rate.sum() + speed.sum()
        guard sum.isFinite else { return nil }
        let tracking: VrBody.Tracking = switch tracking {
        case .untracked: .lost
        case .orientationTracked: .rotationOnly
        case .positionOrientationTracked: .tracked
        case .positionOrientationTrackedLowAccuracy: .outOfRange
        }
        return VrBody(
            position: hand.position, orientation: orientation,
            linearVelocity: speed, angularVelocity: rate, tracking: tracking)
    }
}

extension SpatialAnchor {
    /// From what ARKit gives. Its coordinate spaces have one ancestor, which need not be the origin of the
    /// ARKit session. The anchor's own transform is from that origin, and `anchor` is the space it is
    /// for, so the two together turn the ancestor into the session.
    init(
        originFromAnchor: simd_float4x4, ancestorFromAnchor anchor: simd_float4x4,
        ancestorFromController controller: simd_float4x4, ancestorFromGrip grip: simd_float4x4,
        velocity: SIMD3<Float>, angularVelocity: SIMD3<Float>, tracking: Tracking
    ) {
        self.init(
            originFromController: originFromAnchor * anchor.inverse * controller,
            controllerFromGrip: controller.inverse * grip,
            velocity: velocity, angularVelocity: angularVelocity, tracking: tracking)
    }
}

private extension simd_float4x4 {
    var position: SIMD3<Float> { SIMD3(columns.3.x, columns.3.y, columns.3.z) }
}

/// One vibration of a controller's motor, in Core Haptics' terms.
struct SpatialVibration: Equatable, Sendable {
    /// 0 to 1.
    var intensity: Float
    /// 0 dull to 1 sharp.
    var sharpness: Float
    var seconds: Double
}

/// What one hand's motor is to do as the outputs come. The host says a pulse several times, each with
/// its number. A vibration ends by itself. The core gives an output with no amplitude once the host has
/// been silent for a second, so nothing here waits for one.
struct SpatialPulses: Sendable {
    enum Step: Equatable, Sendable {
        /// Takes the place of what plays.
        case start(SpatialVibration)
        case stop
    }

    /// The longest pulse, whatever the host asks.
    static let longestS = 10.0
    /// About one Bluetooth report: the start and the stop of a shorter pulse can leave as one, and
    /// nothing is felt.
    static let shortestS = 0.02

    /// The newest pulse. Silence forgets it, so a pulse that is said again after one plays.
    private var number: UInt8?
    /// What plays, or played last.
    private var newest: (vibration: SpatialVibration, endNs: Int64)?

    /// The step that `output`, from `ns` on, asks for; nil when the motor goes on as it is.
    mutating func take(_ output: PunktfunkVrOutput, at ns: Int64) -> Step? {
        // False for a number that is none too.
        let sounds = output.amplitude > 0
        if sounds, output.pulse == number { return nil }
        number = sounds ? output.pulse : nil
        let wasOn = rest(at: ns) != nil
        guard sounds, output.remaining_us > 0 else {
            newest = nil
            return wasOn ? .stop : nil
        }
        let vibration = SpatialVibration(
            intensity: min(output.amplitude, 1), sharpness: Self.sharpness(output.frequency_hz),
            seconds: min(max(Double(output.remaining_us) / 1e6, Self.shortestS), Self.longestS))
        newest = (vibration, ns + Int64(vibration.seconds * 1e9))
        return .start(vibration)
    }

    /// What is left of the pulse at `ns`, for a controller that came during it.
    func rest(at ns: Int64) -> Step? {
        guard let newest, ns < newest.endNs else { return nil }
        var vibration = newest.vibration
        vibration.seconds = Double(newest.endNs - ns) / 1e9
        return .start(vibration)
    }

    /// 0 up to 60 Hz and 1 from 240 Hz, half of it for each octave between: a pitch is felt in octaves.
    /// Core Haptics names no pitch for a sharpness, so both ends are chosen, not measured. A frequency
    /// that is none is dull: Core Haptics must not get a sharpness that is no number.
    static func sharpness(_ hz: Float) -> Float {
        hz.isFinite && hz > 0 ? min(max(log2(hz / 60) / 2, 0), 1) : 0
    }
}
#endif
