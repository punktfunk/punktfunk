// IOKit HID transport for a Steam Controller 2 over USB: wired (`28DE:1302`) or through the
// Puck dongle (`1304`/`1305`). Same surface as `Sc2BleLink` (`start` / `stop` / `writeRaw`), so
// `Sc2Capture` holds either. macOS only: the iOS 27.1, tvOS 27.0 and visionOS 27.0 SDKs ship no
// IOKit HID headers.
//
// The match is the DEVICE usage pair FF00:01 (`Sc2Device.usagePageVendor`/`usageController`).
// Each controller interface is one `IOHIDDevice` with all its collections (the lizard mouse and
// keyboard too, so opening can need Input Monitoring); the pair selects the four Puck slots and
// never the management interface (FF00:02), which must stay closed.
//
// Every matched collection opens as its own source, keyed by IOKit registry entry id: a Puck does
// not say which slot a pad bonded to, and host writes must reach the pad that claimed them.
//
// The firmware re-enables lizard mode after a few seconds of silence, so `disableLizard` and
// `normalizeJoysticks` repeat every ~3 s. The client never enables the gyro itself; Steam's
// forwarded write does.
//
// A 2015 Steam Controller (`Sc1Device`, `1102`/`1142`) matches the same usage pair. Its reports
// carry no id and go up verbatim; its lizard mode goes off once per bond cycle, never on the
// keep-alive, whose settings reset would undo Steam's every 3 s.

#if os(macOS)

import Foundation
import IOKit
import IOKit.hid

private let log = ClientLog(category: "gamepad")

final class Sc2UsbLink {
    /// The queue every IOKit callback and every mutation below runs on — owned by `Sc2Capture`,
    /// USER_INTERACTIVE for the same reason the BLE link's is (a stalled consumer drops reports).
    private let queue: DispatchQueue
    /// One incoming report from one source (the collection's registry entry id), id-first — on
    /// `queue`. IOKit passes the id out of band; `handle` prepends it when the buffer lacks it.
    /// The wire contract is id-first on every transport.
    private let onReport: (UInt64, [UInt8]) -> Void
    /// One opened collection went away (pad unplugged; fires once per collection when the
    /// dongle is pulled) — on `queue`.
    private let onSourceClosed: (UInt64) -> Void
    /// macOS refused an open for want of Input Monitoring, once per refusal round — on `queue`.
    /// The pad still plays through GameController, and its lizard keys type beside it.
    private let onRefused: () -> Void

    // All state below is touched ONLY on `queue`.
    private var watch: HidWatch?
    /// Every opened controller collection, by IOKit registry entry id. The Puck contributes up
    /// to four; a wired pad exactly one.
    private var open: [UInt64: HidDevice] = [:]
    /// Matched devices whose open failed with not-permitted — the Input Monitoring grant was
    /// missing. Held (as the MANAGER's objects, never opened) so a later `start()` can retry
    /// them once the user flips the grant in System Settings: the manager fires its matching
    /// callback once per device, so without this the pads stay dead until an app relaunch.
    private var denied: [UInt64: IOHIDDevice] = [:]
    private var keepAlive: DispatchSourceTimer?
    private var started = false
    /// Report ids seen so far — one line each, for remote diagnosis of what the pad emits.
    private var seenIds: Set<UInt8> = []
    /// Whether the unknown-source write drop logged yet (once per link life — the drop is
    /// expected only for a source that just unplugged, and a persistent one is invisible
    /// otherwise).
    private var loggedNoTarget = false
    /// 2015 pads whose lizard mode went off this bond cycle; a dongle's disconnect edge re-arms
    /// one. On `queue`.
    private var lizardOffSent: Set<UInt64> = []

    /// The sources that belong to a Puck dongle or a 2015 pad; written on `queue`, read from any
    /// thread, hence the dedicated lock (the capture reads both at claim time).
    private let dongleLock = NSLock()
    private var dongleSources: Set<UInt64> = []
    private var classicSources: Set<UInt64> = []

    /// Re-adopt every device the Input Monitoring gate refused, once the grant is present.
    /// On `queue`.
    private func retryDenied() {
        guard !denied.isEmpty,
              IOHIDCheckAccess(kIOHIDRequestTypeListenEvent) == kIOHIDAccessTypeGranted
        else { return }
        let retry = denied
        denied.removeAll()
        log.info("SC2 USB: Input Monitoring granted — retrying \(retry.count, privacy: .public) denied open(s)")
        for (_, device) in retry { adopt(device) }
    }

