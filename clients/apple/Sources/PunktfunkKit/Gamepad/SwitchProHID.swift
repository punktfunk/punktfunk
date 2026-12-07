// A Switch Pro Controller's rumble reports from the host, for a client whose own pad is a Pro.
// The host forwards each `0x10` report a game writes to its virtual Pro as a `.hidRaw`. Written
// to the pad as is, both bands of each side play at the game's own frequencies. `SwitchRumble`
// takes the report out of the event and times the writes; on macOS `SwitchProHID` writes them.

import Foundation
#if os(macOS)
import IOKit
import IOKit.hid
import os
#endif

/// The report check and the write pacing, pure so they test without a pad (pf-client-core's
/// `switch_rumble`).
enum SwitchRumble {
    /// Both sides at rest.
    static let neutral: [UInt8] = [0x10, 0, 0, 0x01, 0x40, 0x40, 0, 0x01, 0x40, 0x40]

    /// SDL writes an effect at once. A pad written faster than this can drop off Bluetooth.
    static let gap: Duration = .milliseconds(30)
    /// The pad stops a rumble that is not written again within 50 ms.
    static let refresh: Duration = .milliseconds(40)
    /// SDL repeats a held rumble about every 50 ms, so a host quiet this long has stopped, or its
    /// stop report was lost.
    static let hold: Duration = .milliseconds(150)
    /// The first report waits this long after the level players stop, so it does not land back
    /// to back with their last write.
    static let settle: Duration = .milliseconds(90)
    /// The pacer's tick while it has work: a refresh lands at most this late, inside the pad's
    /// 50 ms timeout.
    static let tickMs = 10

    /// The rumble report in a `.hidRaw` output report's bytes, if they are one: id `0x10`, the
    /// packet number, 4 bytes per side.
    static func report(_ data: [UInt8]) -> [UInt8]? {
        data.count == 10 && data[0] == 0x10 ? data : nil
    }

    /// One side's high-band amplitude step, 0...100: byte 1's top 7 bits.
    private static func highStep(_ r: [UInt8], side i: Int) -> UInt8 { (r[i + 1] & 0xFE) / 2 }

    /// One side's low-band amplitude step, 0...100: byte 3 above `0x40`, doubled, plus byte 2's
    /// top bit.
    private static func lowStep(_ r: [UInt8], side i: Int) -> UInt8 {
        let above = Int(r[i + 3]) - 0x40
        return UInt8(min(max(above, 0) * 2, 255)) | (r[i + 2] >> 7)
    }

    /// No band of either side moves a motor.
    static func silent(_ r: [UInt8]) -> Bool {
        [2, 6].allSatisfy { highStep(r, side: $0) == 0 && lowStep(r, side: $0) == 0 }
    }

    /// The host's Switch rumble reports for one pad, paced for the pad: writes at least `gap`
    /// apart, the newest report wins, a playing report is written again every `refresh`, and
    /// `hold` after the host's last report the pad goes silent.
    struct Pacer {
        typealias Instant = ContinuousClock.Instant

        /// The newest report not yet written.
        private var pending: [UInt8]?
        /// The last report written, and when.
        private var written: (report: [UInt8], at: Instant)?
        /// When the host's last report arrived.
        private var heard: Instant?
        /// No write before this: the writer the motors were taken from may still have writes in
        /// flight until then.
        private let notBefore: Instant?

        init(notBefore: Instant? = nil) { self.notBefore = notBefore }

        /// Queue a report from the host.
        mutating func take(_ report: [UInt8], now: Instant) {
            pending = report
            heard = now
        }

        /// The report to write now, if any.
        mutating func due(_ now: Instant) -> [UInt8]? {
            if let notBefore, now < notBefore { return nil }
            let since = written.map { now - $0.at }
            if let since, since < gap { return nil }
            let quiet = heard.map { now - $0 >= hold } ?? false
            let next: [UInt8]
            if let report = pending {
                next = report
            } else if let last = written?.report, !silent(last), quiet {
                next = neutral
            } else if let last = written?.report, !silent(last), let since, since >= refresh {
                next = last
            } else {
                return nil
            }
            pending = nil
            written = (next, now)
            return next
        }

        /// The last written report moves a motor.
        var playing: Bool { written.map { !silent($0.report) } ?? false }

