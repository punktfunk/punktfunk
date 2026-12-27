// Which Sense controller holds each hand, and which ones wait for it. `SenseControllers` and the
// PS VR2 recorder's bridge (`tools/psvr2-recorder`) both decide with it.

#if os(macOS)
import Foundation

private let handsLog = ClientLog(category: "vr")

/// The first controller of a hand holds it. Another one of that hand waits, and takes the hand when
/// the first leaves, or when the first falls silent and arrived earlier: macOS may not say that a
/// controller went. A device that comes back is a new one. Every call comes from `queue`, and so
/// does every callback.
final class SenseHands {
    /// A held controller without a report for this long gives way to another one of its hand. The
    /// core counts a hand this silent as lost (`SILENT_NS` in `pf-psvr2`).
    static let silentS = 0.5
    /// A refused open is tried again after each of these waits, since the app that has the
    /// controller may quit. After the last one it is tried whenever a controller comes or goes.
    static let openWaitsS = [0.5, 2, 5, 15, 30]

    private let queue: DispatchQueue
    private let openWaitsS: [Double]
    private let silentS: Double
    /// Opens a controller for its hand. False when macOS refuses.
    private let take: (SenseDevice) -> Bool
    /// When the controller that holds a hand last reported, or was opened, on `CLOCK_UPTIME_RAW`.
    private let heardNs: (SenseHand) -> Int64
    /// Gives up a held controller that left or was replaced. Called once for each.
    private let release: (SenseDevice) -> Void
    /// Tells the bus that a replaced controller is gone: a removal of it that still comes is no news.
    private let forget: (SenseDevice) -> Void
    private var held: [SenseHand: SenseDevice] = [:]
    /// Connected and not open: the hand has another one, or macOS refused.
    private var spare: [SenseDevice] = []
    /// Each device's place in the order of arrival. Only a later one displaces a silent holder: an
    /// earlier spare may be a device that went without a removal.
    private var arrival: [ObjectIdentifier: Int] = [:]
    private var arrivals = 0
    /// Counts the calls of `openSpares`; only the newest one's wait goes on.
    private var attempt = 0
    private var watching = false

    init(queue: DispatchQueue, openWaitsS: [Double] = SenseHands.openWaitsS,
         silentS: Double = SenseHands.silentS, take: @escaping (SenseDevice) -> Bool,
         heardNs: @escaping (SenseHand) -> Int64, release: @escaping (SenseDevice) -> Void,
         forget: @escaping (SenseDevice) -> Void) {
        (self.queue, self.openWaitsS, self.silentS) = (queue, openWaitsS, silentS)
        (self.take, self.heardNs, self.release, self.forget) = (take, heardNs, release, forget)
    }

    func found(_ device: SenseDevice) {
        if held[device.hand] != nil {
            handsLog.info("sense controller waits hand=\(device.hand): another one is in use")
        }
        arrivals += 1
        arrival[ObjectIdentifier(device)] = arrivals
        spare.append(device)
        openSpares(waits: openWaitsS[...])
    }

    func left(_ device: SenseDevice) {
        spare.removeAll { $0 === device }
        arrival[ObjectIdentifier(device)] = nil
        if held[device.hand] === device {
            handsLog.info("sense controller disconnected hand=\(device.hand)")
            give(up: device)
        }
        openSpares(waits: openWaitsS[...])
    }

    /// Forgets every controller and stops every wait. The caller closes the ones it holds.
    func clear() {
        attempt += 1
        (held, spare, arrival) = ([:], [], [:])
    }

    /// Takes the hands that are free, and while macOS refuses one, tries again after each of `waits`.
    /// The log names a hand that is still free after the last one.
    private func openSpares(waits: ArraySlice<Double>) {
        attempt += 1
        seat()
        let refused = Set(spare.map(\.hand)).filter { held[$0] == nil }
        guard !refused.isEmpty else { return }
        guard let wait = waits.first else {
            for hand in refused {
                handsLog.warning(
                    "sense controller stays closed hand=\(hand) tries=\(openWaitsS.count + 1): macOS refused each")
            }
            return
        }
        let attempt = attempt
        queue.asyncAfter(deadline: .now() + wait) { [weak self] in
            guard let self, self.attempt == attempt else { return }
            openSpares(waits: waits.dropFirst())
        }
    }

    /// Opens the newest spare of each hand that is free, or whose controller is silent and older
    /// than the spare: a device whose removal never came is older than the one that replaced it.
    /// True when a silent controller gave its hand up.
    @discardableResult
    private func seat() -> Bool {
        let silentNs = Int64(silentS * 1e9)
        var freed = false
        for device in spare.reversed() {
            if let old = held[device.hand], later(device, than: old),
               Int64(Psvr2Device.now()) - heardNs(device.hand) >= silentNs {
                handsLog.info("sense controller silent hand=\(device.hand): another one takes the hand")
                give(up: old)
                forget(old)
                arrival[ObjectIdentifier(old)] = nil
                freed = true
            }
            if held[device.hand] == nil, take(device) {
                held[device.hand] = device
                spare.removeAll { $0 === device }
            }
        }
        watch()
        return freed
    }

    private func give(up device: SenseDevice) {
        held[device.hand] = nil
        release(device)
    }

    private func later(_ device: SenseDevice, than old: SenseDevice) -> Bool {
        (arrival[ObjectIdentifier(device)] ?? 0) > (arrival[ObjectIdentifier(old)] ?? 0)
    }

    /// While a spare that arrived after its hand's holder waits, looks again once the holder can be
    /// silent. A spare that macOS refuses once the holder is given up gets the open waits.
    private func watch() {
        let waits = spare.contains { device in held[device.hand].map { later(device, than: $0) } ?? false }
        guard !watching, waits else { return }
        watching = true
        queue.asyncAfter(deadline: .now() + silentS) { [weak self] in
            guard let self else { return }
            watching = false
            if seat() { openSpares(waits: openWaitsS[...]) }
        }
    }
}
#endif