    /// Whether `source` is a Puck-dongle collection rather than a directly-attached pad. Read
    /// by `Sc2Capture` to pick the declared wire kind and to decide whether wireless-status
    /// reports are authoritative — a WIRED pad emits them too, truthfully reporting "no radio
    /// link". Safe from any thread.
    func isDongle(source: UInt64) -> Bool {
        dongleLock.lock()
        defer { dongleLock.unlock() }
        return dongleSources.contains(source)
    }

    /// Whether `source` is a 2015 Steam Controller. Safe from any thread.
    func isClassic(source: UInt64) -> Bool {
        dongleLock.lock()
        defer { dongleLock.unlock() }
        return classicSources.contains(source)
    }

    /// The Triton's longest input report is the 54-byte 0x42 state; 64 is the HID report bound the
    /// ABI already clamps to (`PUNKTFUNK_HID_REPORT_MAX`).
    private static let reportBufSize = 64

    init(
        queue: DispatchQueue,
        onReport: @escaping (UInt64, [UInt8]) -> Void,
        onSourceClosed: @escaping (UInt64) -> Void,
        onRefused: @escaping () -> Void
    ) {
        self.queue = queue
        self.onReport = onReport
        self.onSourceClosed = onSourceClosed
        self.onRefused = onRefused
    }

    /// Whether any SC2 controller collection is attached right now — the cheap pre-flight
    /// `Sc2Capture` uses to pick USB over BLE. Opens nothing, so it cannot prompt or disturb a
    /// device another app holds. Safe from any thread.
    static func attached() -> Bool {
        let mgr = IOHIDManagerCreate(kCFAllocatorDefault, IOOptionBits(kIOHIDOptionsTypeNone))
        IOHIDManagerSetDeviceMatchingMultiple(mgr, matchingCriteria() as CFArray)
        let devices = IOHIDManagerCopyDevices(mgr) as? Set<IOHIDDevice> ?? []
        return !devices.isEmpty
    }

    /// An SC2 is attached and Input Monitoring lets this app open it. Safe from any thread.
    static func canOpenAttached() -> Bool {
        attached() && IOHIDCheckAccess(kIOHIDRequestTypeListenEvent) == kIOHIDAccessTypeGranted
    }

    /// One match dictionary per USB product id, each pinned to the controller collection's usage
    /// pair. ⚠ The DEVICE-usage-pair keys, not the primary-usage ones: on macOS 27 each controller
    /// interface is ONE `IOHIDDevice` carrying ALL its collections (`01:02 01:01 01:06 ff00:01`)
    /// with PRIMARY usage `0001:0002`, so a primary-usage match finds nothing. `ff00:01` selects
    /// the four controller slots and excludes the Puck's management interface (`ff00:02`).
    private static func matchingCriteria() -> [[String: Int]] {
        (Sc2Device.usbPIDs + Sc1Device.usbPIDs).map { pid in
            [
                kIOHIDVendorIDKey: Sc2Device.vidValve,
                kIOHIDProductIDKey: pid,
                kIOHIDDeviceUsagePageKey: Sc2Device.usagePageVendor,
                kIOHIDDeviceUsageKey: Sc2Device.usageController,
            ]
        }
    }

    /// Begin acquisition. Idempotent; safe from any thread. A pad plugged in later simply joins.
    /// On a running link it retries the opens that Input Monitoring refused, which is how returning
    /// from System Settings recovers the pads without a relaunch (`Sc2Capture` calls it each time
    /// the app becomes active).
    func start() {
        queue.async { [self] in
            guard watch == nil else {
                retryDenied()
                return
            }
            started = true
            // The interface carries the lizard keyboard, so opening it needs Input Monitoring.
            // Ask before the first open, or `IOHIDDeviceOpen` fails not-permitted with no prompt.
            // An unbundled binary (`swift run`) gets no prompt: grant it in System Settings.
            if IOHIDCheckAccess(kIOHIDRequestTypeListenEvent) != kIOHIDAccessTypeGranted {
                let granted = IOHIDRequestAccess(kIOHIDRequestTypeListenEvent)
                log.info(
                    "SC2 USB: Input Monitoring requested (granted=\(granted, privacy: .public))")
            }
            watch = HidWatch(
                for: Self.matchingCriteria(), on: queue,
                found: { [weak self] in self?.adopt($0) }, left: { [weak self] in self?.drop($0) })
        }
    }

