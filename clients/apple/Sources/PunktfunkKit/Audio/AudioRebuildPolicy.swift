// The policy decisions of the device-change recovery, where a unit test can reach them without
// a mic or a session: voice processing that failed on an input device is not retried on it, a
// voice-processing engine waits for the mic to settle before it starts, and rebuilds that keep
// retriggering each other back off. The wiring lives in `SessionAudio` and `MicChannelWatch`.

#if os(macOS)
import CoreAudio
#endif
import Foundation

#if os(macOS)
/// Should a rebuild try the combined (voice-processing) topology again?
///
/// A VPIO failure — a start that throws, or an engine that keeps stopping itself after it
/// started — is a property of the INPUT DEVICE, not of the moment: retrying on the same device
/// fails the same way, and the attempt is not free — engaging and abandoning the voice processor
/// churns the HAL hard enough to stop the healthy fallback engines. So a failure latches until
/// the default input actually changes; a new device earns exactly one fresh attempt (it may well
/// support VPIO), and its own failure latches again.
struct CombinedTopologyGate {
    private var failed = false
    /// The default input device the failure was observed on — nil is a real value here ("failed
    /// with no resolvable input device"), which is why `failed` is tracked separately.
    private var failedInput: AudioDeviceID?

    /// Is the stopped combined engine a rebuild is replacing a failure? Only when it stopped on
    /// the default devices it started on (`devicesMoved` false) and has had a second chance: it
    /// died on a retry (`attempt > 0`), or within `RebuildBackoff.chainWindow` of the rebuild that
    /// started it (`chain > 0`). A stop that follows a device switch is the hardware moving, and
    /// the first stop after a fresh start earns one rebuild.
    static func stoppedEngineFailed(
        stopped: Bool, devicesMoved: Bool, attempt: Int, chain: Int
    ) -> Bool {
        stopped && !devicesMoved && (attempt > 0 || chain > 0)
    }

    /// The combined topology failed with `input` as the default input device.
    mutating func noteFailure(input: AudioDeviceID?) {
        failed = true
        failedInput = input
    }

    /// True when the combined topology is worth attempting with `input` as the default input
    /// device. A device change clears the latch — the answer is about the CURRENT hardware, and
    /// coming back to a device that failed before earns a fresh attempt too (the failure may have
    /// been the mid-transition kind, and one attempt per device change cannot loop).
    mutating func shouldTry(input: AudioDeviceID?) -> Bool {
        guard failed else { return true }
        guard input == failedInput else {
            failed = false
            failedInput = nil
            return true
        }
        return false
    }
}

/// How long a voice-processing engine waits between its build and its start.
///
/// Engaging the voice processor switches a built-in mic from its one processed channel to the raw
/// microphones, some time after the call returns. An engine already running when that lands stops
/// itself. The HAL reports the new channel count before the engine has finished reconfiguring, so a
/// start needs the switch and then a quiet stretch.
struct MicChannelWait {
    /// The longest wait for a switch to appear. It takes 0.1–0.65 s after the engine is prepared.
    static let appear: TimeInterval = 1
    /// From the switch to a safe start. The engine reconfigures within 0.25 s of it.
    static let quiet: TimeInterval = 0.3

    let builtIn: Bool

    /// Seconds left to wait at `now`, or nil when the engine may start. `began` is when the wait
    /// began, `changedAt` when the mic last reported a change, which may be earlier, and `channels`
    /// the count it reported. A built-in mic on one channel has its switch to the raw microphones
    /// still to come. Any other mic starts at once unless it reported a change. No wait outlasts
    /// `appear + quiet`, however often the mic keeps changing.
    func remaining(
        now: TimeInterval, began: TimeInterval, changedAt: TimeInterval?, channels: Int
    ) -> TimeInterval? {
        var deadline: TimeInterval
        if builtIn, channels == 1 {
            deadline = max(began, changedAt ?? began) + Self.appear
        } else if let changedAt {
            deadline = changedAt + Self.quiet
        } else {
            return nil
        }
        deadline = min(deadline, began + Self.appear + Self.quiet)
        return deadline > now ? deadline - now : nil
    }
}
#endif

/// The delay before the next engine rebuild — the base debounce/floor behaviour, plus an
/// escalating floor when rebuilds CHAIN (each one retriggered by its predecessor's own fallout).
///
/// One device switch produces one rebuild: its trigger burst is coalesced upstream, so the next
/// trigger normally arrives minutes later and gets the base floor. A trigger that arrives hard on
/// the heels of the last rebuild, again and again, is a rebuild answering itself — and since the
/// recovery cannot always identify its own echo, the backstop is to keep answering but at a
/// doubling floor, so an unforeseen feedback shape costs one audio blip per `floorCap` instead
/// of a metronome. A quiet stretch resets the ladder to full responsiveness.
struct RebuildBackoff {
    /// Let the burst of triggers from one switch land before rebuilding.
    static let debounce: TimeInterval = 0.15
    /// Floor between two rebuilds.
    static let floor: TimeInterval = 0.5
    /// The escalated floor's cap: looping recoveries settle at one attempt per this interval.
    static let floorCap: TimeInterval = 30
    /// A trigger this long after the last rebuild is unrelated to it — the chain resets.
    static let chainWindow: TimeInterval = 10

    /// Consecutive rebuilds whose trigger arrived within `chainWindow` of the previous rebuild.
    private(set) var chain = 0
    private var lastRebuildAt: TimeInterval = -.infinity

    /// The delay to schedule the next rebuild with, for a trigger arriving at `now`
    /// (`systemUptime`). Mutates the chain accounting: call once per SCHEDULED rebuild, not per
    /// coalesced trigger.
    mutating func delay(now: TimeInterval) -> TimeInterval {
        let since = now - lastRebuildAt
        chain = since < Self.chainWindow ? chain + 1 : 0
        let floor = min(Self.floor * pow(2, Double(min(chain, 6))), Self.floorCap)
        return max(Self.debounce, floor - since)
    }

    /// The rebuild actually ran at `now` — the reference the next trigger's `delay` measures from.
    mutating func noteRebuild(at now: TimeInterval) {
        lastRebuildAt = now
    }
}
