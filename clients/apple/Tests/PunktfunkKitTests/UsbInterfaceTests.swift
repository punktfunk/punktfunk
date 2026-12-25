// UsbInterface without a headset: its calls land in a function table of this file. What macOS does with
// them only `Psvr2DeviceTests.testHardwareReadsTheHeadset` can tell.

#if os(macOS)

import IOKit
import IOKit.usb.IOUSBLib
import XCTest
@testable import PunktfunkKit

final class UsbInterfaceTests: XCTestCase {
    private let queue = DispatchQueue(label: "psvr2")

    private func claim(_ library: FakeUsbLibrary, _ stream: Psvr2Device.Stream = .motion) throws -> UsbInterface {
        try queue.sync { try UsbInterface(library.object, stream, queue: queue) }
    }

    /// The motion stream alone needs another alternate setting. The fake has no seizing open, no reset
    /// and no re-enumeration to call: any other function than those here is nil, and ends the test.
    func testAnInterfaceIsClaimedWithThePlainOpen() throws {
        let motion = FakeUsbLibrary(endpoints: [0x88])
        _ = try claim(motion)
        XCTAssertEqual(motion.calls.prefix(3), ["open", "alternate 1", "port"])
        let pose = FakeUsbLibrary(endpoints: [0x83])
        _ = try claim(pose, .pose)
        XCTAssertEqual(pose.calls.prefix(2), ["open", "port"])
    }

    /// Another holder keeps the interface, and the player may try again. Nothing more is asked of an
    /// interface that did not open.
    func testAHeldInterfaceIsBusyAndAnyOtherRefusalIsNot() {
        for (status, error) in [(kIOReturnExclusiveAccess, Psvr2Error.busy), (kIOReturnNotPermitted, .refused),
                                (kIOReturnError, .refused)] {
            let library = FakeUsbLibrary(endpoints: [0x88])
            library.answers["open"] = status
            XCTAssertThrowsError(try claim(library)) { XCTAssertEqual($0 as? Psvr2Error, error) }
            queue.sync {}
            XCTAssertEqual(library.calls, ["open", "release"])
        }
    }

    /// An OUT endpoint has the same number as an IN endpoint, and the order is the headset's.
    func testTheEndpointIsFoundByNumberAndDirection() throws {
        let library = FakeUsbLibrary(endpoints: [0x81, 0x08, 0x88, 0x89])
        let interface = try claim(library)
        try queue.sync { try interface.read(into: NSMutableData(length: 8)!) { _, _ in } }
        XCTAssertEqual(library.calls.last, "read 3")
        library.finish(queue)
    }

    func testAnInterfaceWithoutTheEndpointIsGivenBack() {
        for endpoints: [UInt8] in [[], [0x08, 0x81]] {
            let library = FakeUsbLibrary(endpoints: endpoints)
            XCTAssertThrowsError(try claim(library)) { XCTAssertEqual(Psvr2Error.status($0), kIOReturnNotFound) }
            queue.sync {}
            XCTAssertEqual(library.calls, ["open", "alternate 1", "close", "release"], "the control pipe is not aborted")
        }
    }

    func testAnInterfaceWithoutAPortIsGivenBack() {
        let library = FakeUsbLibrary(endpoints: [0x88])
        library.answers["port"] = kIOReturnNoResources
        XCTAssertThrowsError(try claim(library)) { XCTAssertEqual(Psvr2Error.status($0), kIOReturnNoResources) }
        queue.sync {}
        XCTAssertEqual(library.calls, ["open", "alternate 1", "port", "abort 1", "close", "release"])
    }

    /// The bytes land in the caller's buffer. Each report ends in a short packet, which is no error.
    func testAReadGivesItsStatusAndBytes() throws {
        let library = FakeUsbLibrary(endpoints: [0x88])
        let interface = try claim(library), data = NSMutableData(length: 8)!
        for (status, seen) in [(kIOReturnSuccess, kIOReturnSuccess), (kIOReturnUnderrun, kIOReturnSuccess),
                               (kIOReturnOverrun, kIOReturnOverrun), (kIOReturnNoDevice, kIOReturnNoDevice)] {
            var got: [(IOReturn, Int)] = []
            try queue.sync { try interface.read(into: data) { got.append(($0, $1)) } }
            let read = try XCTUnwrap(library.underWay.first)
            XCTAssertEqual(read.buffer, data.mutableBytes)
            XCTAssertEqual(read.size, 8)
            library.finish(queue, status, 5)
            XCTAssertEqual(got.map(\.0), [seen])
            XCTAssertEqual(got.map(\.1), [5])
        }
    }

