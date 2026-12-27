// Rumble on iOS for pads whose motors listen on an ExternalAccessory protocol: a GameSir G8+ MFi
// and a Razer Kishi.
//
// Such a pad is a plain MFi controller: GameController gives it no haptics engine, and its motors
// listen only on the maker's iAP2 protocol. iOS opens a protocol only for an app whose Info.plist
// lists it, and App Review refuses the key unless the maker registers the app with Apple. Only
// the sideload .ipa lists the protocols (`tools/sideload-ipa.sh`). In every other build these
// pads stay on the CoreHaptics path, which has no engine for them.

import Foundation
import GameController

/// A pad whose motors listen on an ExternalAccessory protocol: which controller it is, and its
/// motor report. Free of ExternalAccessory so the macOS test run covers it.
protocol AccessoryPad {
    static var accessoryProtocol: String { get }
    /// The accessory's manufacturer, and a part of its model number.
    static var manufacturer: String { get }
    static var model: String { get }
    /// The pad's GameController name holds every one of these.
    static var nameParts: [String] { get }
    /// The motor report. `low` is the left, heavy motor and `high` the right one, each 0...255.
    /// `count` is the number of reports written before this one.
    static func report(low: UInt8, high: UInt8, count: UInt8) -> [UInt8]
}

extension AccessoryPad {
    /// A controller with this GameController name is this pad, and `declared` (the app's
    /// `UISupportedExternalAccessoryProtocols`) lets this build reach its motors.
    static func matches(vendorName: String?, declared: [String]) -> Bool {
        guard declared.contains(accessoryProtocol), let name = vendorName else { return false }
        return nameParts.allSatisfy { name.range(of: $0, options: .caseInsensitive) != nil }
    }

    /// The backend's name in the debug test panel and the log.
    static var note: String { manufacturer + " accessory" }
}

enum GameSirG8: AccessoryPad {
    static let accessoryProtocol = "com.xiaoji.M2boot"
    static let manufacturer = "GameSir"
    static let model = "G8+ MFi"
    static let nameParts = ["GameSir", "G8+", "MFi"]

    static func report(low: UInt8, high: UInt8, count: UInt8) -> [UInt8] {
        [0x04, low, 0x01, high, 0x01, 0x00, 0x00, 0x00, 0x00]
    }
}

/// A Razer Kishi's two-motor command. The pad holds a level until the next report.
enum RazerKishi: AccessoryPad {
    static let accessoryProtocol = "com.razer.kishicontrollerv2"
    static let manufacturer = "Razer"
    static let model = "RZ06"
    static let nameParts = ["Razer", "Kishi"]

    /// 75 bytes: an 8-byte header with a running number, a 65-byte block that carries the two
    /// levels one bit into its third byte, the XOR of bytes 2...72, and a zero.
    static func report(low: UInt8, high: UInt8, count: UInt8) -> [UInt8] {
        var frame: [UInt8] = [0, 0x18 &+ count, 0, 75, 0, 65, 0x16, 0x0E]
        frame += [1, 0, low >> 7, low << 1 | high >> 7, high << 1]
        frame += [UInt8](repeating: 0, count: 60)
        return frame + [frame.dropFirst(2).reduce(0, ^), 0]
    }
}

#if os(iOS)
import ExternalAccessory
import UIKit

private let log = ClientLog(category: "gamepad")

/// Writes motor reports to a connected accessory pad. The session's streams are scheduled on the
/// main run loop, so every stream call runs on the main thread; `rumble` and `close` hop there.
///
/// A lost report heals itself: the renderer rewrites a nonzero level every `keepaliveSeconds`.
/// A session that ends (the app went to the background, the pad was unplugged) reopens on the
/// next report. A pad that holds its level gets a stop before the app leaves the foreground.
final class AccessoryRumble: NSObject, ReportRumblePad, StreamDelegate {
    /// 0.12 s puts a rewrite on every third 50 ms renderer tick, 150 ms apart.
    let keepaliveSeconds: TimeInterval = 0.12
    var backendNote: String { pad.note }

    private let pad: any AccessoryPad.Type
    private var session: EASession?
    /// The unwritten tail of a report the output stream took only part of.
    private var started: ArraySlice<UInt8> = []
    /// The newest levels, written as one whole report once `started` is out.
    private var next: (low: UInt8, high: UInt8)?
    private var written: UInt8 = 0
    private var loggedMissing = false
    private var resign: NSObjectProtocol?

