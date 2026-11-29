// One host's library changes, over the stream port's management tunnel: the core's
// `punktfunk_library_watch_*`. `LibraryLoad.changes` drives it.

import Foundation
import PunktfunkCore

/// A watch on one host's library. `next` blocks, and one call runs at a time. The handle closes
/// when the last reference goes, so never under a `next` still in flight.
final class LibraryWatch: @unchecked Sendable {
    enum Next: Equatable, Sendable {
        /// The library changed since the last `changed`: fetch it again.
        case changed
        case idle
        /// The host has no change route or no longer serves this device: stop asking.
        case unsupported
    }

    private let raw: OpaquePointer

    /// A watch on `target`'s host from `since`, the catalog's `event_seq`. nil when the core
    /// refused to open one.
    init?(_ target: MgmtTarget, since: UInt64) {
        guard target.pin.count == 32 else { return nil }
        var out: OpaquePointer?
        let rc = target.pin.withUnsafeBytes { pin in
            punktfunk_library_watch_open(
                MgmtTransport.unbracketed(target.address), target.streamPort, target.certPEM,
                target.keyPEM, pin.bindMemory(to: UInt8.self).baseAddress, since, &out)
        }
        guard rc == PUNKTFUNK_STATUS_OK.rawValue, let out else { return nil }
        raw = out
    }

    /// Waits up to a second for a change, on a GCD worker so no Swift task blocks. A status the
    /// core does not list stops the watch rather than spin on it.
    func next() async -> Next {
        await withCheckedContinuation { done in
            DispatchQueue.global(qos: .utility).async {
                switch punktfunk_library_watch_next(self.raw, 1000) {
                case PUNKTFUNK_STATUS_OK.rawValue: done.resume(returning: .changed)
                case PUNKTFUNK_STATUS_NO_FRAME.rawValue: done.resume(returning: .idle)
                default: done.resume(returning: .unsupported)
                }
            }
        }
    }

    /// The seq a watch opened later on this host resumes from.
    var cursor: UInt64 { punktfunk_library_watch_cursor(raw) }

    deinit { punktfunk_library_watch_close(raw) }
}
