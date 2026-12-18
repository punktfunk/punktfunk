// Waits out the reconfiguration that engaging the voice processor causes on the microphone.
// The decision is `MicChannelWait`, tested without a device; this file is its HAL listener.

#if os(macOS)
import CoreAudio
import Foundation
import os

private let log = ClientLog(category: "audio")

/// Watches the default input's channel count from before the voice processor engages until the
/// engine may start. Create it before `setVoiceProcessingEnabled(true)`: the switch can land while
/// the engine is still being built.
final class MicChannelWatch {
    private let input: AudioDeviceID?
    private let initialChannels: Int
    private let policy: MicChannelWait
    private let queue = DispatchQueue(label: "io.unom.punktfunk.audio.mic-channels")
    private var listener: AudioObjectPropertyListenerBlock?
    private let condition = NSCondition()
    /// The channel count last seen, and when the last change callback ran (`systemUptime`).
    /// Guarded by `condition`.
    private var channels: Int
    private var changedAt: TimeInterval?

    init(input: AudioDeviceID?) {
        self.input = input
        initialChannels = input.map(AudioDevices.inputChannels(of:)) ?? 0
        channels = initialChannels
        policy = MicChannelWait(builtIn: input.map(AudioDevices.isBuiltIn) ?? false)
        guard let input else { return }
        let block: AudioObjectPropertyListenerBlock = { [weak self] _, _ in self?.noteChange() }
        var address = Self.address()
        if AudioObjectAddPropertyListenerBlock(input, &address, queue, block) == noErr {
            listener = block
        }
    }

    deinit {
        guard let input, let listener else { return }
        var address = Self.address()
        AudioObjectRemovePropertyListenerBlock(input, &address, queue, listener)
    }

    /// Every callback counts, also one that reads the count it saw last: the callback reads the
    /// count when it runs, so a 3 → 1 → 3 flap can read 3 both times.
    private func noteChange() {
        guard let input else { return }
        let count = AudioDevices.inputChannels(of: input)
        condition.lock()
        defer { condition.unlock() }
        channels = count
        changedAt = ProcessInfo.processInfo.systemUptime
        condition.broadcast()
    }

    /// Block until the engine may start, or `isStopped` turns true. Never on the main thread.
    func wait(isStopped: () -> Bool) {
        let began = ProcessInfo.processInfo.systemUptime
        condition.lock()
        while !isStopped(), let remaining = policy.remaining(
            now: ProcessInfo.processInfo.systemUptime, began: began, changedAt: changedAt,
            channels: channels) {
            // Short slices: nothing signals the condition when the session stops.
            _ = condition.wait(until: Date().addingTimeInterval(min(remaining, 0.05)))
        }
        let (changed, channels) = (changedAt != nil, self.channels)
        condition.unlock()
        let waited = Int((ProcessInfo.processInfo.systemUptime - began) * 1000)
        log.info("""
            voice processor: mic \(self.initialChannels) → \(channels) ch, \
            switched=\(changed), waited \(waited) ms
            """)
    }

    private static func address() -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyStreamConfiguration,
            mScope: kAudioObjectPropertyScopeInput,
            mElement: kAudioObjectPropertyElementMain)
    }
}
#endif
