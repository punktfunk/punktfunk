// A VR stream's trackers in a file, for looking at a play test afterwards: what the headset and the
// two Sense controllers sent, the light commands the controllers got, where the app showed the
// hands, and the log's lines about them. Made only when the environment has `PUNKTFUNK_VR_RECORD=1`.
//
// The file stays on this Mac until the player deletes it: nothing sends it. It holds how the player
// moves and how tall they are, but nothing of their eyes, no button, stick, trigger or touch of a
// controller, no picture, no sound and no host's name. It has no vibration either, since SteamVR's
// pointer vibrates on the keys of its keyboard. So it shows how long macOS took for the light
// commands alone. The headset's motion report goes in whole, and with it the headset's own function
// button.
//
// `write` copies a record into memory and returns. One queue alone touches the file, so a disk that
// stalls holds up nobody: past `mostWaiting` records are dropped and counted. The format is
// `pf_psvr2::recording`'s, and `psvr2-recorder --replay` reads it.

#if os(macOS)
import Foundation
import os
import PunktfunkCore

private let recordingLog = ClientLog(category: "vr")

final class VrRecording: @unchecked Sendable {
    /// The ids of `pf_psvr2::recording::Stream` that the app writes.
    enum Stream: UInt8 {
        case note = 0, motion = 1, pose = 2, lights = 6, cameraCalibration = 7
        case leftIn = 9, rightIn = 10, leftOut = 11, rightOut = 12, shown = 14
    }

    /// Bytes that may wait for the disk, about 27 s of play.
    static let mostWaiting = 64_000_000
    /// A chunk goes to the file at this size, or a second after its first record.
    static let chunkBytes = 1_000_000
    /// The recording neither starts nor goes on with less room than this on the disk.
    static let leastFree: Int64 = 20_000_000_000

    private struct State {
        /// False once the recording ended or stopped: nothing more is taken.
        var live = true
        /// The headset or a controller sent something. Notes alone make no file.
        var begun = false
        var chunk: [UInt8] = []
        /// Full chunks for the file, the oldest first.
        var full: [[UInt8]] = []
        /// A block that empties this state is on its way, within a second.
        var timed = false
        /// Bytes of records that are not in the file yet.
        var waiting = 0
        /// Records that found no room, and how many of them a note in the file tells of.
        var dropped = 0
        var noted = 0
    }

    private struct LowDisk: Error {}

    let folder: URL
    private let unixNs: UInt64
    private let startNs: Int64
    private let now: @Sendable () -> Int64
    private let freeBytes: @Sendable () -> Int64
    private let freeEvery: Int
    private let queue: DispatchQueue
    private let state = OSAllocatedUnfairLock(initialState: State())
    /// The light settings each controller got last, to tell a new command from a repeated one.
    private let lights = OSAllocatedUnfairLock<[SenseHand: ArraySlice<UInt8>]>(initialState: [:])
    // The file, touched on `queue` alone: its length, and the length at which the room is looked at
    // again.
    private var file: FileHandle?
    private var name = ""
    private var length = 0
    private var nextLook = 0

