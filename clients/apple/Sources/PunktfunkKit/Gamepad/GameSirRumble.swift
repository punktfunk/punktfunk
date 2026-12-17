// GameSir G8+ MFi rumble on iOS, over GameSir's ExternalAccessory protocol.
//
// The pad is a plain MFi controller: GameController gives it no haptics engine, and its motors
// listen only on the iAP2 protocol `com.xiaoji.M2boot`. iOS opens that protocol only for an app
// whose Info.plist lists it, and App Review refuses the key unless GameSir registers the app with
// Apple. Only the sideload .ipa lists it (`tools/sideload-ipa.sh`). In every other build this pad
// stays on the CoreHaptics path, which has no engine for it.

import Foundation
import GameController

/// Which controller is a G8+ MFi, and its motor report. Free of ExternalAccessory so the macOS
/// test run covers it.
enum GameSirG8 {
    static let accessoryProtocol = "com.xiaoji.M2boot"
    static let manufacturer = "GameSir"
    static let model = "G8+ MFi"

    /// A controller with this GameController name is a G8+ MFi, and `declared` (the app's
    /// `UISupportedExternalAccessoryProtocols`) lets this build reach its motors.
    static func matches(vendorName: String?, declared: [String]) -> Bool {
        guard declared.contains(accessoryProtocol), let name = vendorName else { return false }
        return ["GameSir", "G8+", "MFi"].allSatisfy {
            name.range(of: $0, options: .caseInsensitive) != nil
        }
    }

    /// The motor report. `low` is the left, heavy motor and `high` the right one, each 0...255.
    static func report(low: UInt8, high: UInt8) -> [UInt8] {
        [0x04, low, 0x01, high, 0x01, 0x00, 0x00, 0x00, 0x00]
    }
}

#if os(iOS)
import ExternalAccessory
import UIKit

private let log = ClientLog(category: "gamepad")

/// Writes motor reports to a connected G8+ MFi. The session's streams are scheduled on the main
/// run loop, so every stream call runs on the main thread; `rumble` and `close` hop there.
///
/// A lost report heals itself: the renderer rewrites a nonzero level every `keepaliveSeconds`,
/// and the pad ends a rumble that is not rewritten. A session that ends (the app went to the
/// background, the pad was unplugged) reopens on the next report.
final class GameSirRumble: NSObject, ReportRumblePad, StreamDelegate {
    /// 0.12 s puts a rewrite on every third 50 ms renderer tick, 150 ms apart.
    let keepaliveSeconds: TimeInterval = 0.12
    let backendNote = "GameSir accessory"

    private var session: EASession?
    /// The unwritten tail of a report the output stream took only part of.
    private var started: ArraySlice<UInt8> = []
    /// The newest whole report, written once `started` is out.
    private var next: [UInt8]?
    private var loggedMissing = false

    /// A pad for `c`, or nil when `c` is not a G8+ MFi or this build does not declare its protocol.
    static func open(for c: GCController?) -> GameSirRumble? {
        let declared =
            Bundle.main.object(forInfoDictionaryKey: "UISupportedExternalAccessoryProtocols")
            as? [String] ?? []
        return GameSirG8.matches(vendorName: c?.vendorName, declared: declared)
            ? GameSirRumble() : nil
    }

    /// Always true: the write happens later on the main thread, and a failed one heals as above.
    func rumble(low: UInt8, high: UInt8) -> Bool {
        let report = GameSirG8.report(low: low, high: high)
        DispatchQueue.main.async {
            self.next = report
            self.flush()
        }
        return true
    }

    func close() {
        DispatchQueue.main.async {
            guard self.session != nil else { return }
            self.next = GameSirG8.report(low: 0, high: 0)
            self.flush()
            self.endSession()
        }
    }

    private func flush() {
        guard let out = output() else { return }
        while out.hasSpaceAvailable {
            if started.isEmpty {
                guard let report = next else { return }
                started = report[...]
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
            guard let pad = accessory(),
                let s = EASession(accessory: pad, forProtocol: GameSirG8.accessoryProtocol)
            else {
                if !loggedMissing {
                    loggedMissing = true
                    log.info("rumble: no GameSir G8+ MFi accessory session")
                }
                return nil
            }
            for case let stream? in [s.inputStream, s.outputStream] as [Stream?] {
                stream.delegate = self
                stream.schedule(in: .main, forMode: .common)
                stream.open()
            }
            session = s
            log.info("rumble: GameSir G8+ MFi accessory session open")
        }
        return session?.outputStream
    }

    private func accessory() -> EAAccessory? {
        EAAccessoryManager.shared().connectedAccessories.first {
            $0.protocolStrings.contains(GameSirG8.accessoryProtocol)
                && $0.manufacturer.caseInsensitiveCompare(GameSirG8.manufacturer) == .orderedSame
                && $0.modelNumber.caseInsensitiveCompare(GameSirG8.model) == .orderedSame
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
            log.info("rumble: GameSir G8+ MFi accessory session ended")
            endSession()
        default:
            break
        }
    }
}
#endif
