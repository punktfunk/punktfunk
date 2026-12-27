// One USB interface of the PS VR2, claimed through IOKit's USB library (`IOKit/usb/IOUSBLib.h`). The
// app sandbox allows the library's kernel client, `IOUSBInterfaceUserClientV3`, with `device.usb`.

#if os(macOS)

import Foundation
import IOKit
import IOKit.usb.IOUSBLib

/// One interface that this process holds, and the one endpoint read from it. It is claimed with the
/// plain open: a process that has it keeps it, and the headset's other interfaces stay with macOS.
///
/// Each call into the library is made on `queue`, and each completion arrives there, straight from
/// the library's Mach port. `send` alone is called from other threads, and waits there.
///
/// `close` gives the interface back and ends the reads under way, which complete as aborted, and
/// each `send` that waits. The library's object is let go after the last completion.
final class UsbInterface {
    typealias Library = UnsafeMutablePointer<UnsafeMutablePointer<IOUSBInterfaceInterface942>?>

    private let library: Library
    private let calls: UnsafeMutablePointer<IOUSBInterfaceInterface942>
    private let queue: DispatchQueue
    /// The library's index for the endpoint; 0 is the device's control pipe.
    private var pipe: UInt8 = 0
    private var claimed = false
    /// How to answer each `send` that waits. Whoever takes an entry out answers it, so there is one
    /// answer: the library's or that of `close`. A completion that comes later finds no entry.
    private var waiting: [DispatchSemaphore: (IOReturn, Int) -> Void] = [:]

    /// The library's object for an interface's service. Nil when the system refuses the kernel client,
    /// as the sandbox does without `device.usb`.
    static func library(for service: io_service_t) -> Library? {
        // `kIOUSBInterfaceUserClientTypeID` and `kIOUSBInterfaceInterfaceID942`, macros Swift does not import.
        object(
            for: service,
            userClient: CFUUIDGetConstantUUIDWithBytes(
                nil, 0x2D, 0x97, 0x86, 0xC6, 0x9E, 0xF3, 0x11, 0xD4, 0xAD, 0x51, 0x00, 0x0A, 0x27, 0x05, 0x28, 0x61),
            type: CFUUIDGetConstantUUIDWithBytes(
                nil, 0x87, 0x52, 0x66, 0x3B, 0xC0, 0x7B, 0x4B, 0xAE, 0x95, 0x84, 0x22, 0x03, 0x2F, 0xAB, 0x9C, 0x5A))
    }

    /// Asks macOS to reset the port of the device that has the interface `service`. The device and
    /// its interfaces leave the registry, and come back as new ones when the headset answers the
    /// reset. False when the system refuses. `device.usb` allows the kernel client,
    /// `IOUSBDeviceUserClientV2`.
    static func resetPort(of service: io_service_t) -> Bool {
        var device: io_registry_entry_t = 0
        guard IORegistryEntryGetParentEntry(service, kIOServicePlane, &device) == KERN_SUCCESS else { return false }
        defer { IOObjectRelease(device) }
        // `kIOUSBDeviceUserClientTypeID` and `kIOUSBDeviceInterfaceID942`.
        let library: UnsafeMutablePointer<UnsafeMutablePointer<IOUSBDeviceInterface942>?>? = object(
            for: device,
            userClient: CFUUIDGetConstantUUIDWithBytes(
                nil, 0x9D, 0xC7, 0xB7, 0x80, 0x9E, 0xC0, 0x11, 0xD4, 0xA5, 0x4F, 0x00, 0x0A, 0x27, 0x05, 0x28, 0x61),
            type: CFUUIDGetConstantUUIDWithBytes(
                nil, 0x56, 0xAD, 0x08, 0x9D, 0x87, 0x8D, 0x4B, 0xEA, 0xA1, 0xF5, 0x2C, 0x8D, 0xC4, 0x3E, 0x8A, 0x98))
        guard let library, let calls = library.pointee else { return false }
        defer { _ = calls.pointee.Release(library) }
        guard calls.pointee.USBDeviceOpen(library) == kIOReturnSuccess else { return false }
        defer { _ = calls.pointee.USBDeviceClose(library) }
        return calls.pointee.USBDeviceReEnumerate(library, 0) == kIOReturnSuccess
    }