    /// The control pipe is the device's own, 0. Both limits are the one second a request may take.
    func testAControlRequestGoesOutAsItIsOnTheControlPipe() throws {
        let library = FakeUsbLibrary(endpoints: [0x88])
        let interface = try claim(library)
        library.answersControl = (kIOReturnSuccess, 264, queue)
        let (setup, bytes) = try Psvr2Request.lensCalibration.transfer()
        let data = NSMutableData(bytes: bytes, length: bytes.count)
        XCTAssertEqual(try interface.send(setup, data), 264)
        XCTAssertEqual(library.calls.last, "control 0")
        let sent = try XCTUnwrap(library.controls.first)
        XCTAssertEqual([Int(sent.bmRequestType), Int(sent.bRequest), Int(sent.wValue), Int(sent.wIndex), Int(sent.wLength)],
                       [0xC2, 1, 0x8F, 0, 264])
        XCTAssertEqual([sent.noDataTimeout, sent.completionTimeout], [1000, 1000])
        XCTAssertEqual(sent.pData, data.mutableBytes)
        library.answersControl = (kIOReturnNotResponding, 0, queue)
        XCTAssertThrowsError(try interface.send(setup, data)) {
            XCTAssertEqual(Psvr2Error.status($0), kIOReturnNotResponding)
        }
    }

    /// The headset may never answer. A late answer finds the buffer alive, also after the close.
    func testARequestNobodyAnswersEndsAfterASecond() throws {
        let library = FakeUsbLibrary(endpoints: [0x88])
        var interface: UsbInterface? = try claim(library)
        let (setup, _) = try Psvr2Request.gazeOff.transfer()
        let began = Psvr2Device.now()
        weak var data: NSMutableData?
        try autoreleasepool {
            let sent = NSMutableData(length: 8)!
            data = sent
            XCTAssertThrowsError(try interface!.send(setup, sent)) {
                XCTAssertEqual(Psvr2Error.status($0), kIOReturnTimeout)
            }
        }
        XCTAssertGreaterThan(Double(Psvr2Device.now() - began) / 1e9, Psvr2Device.sendS - 0.05)
        queue.sync { interface!.close() }
        interface = nil
        queue.sync {}
        XCTAssertEqual(library.calls.last, "close")
        XCTAssertNotNil(data, "the library may still write to it")
        library.finish(queue)
        queue.sync {}
        XCTAssertNil(data)
        XCTAssertEqual(library.calls.last, "release")
    }

    /// The cameras' "off" has one second for two tries (`SenseCameras`), so a session that ends must
    /// not hold the first one. The library's own answer comes after that of the close and counts for
    /// nothing.
    func testACloseEndsTheRequestThatWaits() throws {
        let library = FakeUsbLibrary(endpoints: [0x88])
        let interface = try claim(library), data = NSMutableData(length: 8)!
        let (setup, _) = try Psvr2Request.gazeOff.transfer()
        library.onControl = { [queue] in
            queue.async {
                interface.close()
                library.complete(kIOReturnSuccess, 8)
            }
        }
        XCTAssertThrowsError(try interface.send(setup, data)) {
            XCTAssertEqual(Psvr2Error.status($0), kIOReturnAborted)
        }
        queue.sync {}
        library.onControl = nil
        XCTAssertEqual(library.calls.suffix(3), ["control 0", "abort 1", "close"])
    }

    /// A close can come between the check of the session and the request. The headset must not get a
    /// request of a session that ended, nor one from a process that gave the interface back.
    func testARequestAfterTheCloseDoesNotGoOut() throws {
        let library = FakeUsbLibrary(endpoints: [0x88])
        let interface = try claim(library)
        queue.sync { interface.close() }
        let (setup, _) = try Psvr2Request.gazeOn.transfer()
        XCTAssertThrowsError(try interface.send(setup, NSMutableData(length: 8)!)) {
            XCTAssertEqual(Psvr2Error.status($0), kIOReturnNotOpen)
        }
        XCTAssertEqual(library.calls.last, "close")
    }

    /// The abort makes the reads complete, so it comes before the close. The library's object goes after
    /// the last of them, and never inside a completion, which its port is still delivering.
    func testCloseGivesTheInterfaceBackAndTheLastReadLetsTheLibraryGo() throws {
        let library = FakeUsbLibrary(endpoints: [0x88])
        var interface: UsbInterface? = try claim(library)
        var ended: [IOReturn] = []
        try queue.sync {
            for _ in 0..<2 { try interface!.read(into: NSMutableData(length: 8)!) { status, _ in ended.append(status) } }
            interface!.close()
            interface!.close()
        }
        interface = nil
        queue.sync {}
        XCTAssertEqual(library.calls.suffix(4), ["read 1", "read 1", "abort 1", "close"])
        library.finish(queue, kIOReturnAborted)
        queue.sync {}
        XCTAssertEqual(library.calls.last, "close", "one read is still under way")
        library.finish(queue, kIOReturnAborted)
        queue.sync {}
        XCTAssertEqual(ended, [kIOReturnAborted, kIOReturnAborted])
        XCTAssertEqual(library.calls.filter { $0 == "release" }.count, 1)
        XCTAssertFalse(library.releasedInACompletion)
    }

