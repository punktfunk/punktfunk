// The light of the headset's panel. An HDR game needs the highest brightness level for its
// highlights; an SDR game keeps the headset's own, at which motion is sharper. The way from one to
// the other goes through black: a level takes a moment to show, and a picture in the codes of
// the wrong level would flash.

#if os(macOS)
import Foundation

/// What the panel is set to, and what a picture's codes are made for.
public enum VrLight: Equatable, Sendable { case sdr, hdr }

/// The levels and codes of the two lights.
struct VrHdr: Equatable, Sendable {
    /// The headset's own brightness level, 0 to 31. Nil while nobody has measured it: then the
    /// client sends no level at all, because it could not put the headset's own one back.
    var sdrLevel: Int?
    /// The code SDR white gets in HDR light, 1 being the panel's top code: at level 31 it is then as
    /// bright as the top code at `sdrLevel`.
    var white: Float
    /// How long after the headset took a level the panel still shows the one before.
    var settleS: Double
    /// What the host hears the panel reaches above SDR white. At 1 it sends no HDR.
    var peakOverSdrWhite: Float

    /// The PS VR2's. Measurement B of the HDR design sets all four: the photos the first two, the
    /// film the third. Until then HDR stays off; `peakOverSdrWhite` is then `pow(white, -2.2)`.
    static let psvr2 = VrHdr(sdrLevel: nil, white: 0.67, settleS: 0.1, peakOverSdrWhite: 1)

    func level(_ light: VrLight) -> Int? {
        light == .sdr || sdrLevel == nil ? sdrLevel : 31
    }

    func white(_ light: VrLight) -> Float { light == .hdr ? white : 1 }
}

/// Sets the headset's level for a light, one request at a time.
final class VrLevels: @unchecked Sendable {
    let hdr: VrHdr
    private let headset: VrHeadsetPort
    private let queue = DispatchQueue(label: "io.unom.punktfunk.vr-level", qos: .userInteractive)
    private var sent = false, over = false // the queue's

    init(_ hdr: VrHdr, headset: VrHeadsetPort) { (self.hdr, self.headset) = (hdr, headset) }

    /// The headset's own level, before anything is drawn. Whether the headset took it; blocks up
    /// to two seconds.
    func begin() -> Bool { queue.sync { send(.sdr, orHold: .sdr) } }

    /// Returns at once. `then` hears whether the headset took the level, on this object's queue,
    /// once the level of the light before has gone out again if not.
    func set(_ light: VrLight, then: @escaping @Sendable (Bool) -> Void) {
        queue.async { [self] in then(send(light, orHold: light == .hdr ? .sdr : .hdr)) }
    }

    /// The headset's own level again, if it ever took one, and none after it.
    func restore() {
        queue.sync {
            over = true
            if sent { _ = send(.sdr) }
        }
    }

    /// A request that failed may still have reached the panel, so the light that stays is sent.
    private func send(_ light: VrLight, orHold kept: VrLight) -> Bool {
        let taken = send(light)
        if !taken { hold(kept) }
        return taken
    }

    /// Sends the level of the light that stays, after growing waits until the headset takes it:
    /// before that nothing tells which level the panel has.
    private func hold(_ kept: VrLight, wait: Double = 0.25) {
        guard !over, hdr.sdrLevel != nil, !send(kept) else { return }
        queue.asyncAfter(deadline: .now() + wait) { [weak self] in self?.hold(kept, wait: 2 * wait) }
    }

    private func send(_ light: VrLight) -> Bool {
        guard let level = hdr.level(light) else { return false }
        do {
            try headset.setBrightness(level)
            sent = true
            levelLog.info("vr panel level \(level) for \(light) light")
            return true
        } catch {
            levelLog.warning("set vr panel level \(level): \(error)")
            return false
        }
    }
}

private let levelLog = ClientLog(category: "vr")

/// Which light a refresh is drawn for, and when the panel changes between the two: pictures of the
/// other light come, black shows, the level is sent, the level has settled, they show.
struct VrLightSwitch {
    enum Step: Equatable {
        /// Draw the frame and the room in this light's codes.
        case show(VrLight)
        /// Draw nothing, and have the headset set to `ask`.
        case black(ask: VrLight?)
    }

    private enum Phase: Equatable {
        case lit
        /// Black is on its way to the panel, its first refresh due at `since`; it was shown at
        /// `shown`. `drawn` refreshes of it so far.
        case dark(since: CFTimeInterval, shown: CFTimeInterval?, drawn: Int)
        case asked
        case settling(until: CFTimeInterval)
    }

    /// Black that no refresh confirms counts as shown after this many: a display that reports no
    /// presents must not stay black. Refreshes and not time, because a display that hangs takes none:
    /// the layer has two drawables, so a third refresh waits for the first to leave the panel.
    static let unconfirmed = 9

    let settleS: Double
    /// The light the panel is set to, or on its way to.
    private(set) var light = VrLight.sdr
    private var phase: Phase
    /// Set once the headset refused a level: the panel stays in this light for the whole stream.
    private var kept: VrLight?

    /// Starts in SDR light. `taken`: when the headset took its level, which shows `settleS` later.
    /// Nil where no level can be sent: every picture is drawn for SDR light.
    init(settleS: Double, taken: CFTimeInterval?) {
        self.settleS = settleS
        phase = taken.map { .settling(until: $0 + settleS) } ?? .lit
        if taken == nil { kept = .sdr }
    }

    /// The light to convert a picture for.
    func light(pq: Bool) -> VrLight { kept ?? (pq ? .hdr : .sdr) }

    /// One refresh, encoded at `now` and shown at `target`. `frame` is the light of the frame it
    /// would draw, nil when it would draw the room alone.
    mutating func refresh(_ frame: VrLight?, now: CFTimeInterval, target: CFTimeInterval,
                          period: CFTimeInterval) -> Step {
        let next = frame ?? light
        // A frame converted just before the headset refused its light.
        if let kept, next != kept { return .black(ask: nil) }
        switch phase {
        case .lit where next != light:
            // Half a refresh early, for a display that shows it a little before it is due. A black
            // before that belongs to a change given up, with a picture after it.
            phase = .dark(since: target - period / 2, shown: nil, drawn: 1)
        case .dark where next == light:
            phase = .lit
        case .dark(let since, let shown, let drawn):
            // The refresh before the black is lit until one period after the black was shown.
            if shown.map({ now >= $0 + period }) ?? (drawn >= Self.unconfirmed) { return ask(next) }
            phase = .dark(since: since, shown: shown, drawn: drawn + 1)
        case .settling where next != light:
            return ask(next)
        case .settling(let until) where target >= until:
            phase = .lit
        case .lit, .asked, .settling:
            break
        }
        return phase == .lit ? .show(light) : .black(ask: nil)
    }

    /// A refresh drawn black was shown at `time`.
    mutating func blackShown(at time: CFTimeInterval) {
        if case .dark(let since, nil, let drawn) = phase, time >= since {
            phase = .dark(since: since, shown: time, drawn: drawn)
        }
    }

    /// The headset answered the last `ask` at `now`. A level it did not take leaves the panel in
    /// the light before, for good.
    mutating func answered(_ taken: Bool, at now: CFTimeInterval) {
        guard phase == .asked else { return }
        if !taken {
            light = light == .hdr ? .sdr : .hdr
            kept = light
        }
        phase = .settling(until: now + settleS)
    }

    private mutating func ask(_ next: VrLight) -> Step {
        (light, phase) = (next, .asked)
        return .black(ask: next)
    }
}
#endif