        /// A later `due` can still return a report, so a timer must keep calling it.
        var busy: Bool { pending != nil || playing }

        /// How long to wait before writing a stop for a pad that is playing, so the stop keeps the
        /// gap; nil when the pad is silent.
        func stopWait(_ now: Instant) -> Duration? {
            guard let written, !silent(written.report) else { return nil }
            return max(written.at + gap - now, .zero)
        }
    }
}

#if os(macOS)
private let log = ClientLog(category: "gamepad")

/// Opens one connected Switch Pro Controller and writes the host's rumble reports to it over raw
/// HID, non-seized beside GameController, as `DualSenseHID` does for a DualSense. The device is
/// picked by location id the same way.
final class SwitchProHID {
    private let manager = IOHIDManagerCreate(kCFAllocatorDefault, IOOptionBits(kIOHIDOptionsTypeNone))
    private var device: IOHIDDevice?
    private var bluetooth = false
    private var closed = false
    /// The packet number, 0...15, one per write.
    private var seq: UInt8 = 0

    private static var matching: CFDictionary {
        [kIOHIDVendorIDKey: 0x057E, kIOHIDProductIDKey: 0x2009] as CFDictionary
    }

    deinit { close() }

    /// Every connected Switch Pro Controller, by location id.
    static func attachedLocationIDs() -> [UInt32] {
        DualSenseHID.attachedLocationIDs(matching: [matching])
    }

    /// Open the Switch Pro at `preferred`, else the one with the lowest location id. False when
    /// none opens: the caller keeps level rumble.
    func open(preferringLocationID preferred: UInt32?) -> Bool {
        IOHIDManagerSetDeviceMatching(manager, Self.matching)
        guard IOHIDManagerOpen(manager, IOOptionBits(kIOHIDOptionsTypeNone)) == kIOReturnSuccess,
              let devices = IOHIDManagerCopyDevices(manager) as? Set<IOHIDDevice>,
              let dev = DualSenseHID.pick(devices, preferring: preferred)
        else {
            log.info("rumble: Switch Pro HID device did not open — keeping level rumble")
            return false
        }
        device = dev
        let opened = DualSenseHID.locationID(of: dev)
        if let preferred, opened != preferred {
            // With two Pros attached this renderer drives the other player's pad.
            log.error(
                "rumble: wanted Switch Pro at location \(preferred, privacy: .public) but opened \(opened.map(String.init) ?? "unknown", privacy: .public)"
            )
        }
        let transport = IOHIDDeviceGetProperty(dev, kIOHIDTransportKey as CFString) as? String
        bluetooth = transport?.lowercased().contains("bluetooth") ?? false
        log.info(
            "rumble: Switch Pro plays the host's rumble reports (transport=\(self.bluetooth ? "Bluetooth" : "USB", privacy: .public))")
        return true
    }

    /// Write one host rumble report. False when the device refused it.
    func write(_ report: [UInt8]) -> Bool {
        guard let dev = device else { return false }
        let packet = Self.packet(report, seq: seq, bluetooth: bluetooth)
        seq = (seq + 1) & 0x0F
        let rc = packet.withUnsafeBufferPointer { buf in
            IOHIDDeviceSetReport(dev, kIOHIDReportTypeOutput, 0x10, buf.baseAddress!, buf.count)
        }
        if rc != kIOReturnSuccess {
            log.error(
                "rumble: Switch Pro refused a rumble report (0x\(String(format: "%08x", rc), privacy: .public))")
            return false
        }
        return true
    }

    func close() {
        guard !closed else { return }
        closed = true
        device = nil
        IOHIDManagerClose(manager, IOOptionBits(kIOHIDOptionsTypeNone))
    }

    /// The output report SDL's `WritePacket` sends: id `0x10`, the packet number, the report's
    /// 8 rumble bytes, zero-padded to 49 bytes on Bluetooth and 64 on USB.
    static func packet(_ report: [UInt8], seq: UInt8, bluetooth: Bool) -> [UInt8] {
        var p = [UInt8](repeating: 0, count: bluetooth ? 49 : 64)
        p[0] = 0x10
        p[1] = seq & 0x0F
        p.replaceSubrange(2..<10, with: report[2..<10])
        return p
    }
}
#endif