    /// It has no completion, so nothing else would let go of its buffer and of the interface.
    func testAReadThatIsNotTakenHoldsNothing() throws {
        let library = FakeUsbLibrary(endpoints: [0x88])
        library.answers["read"] = kIOReturnNoDevice
        var interface: UsbInterface? = try claim(library)
        XCTAssertThrowsError(try queue.sync { try interface!.read(into: NSMutableData(length: 8)!) { _, _ in } }) {
            XCTAssertEqual(Psvr2Error.status($0), kIOReturnNoDevice)
        }
        interface = nil
        queue.sync {}
        XCTAssertEqual(library.calls.suffix(3), ["abort 1", "close", "release"])
    }

    // MARK: A session on it

    /// Ends while its reads are under way: no callback follows, and the last read lets the session go.
    func testReadsThatCompleteAfterTheEndReachNobodyAndLetTheSessionGo() throws {
        let motion = FakeUsbLibrary(endpoints: [0x88]), pose = FakeUsbLibrary(endpoints: [0x83])
        var reports = 0, ends = 0
        weak var session: Psvr2Device.Session?
        try autoreleasepool {
            let s = Psvr2Device.Session(
                queue: queue, streams: [.motion, .pose], onReport: { _, _, _ in reports += 1 }, onLost: nil,
                onEnd: { _ in ends += 1 })
            session = s
            try queue.sync {
                try s.claim(.motion, motion.object)
                try s.claim(.pose, pose.object)
                try s.start(.motion)
            }
            motion.finish(queue, kIOReturnSuccess, 4)
            XCTAssertEqual([motion.underWay.count, pose.underWay.count, reports], [4, 4, 1])
            queue.sync { s.end(nil) }
        }
        XCTAssertNotNil(session, "its buffers are still read into")
        for library in [motion, pose] {
            XCTAssertEqual(library.calls.last, "close")
            // One came just before the end.
            library.finish(queue, kIOReturnSuccess, 4)
            for _ in 0..<3 { library.finish(queue, kIOReturnAborted) }
            queue.sync {}
            XCTAssertEqual(library.underWay.count, 0, "none is queued again")
            XCTAssertEqual(library.calls.last, "release")
        }
        XCTAssertEqual([reports, ends], [1, 0])
        XCTAssertNil(session)
    }

    /// A read that waits for a report completes when the headset goes. One that had just completed finds
    /// it gone when it is queued again, and so do the other streams at the first report.
    func testAnUnpluggedHeadsetEndsTheSessionAsUnplugged() throws {
        for (completion, again, others) in [
            (kIOReturnNoDevice, kIOReturnSuccess, kIOReturnSuccess), (kIOReturnNotResponding, kIOReturnSuccess, kIOReturnSuccess),
            (kIOReturnSuccess, kIOReturnNoDevice, kIOReturnSuccess), (kIOReturnSuccess, kIOReturnSuccess, kIOReturnNoDevice),
        ] {
            let motion = FakeUsbLibrary(endpoints: [0x88]), pose = FakeUsbLibrary(endpoints: [0x83])
            var ends: [Psvr2Error] = []
            let session = Psvr2Device.Session(
                queue: queue, streams: [.motion, .pose], onReport: { _, _, _ in },
                onLost: { stream, _ in XCTFail("the session goes on without \(stream)") }, onEnd: { ends.append($0) })
            try queue.sync {
                try session.claim(.motion, motion.object)
                try session.claim(.pose, pose.object)
                try session.start(.motion)
            }
            motion.answers["read"] = again
            pose.answers["read"] = others
            motion.finish(queue, completion, 4)
            XCTAssertEqual(ends, [.unplugged], "\(completion) \(again) \(others)")
            while !motion.underWay.isEmpty { motion.finish(queue, kIOReturnNoDevice) }
            while !pose.underWay.isEmpty { pose.finish(queue, kIOReturnNoDevice) }
            XCTAssertEqual(ends.count, 1)
        }
    }
}