    /// The library's object of `type` for a service, made through the kernel client `userClient`.
    private static func object<T>(for service: io_service_t, userClient: CFUUID?, type: CFUUID?)
        -> UnsafeMutablePointer<UnsafeMutablePointer<T>?>? {
        // `kIOCFPlugInInterfaceID`.
        let plugInType = CFUUIDGetConstantUUIDWithBytes(
            nil, 0xC2, 0x44, 0xE8, 0x58, 0x10, 0x9C, 0x11, 0xD4, 0x91, 0xD4, 0x00, 0x50, 0xE4, 0xC6, 0x42, 0x6F)
        var plugIn: UnsafeMutablePointer<UnsafeMutablePointer<IOCFPlugInInterface>?>?
        var score: Int32 = 0
        guard IOCreatePlugInInterfaceForService(service, userClient, plugInType, &plugIn, &score) == kIOReturnSuccess,
              let plugIn, let calls = plugIn.pointee
        else { return nil }
        defer { _ = calls.pointee.Release(plugIn) }
        var object: UnsafeMutablePointer<UnsafeMutablePointer<T>?>?
        _ = withUnsafeMutablePointer(to: &object) {
            $0.withMemoryRebound(to: LPVOID?.self, capacity: 1) {
                calls.pointee.QueryInterface(plugIn, CFUUIDGetUUIDBytes(type), $0)
            }
        }
        return object
    }

    /// Claims the interface of `stream`, in the alternate setting that has its endpoint. Throws `busy`
    /// while another holder has it. Takes `library` over.
    init(_ library: Library, _ stream: Psvr2Device.Stream, queue: DispatchQueue) throws {
        (self.library, calls, self.queue) = (library, library.pointee!, queue)
        let status = calls.pointee.USBInterfaceOpen(library)
        guard status == kIOReturnSuccess else {
            throw status == kIOReturnExclusiveAccess ? Psvr2Error.busy : Psvr2Error.refused
        }
        claimed = true
        if stream.alternateSetting != 0 {
            try Self.check(calls.pointee.SetAlternateInterface(library, UInt8(stream.alternateSetting)))
        }
        pipe = try findPipe(stream.endpoint)
        var port: mach_port_t = 0
        try Self.check(calls.pointee.CreateInterfaceAsyncPort(library, &port))
        guard let completions = calls.pointee.GetInterfaceAsyncNotificationPort(library) else {
            throw Self.error(kIOReturnNoResources)
        }
        IONotificationPortSetDispatchQueue(completions, queue)
    }

    deinit {
        close()
        // A completion may hold the last reference. The library's port goes once that one returned.
        queue.async { [library, calls] in _ = calls.pointee.Release(library) }
    }

    /// The alternate setting's pipes count from 1, in no promised order.
    private func findPipe(_ endpoint: Int) throws -> UInt8 {
        var count: UInt8 = 0
        try Self.check(calls.pointee.GetNumEndpoints(library, &count))
        for pipe in stride(from: 1, through: count, by: 1) {
            var direction: UInt8 = 0, number: UInt8 = 0, type: UInt8 = 0, packet: UInt16 = 0, interval: UInt8 = 0
            try Self.check(calls.pointee.GetPipeProperties(
                library, pipe, &direction, &number, &type, &packet, &interval))
            if Int(number) | (Int(direction) == kUSBIn ? 0x80 : 0) == endpoint { return pipe }
        }
        throw Self.error(kIOReturnNotFound)
    }

    /// On `queue`: reads one transfer into `data`, whose length is the most it may take. `done` gets
    /// the status and the bytes read.
    func read(into data: NSMutableData, _ done: @escaping (IOReturn, Int) -> Void) throws {
        try submit(Request(self, data, done)) {
            calls.pointee.ReadPipeAsync(library, pipe, data.mutableBytes, UInt32(data.length), Request.completed, $0)
        }
    }

