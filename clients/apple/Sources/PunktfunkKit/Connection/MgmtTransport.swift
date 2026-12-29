// The host's management API, reached through core: over HTTPS on core's pinned TLS
// (`punktfunk_https_request`), or through the stream port's tunnel (`punktfunk_mgmt_request`).
//
// Apple's TLS has no ML-DSA-87 certificates, and a host admits this device on nothing else. So
// neither URLSession nor Network.framework dials a host; core does, and keeps the connections.
// Third-party cover art stays on URLSession.

import Foundation
import os
import PunktfunkCore

enum MgmtTransportError: Error, Sendable {
    /// The host is not the pinned one: an impostor, a host reinstalled or re-keyed since pairing,
    /// or one that moved to ML-DSA-87 while this device holds only its P-256 pin.
    case pinMismatch
    /// The host has no ML-DSA-87 certificate.
    case hostNeedsUpdate
    case connection(String)
    case timedOut
    case tooLarge
}

enum MgmtTransport {
    /// Largest cover-art body or inline image we take. The host's art proxy serves Steam hero
    /// images that run to a few MB; anything past this is not a poster.
    static let maxResponseBytes = 16 * 1024 * 1024
    /// How long an HTTPS request waits for core to connect. Core's own 10 s bound covers the reply.
    static let httpsDialMs: UInt32 = 10_000
    /// HTTPS requests to one host that run at once: core's own cap, so none waits parked in core.
    static let httpsWidth = 4

    /// `method path` to the host's management port, `https://address:port`, as `target`. A `body`
    /// goes out with `contentType`. Throws `pinMismatch` or `hostNeedsUpdate` for a host that can't
    /// be asked, `timedOut` when it did not answer, `connection` for any other failure.
    static func request(
        _ method: String, _ path: String, body: Data?, contentType: String?,
        to target: MgmtTarget
    ) async throws -> HTTPResponse {
        let host = "https:\(unbracketed(target.address)):\(target.port)"
        return try await onTunnelThread(host: host, width: httpsWidth) {
            try blocking(
                punktfunk_https_request, port: target.port, wait: httpsDialMs,
                method, path, body: body ?? Data(), contentType, to: target)
        }
    }

    static func hex(_ data: Data) -> String {
        data.map { String(format: "%02x", $0) }.joined()
    }

    /// Saved hosts store bare addresses, but a user who pasted a bracketed IPv6 literal shouldn't
    /// get an unresolvable endpoint out of it.
    static func unbracketed(_ host: String) -> String {
        guard host.hasPrefix("["), host.hasSuffix("]"), host.count > 2 else { return host }
        return String(host.dropFirst().dropLast())
    }
}

extension MgmtTransport {
    /// How long a dial over the stream port waits before HTTPS takes over.
    static let tunnelWaitMs: UInt32 = 3000

    /// `method path` over the host's stream port, which needs no TCP management port. A `body`
    /// goes out with `contentType`. One connection per host serves every call. Throws
    /// `pinMismatch` or `hostNeedsUpdate` for a host that HTTPS finds the same, `connection` when
    /// the port carried nothing.
    static func tunnel(
        _ method: String, _ path: String, body: Data?, contentType: String?,
        to target: MgmtTarget
    ) async throws -> HTTPResponse {
        // The call blocks for a dial; it must not hold a cooperative thread.
        try await onTunnelThread(host: "\(unbracketed(target.address)):\(target.streamPort)") {
            try blocking(
                punktfunk_mgmt_request, port: target.streamPort, wait: tunnelWaitMs,
                method, path, body: body ?? Data(), contentType, to: target)
        }
    }

    /// Each host's threads, by key. A process talks to a handful of hosts.
    private static let tunnelQueues = OSAllocatedUnfairLock(
        uncheckedState: [String: OperationQueue]())

    /// Tunnel calls one host runs at once. The tunnel carries each on a stream of its own, so a
    /// screenful of posters loads together: 32 covers one, and is half the 64 threads GCD gives a
    /// process at minimum (xnu `WORKQUEUE_MAXTHREADS / 8`; more cores raise it).
    static let tunnelWidth = 32

    /// Runs `work`, which blocks, on one of `host`'s threads: at most `width` at once, started in
    /// the order asked, so a long shelf parks a bounded number of threads rather than one per
    /// tile. A caller cancelled while it waits never runs. The first call for `host` sets `width`.
    static func onTunnelThread<T>(
        host: String, width: Int = tunnelWidth, _ work: @escaping () throws -> T
    ) async throws -> T {
        let queue = tunnelQueues.withLockUnchecked { queues in
            if let queue = queues[host] { return queue }
            let queue = OperationQueue()
            queue.maxConcurrentOperationCount = width
            queue.qualityOfService = .userInitiated
            queues[host] = queue
            return queue
        }
        let cancelled = OSAllocatedUnfairLock(initialState: false)
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { done in
                queue.addOperation {
                    done.resume(with: Result {
                        if cancelled.withLock({ $0 }) { throw CancellationError() }
                        return try work()
                    })
                }
            }
        } onCancel: {
            cancelled.withLock { $0 = true }
        }
    }

    /// `punktfunk_https_request` and `punktfunk_mgmt_request`: one signature.
    private typealias Call = (
        UnsafePointer<CChar>?, UInt16, UnsafePointer<CChar>?, UnsafePointer<CChar>?,
        UnsafePointer<UInt8>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?,
        UnsafePointer<CChar>?, UnsafePointer<UInt8>?, UInt, UInt32, UnsafeMutablePointer<UInt16>?,
        UnsafeMutablePointer<UnsafeMutablePointer<UInt8>?>?, UnsafeMutablePointer<UInt>?
    ) -> Int32

    /// One request through `call` to `port` on the target's host, waiting `wait` ms for core to
    /// connect. Blocks.
    private static func blocking(
        _ call: Call, port: UInt16, wait: UInt32,
        _ method: String, _ path: String, body: Data, _ contentType: String?,
        to target: MgmtTarget
    ) throws -> HTTPResponse {
        guard target.pin.count == 32 else { throw MgmtTransportError.pinMismatch }
        var status: UInt16 = 0
        var reply: UnsafeMutablePointer<UInt8>?
        var len: UInt = 0
        func ask(_ contentType: UnsafePointer<CChar>?) -> Int32 {
            target.pin.withUnsafeBytes { pin in
                body.withUnsafeBytes { sent in
                    call(
                        unbracketed(target.address), port, target.certPEM, target.keyPEM,
                        pin.bindMemory(to: UInt8.self).baseAddress, method, path, contentType,
                        sent.bindMemory(to: UInt8.self).baseAddress, UInt(sent.count), wait,
                        &status, &reply, &len)
                }
            }
        }
        let rc = contentType.map { $0.withCString(ask) } ?? ask(nil)
        defer { punktfunk_mgmt_body_free(reply, len) }
        switch rc {
        case PUNKTFUNK_STATUS_OK.rawValue:
            let data = reply.map { Data(bytes: $0, count: Int(len)) } ?? Data()
            return HTTPResponse(status: Int(status), body: data)
        case PUNKTFUNK_STATUS_CRYPTO.rawValue:
            throw MgmtTransportError.pinMismatch
        case PUNKTFUNK_STATUS_REJECTED_HOST_NEEDS_UPDATE.rawValue:
            throw MgmtTransportError.hostNeedsUpdate
        case PUNKTFUNK_STATUS_TIMEOUT.rawValue:
            throw MgmtTransportError.timedOut
        default:
            throw MgmtTransportError.connection("status \(rc)")
        }
    }
}