    /// Close every collection and end the watch. Idempotent; safe from any thread. Does not fire
    /// `onSourceClosed` — the caller is the one tearing down.
    ///
    /// Lizard mode goes back on first: without it the pad stays in Steam-Input HID until the
    /// firmware watchdog fires, driving neither keyboard nor mouse for those seconds.
    func stop() {
        queue.async { [self] in
            started = false
            // Keep-alive first, so no disable can land after the restore; the restore before the
            // closes, so it reaches a collection that is still open.
            stopKeepAlive()
            sendFeature([Sc2Device.enableLizard])
            for (id, dev) in open where isClassic(source: id) {
                for frame in Sc1Device.lizardOn { _ = setClassic(dev, kIOHIDReportTypeFeature, frame) }
            }
            for dev in open.values { dev.close() }
            open.removeAll()
            denied.removeAll()
            dongleLock.lock()
            dongleSources.removeAll()
            classicSources.removeAll()
            dongleLock.unlock()
            seenIds.removeAll()
            loggedNoTarget = false
            lizardOffSent.removeAll()
            watch?.cancel()
            watch = nil
        }
    }

    /// Replay one raw host report on the physical pad behind `source`. `kind` is the C ABI's
    /// `PUNKTFUNK_HID_RAW_OUTPUT` (0) / `PUNKTFUNK_HID_RAW_FEATURE` (1); `frame` is id-first,
    /// exactly as Steam wrote it. Safe from any thread.
    ///
    /// Unlike the BLE link there is no per-report characteristic to resolve and NO trimming:
    /// `IOHIDDeviceSetReport` takes the frame as the device's own HID stack expects it, which is
    /// precisely what the host already sent. (`Sc2Device.strippedOutputLen` exists to undo the
    /// GATT transport's id-stripping; USB has no such transform to undo.)
    func writeRaw(source: UInt64, kind: UInt8, frame: [UInt8]) {
        queue.async { [self] in
            guard let id = frame.first else { return }
            guard let dev = open[source] else {
                // Expected only in the unplug window — the capture routed by a wire slot the
                // source claimed, so a miss means the collection just went away. Say so once:
                // if this fires steadily, host writes are being thrown away.
                if !loggedNoTarget {
                    loggedNoTarget = true
                    log.info("SC2 USB: host write for a gone source — dropped")
                }
                return
            }
            let type: IOHIDReportType = kind == 1 ? kIOHIDReportTypeFeature : kIOHIDReportTypeOutput
            let rc = isClassic(source: source)
                ? setClassic(dev, type, frame)
                : dev.send(type, id: id, frame)
            if rc != kIOReturnSuccess {
                // Not fatal and deliberately not retried: rumble is re-sent by Steam every
                // 25–40 ms and settings every ~3 s, so the next frame self-heals. Worth a line —
                // a persistently failing write is invisible otherwise.
                log.error(
                    "SC2 USB: SetReport id 0x\(String(id, radix: 16), privacy: .public) failed (\(HidDevice.hex(rc), privacy: .public))"
                )
            }
        }
    }

    // MARK: - Device lifecycle (queue)

    /// Open one newly matched controller collection and start its reports.
    private func adopt(_ matched: IOHIDDevice) {
        guard started else { return }
        guard let id = HidDevice.registryID(matched) else {
            log.error("SC2 USB: matched collection has no registry id — dropping it")
            return
        }
        guard open[id] == nil else { return }
        guard let dev = HidDevice(matched) else {
            log.error("SC2 USB: no device from the matched service")
            return
        }
        let rc = dev.open()
        guard rc == kIOReturnSuccess else {
            // Not-permitted = no Input Monitoring grant this binary matches. Park the device for
            // `retryDenied` (the watch names it only once) and tell the player once.
            let hint = rc == kIOReturnNotPermitted ? " — not permitted (Input Monitoring)" : ""
            if rc == kIOReturnNotPermitted {
                if denied.isEmpty { onRefused() }
                denied[id] = matched
            }
            log.error(
                "SC2 USB: open failed (\(HidDevice.hex(rc), privacy: .public))\(hint, privacy: .public)"
            )
            return
        }
        let pid = (IOHIDDeviceGetProperty(dev.device, kIOHIDProductIDKey as CFString) as? Int) ?? 0
        open[id] = dev
        let classic = Sc1Device.usbPIDs.contains(pid)
        dongleLock.lock()
        if Sc2Device.isDongle(pid: pid) || pid == Sc1Device.pidDongle { dongleSources.insert(id) }
        if classic { classicSources.insert(id) }
        dongleLock.unlock()
        dev.start(on: queue, longest: Self.reportBufSize) { [weak self] _, reportID, report, len in
            self?.handle(source: id, reportID: reportID, report: report, len: len)
        }
        log.info(
            "SC2 USB: opened \(isDongle(source: id) ? "dongle" : "wired", privacy: .public) collection 0x\(String(format: "%04x", pid), privacy: .public) (\(self.open.count, privacy: .public) open)"
        )
        if !classic { startKeepAlive() }
    }