    /// On `queue`: sends one control request on the device's control pipe. `data` is its data stage.
    /// Throws after `close`, so that nothing goes out through an interface that was given back.
    func control(_ setup: IOUSBDeviceRequest, _ data: NSMutableData,
                 _ done: @escaping (IOReturn, Int) -> Void) throws {
        guard claimed else { throw Self.error(kIOReturnNotOpen) }
        let request = Request(self, data, done), limitMs = UInt32(Psvr2Device.sendS * 1000)
        request.setup.initialize(to: IOUSBDevRequestTO(
            bmRequestType: setup.bmRequestType, bRequest: setup.bRequest, wValue: setup.wValue,
            wIndex: setup.wIndex, wLength: setup.wLength, pData: data.mutableBytes, wLenDone: 0,
            noDataTimeout: limitMs, completionTimeout: limitMs))
        try submit(request) {
            calls.pointee.ControlRequestAsyncTO(library, 0, request.setup, Request.completed, $0)
        }
    }

    /// Off `queue`: the same, and waits up to `Psvr2Device.sendS` for the bytes moved. The queue goes
    /// on reading, and a `close` there ends the wait as aborted.
    func send(_ setup: IOUSBDeviceRequest, _ data: NSMutableData) throws -> Int {
        let answered = DispatchSemaphore(value: 0)
        // Written once, on `queue`, before the signal. Read here only after it.
        var answer = (status: kIOReturnTimeout, count: 0)
        try queue.sync {
            try control(setup, data) { [self] in waiting.removeValue(forKey: answered)?($0, $1) }
            waiting[answered] = {
                answer = ($0, $1)
                answered.signal()
            }
        }
        guard answered.wait(timeout: .now() + Psvr2Device.sendS) == .success else {
            throw Self.error(kIOReturnTimeout)
        }
        try Self.check(answer.status)
        return answer.count
    }

    /// On `queue`: gives the interface back, the first time only. The abort comes first: the library's
    /// header promises the reads' completions for it, and says nothing of them for a close. It
    /// promises none for the control pipe, so each `send` that waits gets its answer here.
    func close() {
        guard claimed else { return }
        claimed = false
        if pipe != 0 { _ = calls.pointee.AbortPipe(library, pipe) }
        _ = calls.pointee.USBInterfaceClose(library)
        let cut = waiting.values
        waiting = [:]
        cut.forEach { $0(kIOReturnAborted, 0) }
    }

    private func submit(_ request: Request, _ call: (UnsafeMutableRawPointer) -> IOReturn) throws {
        let held = Unmanaged.passRetained(request)
        let status = call(held.toOpaque())
        guard status == kIOReturnSuccess else {
            held.release()
            throw Self.error(status)
        }
    }

    private static func check(_ status: IOReturn) throws {
        guard status == kIOReturnSuccess else { throw error(status) }
    }

    private static func error(_ status: IOReturn) -> NSError { NSError(domain: NSMachErrorDomain, code: Int(status)) }

    /// A request the library has under way.
    ///
    /// SAFETY: the library and the kernel may use three addresses until the completion, and retain
    /// nothing behind them: this object as the completion's argument, the bytes of `data`, and `setup`.
    /// `submit` retains this object before the call, and `completed`, which runs once for each request
    /// that was taken, takes that reference back. `data` and `setup` live as long as this object.
    /// `interface` keeps the library's object and its port alive to deliver the completion. A request
    /// that was not taken has no completion, and `submit` releases it. One whose completion never came
    /// would leak all of this, and nothing would be freed under the kernel.
    private final class Request {
        let interface: UsbInterface
        let data: NSMutableData
        let done: (IOReturn, Int) -> Void
        let setup = UnsafeMutablePointer<IOUSBDevRequestTO>.allocate(capacity: 1)

        init(_ interface: UsbInterface, _ data: NSMutableData, _ done: @escaping (IOReturn, Int) -> Void) {
            (self.interface, self.data, self.done) = (interface, data, done)
        }

        deinit { setup.deallocate() }

        /// The byte count is 32 bits wide in a pointer's place. A transfer that ends in a short packet
        /// may come as an underrun (`USB.h`); each report of the headset ends in one.
        static let completed: IOAsyncCallback1 = { held, status, count in
            let request = Unmanaged<Request>.fromOpaque(held!).takeRetainedValue()
            request.done(status == kIOReturnUnderrun ? kIOReturnSuccess : status,
                         Int(UInt32(truncatingIfNeeded: UInt(bitPattern: count))))
        }
    }
}

#endif