    /// Nil unless the developer's switch asks for a recording.
    static func asked(
        _ environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> VrRecording? {
        guard environment["PUNKTFUNK_VR_RECORD"] == "1",
              let support = FileManager.default.urls(
                for: .applicationSupportDirectory, in: .userDomainMask).first
        else { return nil }
        let made = VrRecording(folder: support.appendingPathComponent("vr/recordings", isDirectory: true))
        made.listen()
        return made
    }

    /// The clock's start stands in the first note: the reports to a controller carry its time.
    /// `freeBytes` is asked at the start and every `freeEvery` bytes. Tests give their own of each.
    init(folder: URL, unixNs: UInt64 = UInt64(Date().timeIntervalSince1970 * 1e9),
         now: @escaping @Sendable () -> Int64 = { Int64(Psvr2Device.now()) },
         freeBytes: (@Sendable () -> Int64)? = nil, freeEvery: Int = 100_000_000,
         queue: DispatchQueue = DispatchQueue(label: "io.unom.punktfunk.vr-recording", qos: .utility)) {
        (self.folder, self.unixNs, self.now, self.queue) = (folder, unixNs, now, queue)
        (startNs, self.freeEvery) = (now(), freeEvery)
        self.freeBytes = freeBytes ?? { Self.freeOnDisk() }
        note("uptime_ns=\(startNs)", at: startNs)
    }

    /// The room on the volume of the app's container, 0 when macOS does not say.
    static func freeOnDisk() -> Int64 {
        let disk = try? FileManager.default.attributesOfFileSystem(forPath: NSHomeDirectory())
        return (disk?[.systemFreeSize] as? NSNumber)?.int64Value ?? 0
    }

    // MARK: What is recorded. Any thread but a real-time one; each call copies and returns

    /// One record as it came at `ns`.
    func write(_ stream: Stream, _ bytes: UnsafeRawBufferPointer, at ns: Int64) {
        let isLate = state.withLockUnchecked { s -> Bool in
            guard s.live else { return false }
            guard s.waiting + 13 + bytes.count <= Self.mostWaiting else {
                s.dropped += 1
                return s.dropped == 1
            }
            if s.chunk.isEmpty { s.chunk.reserveCapacity(Self.chunkBytes + 65_536) }
            let before = s.chunk.count
            if s.noted < s.dropped {
                // The hole has its place in the file, also when the last note never gets there.
                s.noted = s.dropped
                Self.frame("dropped=\(s.dropped)", sinceStart(ns), into: &s.chunk)
            }
            Self.frame(stream, bytes, sinceStart(ns), into: &s.chunk)
            s.waiting += s.chunk.count - before
            s.begun = s.begun || stream != .note
            guard s.begun else { return false }
            if s.chunk.count >= Self.chunkBytes {
                s.full.append(s.chunk)
                s.chunk = []
                queue.async { [self] in store() }
            } else if !s.timed {
                s.timed = true
                queue.asyncAfter(deadline: .now() + 1) { [self] in store() }
            }
            return false
        }
        // Off the caller's thread: a log line takes longer than a copy.
        if isLate {
            DispatchQueue.global(qos: .utility).async { recordingLog.warning("vr recording can't keep up") }
        }
    }

    /// A controller's report, the core having taken it or not. One it refused is written without
    /// its bytes: nothing tells which of them are buttons.
    func input(_ hand: SenseHand, _ report: UnsafeRawBufferPointer, took: Bool, at ns: Int64) {
        (took ? Self.blanked(report) : []).withUnsafeBytes {
            write(hand == .left ? .leftIn : .rightIn, $0, at: ns)
        }
    }

    /// The two halves of a controller's calibration.
    func calibration(_ hand: SenseHand, _ halves: [[UInt8]]) {
        for half in halves {
            half.withUnsafeBytes { write(hand == .left ? .leftIn : .rightIn, $0, at: now()) }
        }
    }

    /// A report that macOS just took for a controller, if it brings a new light command: that and
    /// the time the report was made. The core also sends one for each vibration, so any other
    /// report leaves no record. Nor does the number of this one, which counts them, or its checksum,
    /// which covers them.
    func sent(_ report: [UInt8], to hand: SenseHand) {
        // Over Bluetooth the light's settings are at 22 to 36: phase, number, pulse and the rest.
        // Before the first command the pulse is 0.
        guard report.count == 78, report[24] != 0 else { return }
        let light = report[22..<37]
        guard lights.withLock({ $0.updateValue(light, forKey: hand) }) != light else { return }
        var kept = [UInt8](repeating: 0, count: report.count)
        kept[0] = report[0]
        kept.replaceSubrange(18..<37, with: report[18..<37])
        kept.withUnsafeBytes { write(hand == .left ? .leftOut : .rightOut, $0, at: now()) }
    }

    /// Where the app says the hands are at `ns`, and not whether the state has a gaze.
    func shown(_ state: PunktfunkVrState, for ns: Int64) {
        let present = state.present & ~UInt8(PUNKTFUNK_VR_STATE_EYES)
        let answer = (sinceStart(ns), UInt64(present), state.left_hand, state.right_hand)
        withUnsafeBytes(of: answer) { write(.shown, $0, at: now()) }
    }

    /// Has the client's log give its lines here, until the next recording does.
    func listen() { ClientLog.tap.withLock { $0 = { [weak self] in self?.heard($0, $1) } } }

    func heard(_ category: String, _ line: String) {
        if let text = Self.kept(category, line) { note(text, at: now()) }
    }

    private func note(_ text: String, at ns: Int64) {
        Array(text.utf8).withUnsafeBytes { write(.note, $0, at: ns) }
    }

    private func sinceStart(_ ns: Int64) -> UInt64 { UInt64(max(0, ns - startNs)) }

    /// `u8` stream, `u64` ns since the start, `u32` length, then the bytes, all little-endian.
    private static func frame(
        _ stream: Stream, _ bytes: UnsafeRawBufferPointer, _ ns: UInt64, into out: inout [UInt8]
    ) {
        out.append(stream.rawValue)
        withUnsafeBytes(of: ns.littleEndian) { out.append(contentsOf: $0) }
        withUnsafeBytes(of: UInt32(bytes.count).littleEndian) { out.append(contentsOf: $0) }
        out.append(contentsOf: bytes)
    }

    private static func frame(_ note: String, _ ns: UInt64, into out: inout [UInt8]) {
        Array(note.utf8).withUnsafeBytes { frame(.note, $0, ns, into: &out) }
    }

    // MARK: What stays out of the file

    /// An input report with nothing its player pressed or touched: what somebody types in VR could be
    /// read from that and the hands' movement. The stick rests, and only the bytes known to be motion,
    /// clocks, sequence, battery and plug are kept. The four bytes after the plug are not: by
    /// Monado's account they repeat the time of the newest report that the controller got, so of
    /// each vibration. No byte at all of a report of another form.
    static func blanked(_ report: UnsafeRawBufferPointer) -> [UInt8] {
        // Where the part begins that Bluetooth and the cable have in common.
        let common = switch (report.first, report.count) {
        case (0x31, 78): 2
        case (0x01, 64): 1
        default: 0
        }
        guard common > 0 else { return [] }
        var out = [UInt8](repeating: 0, count: report.count)
        for part in [0..<1, common + 11..<common + 31, common + 41..<common + 43, common + 47..<common + 51] {
            for i in part { out[i] = report[i] }
        }
        (out[common], out[common + 1]) = (128, 128)
        if common == 2 {
            let crc = DualSenseHID.crc32(seed: 0xA1, out[..<74])
            withUnsafeBytes(of: crc.littleEndian) { out.replaceSubrange(74..., with: $0) }
        }
        return out
    }

    /// A log line as the file keeps it, nil for one it does not: only the lines about VR, none about
    /// the player's gaze, and none of a host's name or address. The error of a connect can hold them,
    /// and so can the sentence with which a host ends a stream.
    static func kept(_ category: String, _ line: String) -> String? {
        guard category == "vr" || category == "core.pf_psvr2", !line.hasPrefix("connect for vr:"),
              !line.contains("vr gaze")
        else { return nil }
        guard line.hasPrefix("vr stream ended reason=") else { return line }
        return String(line.prefix { $0 != "(" })
    }

    // MARK: The file, on `queue`

    /// Takes nothing more, and has the queue write what waits and close the file. The queue keeps the
    /// recording until then, so nobody waits for the disk.
    func end() {
        state.withLock { $0.live = false }
        queue.async { [self] in
            store()
            finish("end")
        }
    }

    private func store() {
        let chunks = state.withLock { s -> [[UInt8]] in
            s.timed = false
            guard s.begun else { return [] }
            defer { (s.full, s.chunk) = ([], []) }
            return s.full + [s.chunk]
        }
        do {
            for chunk in chunks where !chunk.isEmpty {
                let file = try file ?? start()
                if length >= nextLook {
                    guard freeBytes() >= Self.leastFree else { throw LowDisk() }
                    nextLook = length + freeEvery
                }
                try file.write(contentsOf: chunk)
                length += chunk.count
                state.withLock { $0.waiting -= chunk.count }
            }
        } catch {
            let ns = error as NSError
            let reason = error is LowDisk ? "low_disk" : "write:\(ns.domain):\(ns.code)"
            if file == nil {
                recordingLog.warning("vr recording not started reason=\(reason) free_gb=\(freeBytes() / 1_000_000_000)")
            }
            finish(reason)
        }
    }

    private func start() throws -> FileHandle {
        let free = freeBytes()
        guard free >= Self.leastFree else { throw LowDisk() }
        var folder = folder
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try folder.setResourceValues(values)
        let date = Date(timeIntervalSince1970: Double(unixNs) / 1e9)
        name = "play-\(Date.ISO8601FormatStyle(dateSeparator: .omitted, timeSeparator: .omitted).format(date)).rec"
        let url = folder.appendingPathComponent(name)
        var head = Data("HALLREC\0".utf8)
        withUnsafeBytes(of: UInt32(1).littleEndian) { head.append(contentsOf: $0) }
        withUnsafeBytes(of: unixNs.littleEndian) { head.append(contentsOf: $0) }
        try head.write(to: url, options: .withoutOverwriting)
        let made = try FileHandle(forWritingTo: url)
        try made.seekToEnd()
        (file, length, nextLook) = (made, head.count, head.count + freeEvery)
        recordingLog.info("vr recording started file=\(name) free_gb=\(free / 1_000_000_000)")
        return made
    }

    /// Closes the file, if there is one, after a last note that says why, and how many records found
    /// no room before that.
    private func finish(_ reason: String) {
        // What still waits is freed after the lock is let go.
        let (dropped, _) = state.withLock { s -> (Int, [[UInt8]]) in
            defer { (s.live, s.full, s.chunk) = (false, [], []) }
            return (s.dropped, s.full + [s.chunk])
        }
        guard let file else { return }
        self.file = nil
        let text = "dropped=\(dropped) reason=\(reason)"
        var last: [UInt8] = []
        Self.frame("vr recording ended \(text)", sinceStart(now()), into: &last)
        // A write that failed can have left a part of its chunk.
        try? file.truncate(atOffset: UInt64(length))
        try? file.write(contentsOf: last)
        try? file.close()
        recordingLog.info("vr recording ended file=\(name) mb=\(length / 1_000_000) \(text)")
    }
}
#endif