    /// A collection went away: retire it and tell the capture, so ONE pad of several unplugging
    /// releases exactly its own wire slot — a Puck losing one slot is not a dongle unplug.
    private func drop(_ matched: IOHIDDevice) {
        guard let id = HidDevice.registryID(matched) else { return }
        denied.removeValue(forKey: id)
        lizardOffSent.remove(id)
        guard let dev = open.removeValue(forKey: id) else { return }
        dev.close()
        dongleLock.lock()
        dongleSources.remove(id)
        classicSources.remove(id)
        dongleLock.unlock()
        onSourceClosed(id)
        guard open.isEmpty else { return }
        stopKeepAlive()
        seenIds.removeAll()
        loggedNoTarget = false
        log.info("SC2 USB: last collection removed — link idle")
    }

    /// One input report from IOKit. The id arrives out of band (`reportID`); a buffer that does
    /// not already start with it gets it prepended, because the punktfunk wire — and
    /// `Sc2Device.parseState`, and core's gate — are id-first on every transport.
    private func handle(
        source: UInt64, reportID: UInt32, report: UnsafeMutablePointer<UInt8>, len: CFIndex
    ) {
        // A report under way can still arrive for a closed collection. Acting on it resurrects the
        // source downstream and claims a wire slot nothing will ever release.
        guard len > 0, open[source] != nil else { return }
        if isClassic(source: source) {
            handleClassic(source: source, Array(UnsafeBufferPointer(start: report, count: min(Int(len), Self.reportBufSize))))
            return
        }
        let id = UInt8(truncatingIfNeeded: reportID)
        if seenIds.insert(id).inserted {
            log.info(
                "SC2 USB: report id=0x\(String(id, radix: 16), privacy: .public) seen (len=\(len, privacy: .public))"
            )
        }
        // The callback buffer arrives id-first (0x45 at len 46, the id-included size), so it
        // goes out verbatim. The prepend is for a platform that delivers it stripped.
        var framed: [UInt8]
        if report[0] == id {
            let n = min(Int(len), Self.reportBufSize)
            framed = [UInt8](repeating: 0, count: n)
            for i in 0..<n { framed[i] = report[i] }
        } else {
            framed = [UInt8](repeating: 0, count: min(Int(len), Self.reportBufSize - 1) + 1)
            framed[0] = id
            for i in 1..<framed.count { framed[i] = report[i - 1] }
        }
        onReport(source, framed)
    }

    /// One 2015 pad's report, unnumbered and forwarded as it came. Its first report of a bond cycle
    /// turns lizard mode off; a dongle's disconnect edge re-arms that for the next pad.
    private func handleClassic(source: UInt64, _ report: [UInt8]) {
        if Sc1Device.isWirelessDisconnect(report) {
            lizardOffSent.remove(source)
        } else if lizardOffSent.insert(source).inserted, let dev = open[source] {
            for frame in Sc1Device.lizardOff { _ = setClassic(dev, kIOHIDReportTypeFeature, frame) }
        }
        if report.count >= 3, seenIds.insert(report[2]).inserted {
            log.info("SC2 USB: 2015 frame type=0x\(String(report[2], radix: 16), privacy: .public) seen (len=\(report.count, privacy: .public))")
        }
        onReport(source, report)
    }

    /// One id-0 frame to a 2015 pad: IOKit takes it without the id, as 64 bytes. Its dongle
    /// refuses a write while the radio is busy, so retry for 25 ms, as SDL does.
    private func setClassic(_ dev: HidDevice, _ type: IOHIDReportType, _ frame: [UInt8]) -> IOReturn {
        var payload = Array(frame.dropFirst().prefix(64))
        payload += [UInt8](repeating: 0, count: 64 - payload.count)
        var rc = kIOReturnError
        for _ in 0..<50 {
            rc = dev.send(type, id: 0, payload)
            if rc == kIOReturnSuccess { break }
            usleep(500)
        }
        return rc
    }