    /// A link for `c`, or nil when `pad(for:)` has none.
    static func open(for c: GCController?) -> AccessoryRumble? {
        pad(for: c).map(AccessoryRumble.init)
    }

    /// Which accessory pad `c` is; nil when it is none or this build does not declare its
    /// protocol.
    static func pad(for c: GCController?) -> (any AccessoryPad.Type)? {
        let declared =
            Bundle.main.object(forInfoDictionaryKey: "UISupportedExternalAccessoryProtocols")
            as? [String] ?? []
        let pads: [any AccessoryPad.Type] = [GameSirG8.self, RazerKishi.self]
        return pads.first { $0.matches(vendorName: c?.vendorName, declared: declared) }
    }

    private init(_ pad: any AccessoryPad.Type) {
        self.pad = pad
        super.init()
        resign = NotificationCenter.default.addObserver(
            forName: UIApplication.willResignActiveNotification, object: nil, queue: .main
        ) { [weak self] _ in self?.stop() }
    }

    deinit {
        if let resign { NotificationCenter.default.removeObserver(resign) }
    }

    /// Always true: the write happens later on the main thread, and a failed one heals as above.
    func rumble(low: UInt8, high: UInt8) -> Bool {
        DispatchQueue.main.async {
            self.next = (low, high)
            self.flush()
        }
        return true
    }

    func close() {
        DispatchQueue.main.async {
            self.stop()
            // The stop needs time to leave the stream: closing at once can drop it.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { self.endSession() }
        }
    }

    /// Writes a stop to an open session. Main thread.
    private func stop() {
        guard session != nil else { return }
        next = (0, 0)
        flush()
    }

    private func flush() {
        guard let out = output() else { return }
        while out.hasSpaceAvailable {
            if started.isEmpty {
                guard let levels = next else { return }
                started = pad.report(low: levels.low, high: levels.high, count: written)[...]
                written &+= 1
                next = nil
            }
            let n = started.withUnsafeBufferPointer { out.write($0.baseAddress!, maxLength: $0.count) }
            // A failed write is followed by the stream's error event, which ends the session.
            guard n > 0 else { return }
            started = started.dropFirst(n)
        }
    }

    /// The session's output stream, opening a session when there is none and the app is active.
    private func output() -> OutputStream? {
        if session == nil {
            guard UIApplication.shared.applicationState == .active else { return nil }
            guard let found = accessory(),
                let s = EASession(accessory: found, forProtocol: pad.accessoryProtocol)
            else {
                if !loggedMissing {
                    loggedMissing = true
                    log.info("rumble: no \(pad.note) session")
                }
                return nil
            }
            for case let stream? in [s.inputStream, s.outputStream] as [Stream?] {
                stream.delegate = self
                stream.schedule(in: .main, forMode: .common)
                stream.open()
            }
            session = s
            log.info("rumble: \(pad.note) session open")
        }
        return session?.outputStream
    }

    private func accessory() -> EAAccessory? {
        EAAccessoryManager.shared().connectedAccessories.first {
            $0.protocolStrings.contains(pad.accessoryProtocol)
                && $0.manufacturer.caseInsensitiveCompare(pad.manufacturer) == .orderedSame
                && $0.modelNumber.range(of: pad.model, options: .caseInsensitive) != nil
        }
    }

    private func endSession() {
        guard let s = session else { return }
        for case let stream? in [s.inputStream, s.outputStream] as [Stream?] {
            stream.delegate = nil
            stream.close()
            stream.remove(from: .main, forMode: .common)
        }
        session = nil
        started = []
        next = nil
    }

    func stream(_ stream: Stream, handle event: Stream.Event) {
        switch event {
        case .hasBytesAvailable:
            // The replies carry nothing this app uses. Reading them keeps the input buffer empty.
            guard let input = stream as? InputStream else { return }
            var buf = [UInt8](repeating: 0, count: 64)
            while input.hasBytesAvailable, input.read(&buf, maxLength: buf.count) > 0 {}
        case .hasSpaceAvailable:
            flush()
        case .errorOccurred, .endEncountered:
            log.info("rumble: \(pad.note) session ended")
            endSession()
        default:
            break
        }
    }
}
#endif