/// IOKit's USB library for one interface: a function table whose calls land here, until `Release`.
/// `finish` completes a request the way the library does, on the device's queue.
private final class FakeUsbLibrary {
    /// What was asked, but for the endpoints' properties. `calls` starts with "open".
    private(set) var calls: [String] = []
    /// The status of a call by its first word; a success without one.
    var answers: [String: IOReturn] = [:]
    /// Completes each control request at once, on the queue given. Without this one stays under way.
    var answersControl: (IOReturn, Int, DispatchQueue)?
    /// Runs inside each control request's call.
    var onControl: (() -> Void)?
    private(set) var controls: [IOUSBDevRequestTO] = []
    private(set) var underWay: [(done: IOAsyncCallback1, held: UnsafeMutableRawPointer?, buffer: UnsafeMutableRawPointer?, size: Int)] = []
    private(set) var releasedInACompletion = false
    private let endpoints: [UInt8]
    private let port = IONotificationPortCreate(kIOMainPortDefault)
    private var inACompletion = false
    private let table = UnsafeMutablePointer<IOUSBInterfaceInterface942>.allocate(capacity: 1)
    /// The library's object: a pointer to its table, then this fake, held until `Release`.
    private let words = UnsafeMutablePointer<UnsafeMutableRawPointer?>.allocate(capacity: 2)

    var object: UsbInterface.Library {
        UnsafeMutableRawPointer(words).assumingMemoryBound(to: UnsafeMutablePointer<IOUSBInterfaceInterface942>?.self)
    }

    init(endpoints: [UInt8]) {
        self.endpoints = endpoints
        table.initialize(to: IOUSBInterfaceInterface942())
        words[0] = UnsafeMutableRawPointer(table)
        words[1] = Unmanaged.passRetained(self).toOpaque()
        table.pointee.USBInterfaceOpen = { FakeUsbLibrary.of($0).note("open") }
        table.pointee.USBInterfaceClose = { FakeUsbLibrary.of($0).note("close") }
        table.pointee.SetAlternateInterface = { FakeUsbLibrary.of($0).note("alternate", $1) }
        table.pointee.AbortPipe = { FakeUsbLibrary.of($0).note("abort", $1) }
        table.pointee.GetNumEndpoints = {
            $1!.pointee = UInt8(FakeUsbLibrary.of($0).endpoints.count)
            return kIOReturnSuccess
        }
        table.pointee.GetPipeProperties = { me, pipe, direction, number, _, _, _ in
            let endpoint = FakeUsbLibrary.of(me).endpoints[Int(pipe) - 1]
            direction!.pointee = endpoint >> 7
            number!.pointee = endpoint & 0x0F
            return kIOReturnSuccess
        }
        table.pointee.CreateInterfaceAsyncPort = { me, _ in FakeUsbLibrary.of(me).note("port") }
        table.pointee.GetInterfaceAsyncNotificationPort = { FakeUsbLibrary.of($0).port }
        table.pointee.ReadPipeAsync = { me, pipe, buffer, size, done, held in
            let me = FakeUsbLibrary.of(me), status = me.note("read", pipe)
            if status == kIOReturnSuccess { me.underWay.append((done!, held, buffer, Int(size))) }
            return status
        }
        table.pointee.ControlRequestAsyncTO = { me, pipe, request, done, held in
            let me = FakeUsbLibrary.of(me), status = me.note("control", pipe)
            me.controls.append(request!.pointee)
            me.underWay.append((done!, held, request!.pointee.pData, Int(request!.pointee.wLength)))
            if let (status, count, queue) = me.answersControl { queue.async { me.complete(status, count) } }
            me.onControl?()
            return status
        }
        table.pointee.Release = {
            let me = FakeUsbLibrary.of($0)
            me.releasedInACompletion = me.inACompletion
            IONotificationPortDestroy(me.port)
            _ = me.note("release")
            Unmanaged.passUnretained(me).release()
            return 0
        }
    }

    deinit {
        table.deallocate()
        words.deallocate()
    }

    private static func of(_ object: UnsafeMutableRawPointer?) -> FakeUsbLibrary {
        let words = object!.assumingMemoryBound(to: UnsafeMutableRawPointer?.self)
        return Unmanaged<FakeUsbLibrary>.fromOpaque(words[1]!).takeUnretainedValue()
    }

    private func note(_ call: String, _ argument: UInt8? = nil) -> IOReturn {
        calls.append(argument.map { "\(call) \($0)" } ?? call)
        return answers[call] ?? kIOReturnSuccess
    }

    /// Completes the oldest request under way.
    func finish(_ queue: DispatchQueue, _ status: IOReturn = kIOReturnSuccess, _ count: Int = 0) {
        queue.sync { complete(status, count) }
    }

    /// The same, on the queue.
    func complete(_ status: IOReturn, _ count: Int) {
        let request = underWay.removeFirst()
        inACompletion = true
        request.done(request.held, status, UnsafeMutableRawPointer(bitPattern: count))
        inACompletion = false
    }
}

#endif