    /// `exchange` for a 2015 pad: it answers unnumbered, so the id 0 the host expects goes in front.
    private func classicExchange(_ dev: HidDevice, _ request: [UInt8]) -> [UInt8]? {
        guard request.count >= 2,
              setClassic(dev, kIOHIDReportTypeFeature, request) == kIOReturnSuccess
        else { return nil }
        for _ in 0..<10 {
            usleep(20_000)
            if let reply = dev.feature(0), reply.count > 1, reply[0] == request[1] { return [0] + reply }
        }
        return nil
    }

    /// `source`'s identity for the host: its USB serial, its replies to core's feature queries,
    /// and on a Puck its slot (interface 2–5), so the host seats pads of one Puck together. A Puck
    /// stalls each GET until its pad answers over the radio (~40 ms), so each is retried for up
    /// to a second. On `queue`, which it blocks for the reads.
    func identity(source: UInt64) -> PunktfunkConnection.PadIdentity? {
        guard let dev = open[source] else { return nil }
        let serial = (IOHIDDeviceGetProperty(dev.device, kIOHIDSerialNumberKey as CFString) as? String) ?? ""
        // The host mirrors every 2015 pad as wired, so it has no slot.
        let classic = isClassic(source: source)
        let puck = !classic && isDongle(source: source)
        let requests = classic
            ? PunktfunkConnection.sc1IdentityRequests()
            : PunktfunkConnection.sc2IdentityRequests(puck: puck)
        let replies = requests.compactMap { request in
            (classic ? classicExchange(dev, request) : exchange(dev, request))
                .map { PunktfunkConnection.PadIdentity.Reply(request: request, reply: $0) }
        }
        let slot = puck ? UInt8(clamping: min(max((Self.interfaceNumber(dev.device) ?? 2) - 2, 0), 3)) : 0
        log.info("SC2 USB: identity \(serial, privacy: .public) slot \(slot), \(replies.count, privacy: .public)/\(requests.count, privacy: .public) replies")
        return .init(serial: serial, replies: replies, slot: slot)
    }

    /// The USB interface `device` is: `bInterfaceNumber` on its nearest IOKit ancestor.
    private static func interfaceNumber(_ device: IOHIDDevice) -> Int? {
        let service = IOHIDDeviceGetService(device)
        guard service != MACH_PORT_NULL else { return nil }
        let value = IORegistryEntrySearchCFProperty(
            service, kIOServicePlane, "bInterfaceNumber" as CFString, kCFAllocatorDefault,
            IOOptionBits(kIORegistryIterateRecursively | kIORegistryIterateParents))
        return (value as? NSNumber)?.intValue
    }

    /// SET one feature query, then GET until the reply echoes its command. Id-first both ways.
    private func exchange(_ dev: HidDevice, _ request: [UInt8]) -> [UInt8]? {
        guard request.count >= 2 else { return nil }
        let id = request[0]
        let frame = request + [UInt8](repeating: 0, count: max(0, 64 - request.count))
        guard dev.send(kIOHIDReportTypeFeature, id: id, frame) == kIOReturnSuccess else { return nil }
        for _ in 0..<50 {
            usleep(20_000)
            if let reply = dev.feature(id), reply.count > 1, reply[1] == request[1] { return reply }
        }
        return nil
    }

    // MARK: - Lizard keep-alive

    /// Re-send the initialization features on SDL's cadence, and once immediately: without it the
    /// firmware watchdog restores lizard mode a few seconds in, and the pad reverts to driving
    /// the desktop cursor instead of streaming controller reports.
    private func startKeepAlive() {
        guard keepAlive == nil else { return }
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now(), repeating: Sc2Device.lizardRefreshSeconds)
        timer.setEventHandler { [weak self] in self?.sendInitFeatures() }
        keepAlive = timer
        timer.resume()
    }

    private func stopKeepAlive() {
        keepAlive?.cancel()
        keepAlive = nil
    }

    /// Both initialization features, to EVERY open collection — before the first report there is
    /// no known target, and on a Puck the bonded slot is exactly what we are trying to discover.
    private func sendInitFeatures() {
        sendFeature([Sc2Device.disableLizard, Sc2Device.normalizeJoysticks])
    }

    /// Write id-first feature frames to every open collection, in order. The write is synchronous,
    /// so a frame sent here has landed before the next line runs.
    private func sendFeature(_ frames: [[UInt8]]) {
        for (id, dev) in open where !isClassic(source: id) {
            for frame in frames { _ = dev.send(kIOHIDReportTypeFeature, id: frame[0], frame) }
        }
    }
}

#endif
