// A session's file sends (design/clipboard-and-file-transfer.md §5): the drain of their events,
// and the sentences the app says about them.

import Foundation
import os

/// Drains the events of a connection's file sends on one thread and hands each to `onEvent`.
public final class FileSends: @unchecked Sendable {
    private let connection: PunktfunkConnection
    /// Called on the drain thread, once per event, in order.
    private let onEvent: @Sendable (PunktfunkConnection.FileEvent) -> Void
    private let stopped = OSAllocatedUnfairLock(initialState: false)
    private let drainDone = DispatchSemaphore(value: 0)
    private var started = false

    public init(
        connection: PunktfunkConnection,
        onEvent: @escaping @Sendable (PunktfunkConnection.FileEvent) -> Void
    ) {
        self.connection = connection
        self.onEvent = onEvent
    }

    public func start() {
        guard !started else { return }
        started = true
        // The thread holds this object for its loop: only `stop` or the connection closing ends it.
        let thread = Thread { [self] in drain() }
        thread.name = "punktfunk-files"
        thread.qualityOfService = .utility
        thread.start()
    }

    /// Join the drain thread. Call off-main, before the connection closes.
    public func stop() {
        guard started else { return }
        started = false
        stopped.withLock { $0 = true }
        drainDone.wait()
    }

    private func drain() {
        defer { drainDone.signal() }
        while !stopped.withLock({ $0 }) {
            do {
                if let event = try connection.nextFileEvent(timeoutMs: 200) { onEvent(event) }
            } catch {
                return // session closed
            }
        }
    }
}

/// What the app says about a file send: why one can't start, how far it is, how it ended.
/// `pf-client-core`'s `file_send` is the same table for the Windows and Linux apps.
public enum FileSendWords {
    public static func refused(_ why: PunktfunkConnection.FileRefusal, host: String) -> String {
        switch why {
        case .notPermitted: return L10n.filesNotPermitted(host: host)
        case .hostOff: return L10n.filesHostOff(host: host)
        case .hostOld: return L10n.filesHostOld(host: host)
        case .nobodySignedIn: return L10n.filesNobodySignedIn(host: host)
        case .noRoom: return L10n.filesNoRoom(host: host)
        case .badName: return L10n.filesBadName(host: host)
        case .tooMany: return String(localized: L10n.filesTooMany)
        case .hostFailed: return L10n.filesHostFailed(host: host)
        }
    }

    /// The line while a send runs: `sent` of `total` bytes, as a whole percent.
    public static func progress(sent: UInt64, total: UInt64, host: String) -> String {
        let percent = total == 0 ? 100 : min(100, Int(Double(sent) / Double(total) * 100))
        return L10n.filesSending(host: host, percent: String(percent))
    }

    /// The line once a send is over.
    public static func ended(_ end: PunktfunkConnection.FileSendEnd, host: String) -> String {
        switch end {
        case .done(0, _, _): return String(localized: L10n.filesNone)
        case .done(1, let first, let folder):
            return L10n.filesLandedOne(name: first, folder: folder, host: host)
        case .done(let items, _, let folder):
            return L10n.filesLandedMany(count: Int(items), folder: folder, host: host)
        case .cancelled: return String(localized: L10n.filesStopped)
        case .refused(let why): return refused(why, host: host)
        case .unreadable: return String(localized: L10n.filesUnreadable)
        case .lost: return L10n.filesLost(host: host)
        }
    }

    /// The line while files dragged out of the host are copied here: `got` of `total` bytes.
    public static func copying(got: UInt64, total: UInt64, host: String) -> String {
        let percent = total == 0 ? 100 : min(100, Int(Double(got) / Double(total) * 100))
        return L10n.filesCopying(host: host, percent: String(percent))
    }

    /// The line once a copy from the host stopped short. nil for one that is whole: the
    /// files are where the person dropped them.
    public static func copyEnded(_ end: PunktfunkConnection.FileSendEnd, host: String) -> String? {
        switch end {
        case .done: return nil
        case .cancelled: return String(localized: L10n.filesCopyStopped)
        default: return L10n.filesCopyLost(host: host)
        }
    }
}
