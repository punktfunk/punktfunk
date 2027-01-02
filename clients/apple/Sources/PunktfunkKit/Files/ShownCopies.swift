// The host's copied files, shown to macOS (design/clipboard-and-file-transfer.md §8.5).

#if os(macOS)
import AppKit
import Combine
import FileProvider
import notify
import os

/// Shows the host's copies to macOS as files, so a paste in the Finder or in another app gets
/// files. Each copy is a File Provider domain of its own, hidden from the Finder's sidebar.
public final class ShownCopies: CopyShow, @unchecked Sendable {
    /// Copies that stay readable, as many as the host answers for: a paste of an older copy may
    /// still run.
    private static let kept = 4

    private let connection: PunktfunkConnection
    /// The host's name, which macOS gives the folder.
    private let host: String
    private let lock = NSLock()
    /// The oldest first. Nil once stopped.
    private var copies: [ShownCopy]? = []
    /// An empty folder in the Finder's sidebar. System Settings lists an extension only when one of
    /// its folders isn't hidden, and the copies are. Unnamed, it gets the extension's name.
    private let switchFolder = NSFileProviderDomain(
        identifier: NSFileProviderDomainIdentifier("\(getpid())-switch"), displayName: "")
    /// Runs while `switchFolder` is there, and takes it away at its end.
    private var offering: Task<Void, Never>?

    init(connection: PunktfunkConnection, host: String) {
        self.connection = connection
        self.host = host
    }

    func show(_ seq: UInt32, _ shown: @escaping @Sendable (ShownFiles) -> Void) {
        let old: ShownCopy? = lock.withLock {
            guard var all = copies else { return nil }
            let copy = ShownCopy(seq, over: connection, host: host)
            copy.show(shown)
            all.append(copy)
            let old = all.count > Self.kept ? all.removeFirst() : nil
            copies = all
            return old
        }
        old?.remove()
    }

    func stop() {
        let all = lock.withLock {
            defer { copies = nil }
            offering?.cancel()
            return copies
        }
        all?.forEach { $0.remove() }
    }

    /// The folder goes when the person quits System Settings, or leaves it with the switch on. Any
    /// earlier, its row there would vanish under the pointer.
    func offerSwitch() async {
        try? await NSFileProviderManager.add(switchFolder)
        lock.withLock {
            guard offering == nil else { return }
            offering = Task { [self] in
                let ended = NSWorkspace.didTerminateApplicationNotification
                let center = NSWorkspace.shared.notificationCenter
                let left = center.publisher(for: NSWorkspace.didDeactivateApplicationNotification)
                    .merge(with: center.publisher(for: ended))
                    .filter {
                        let app = $0.userInfo?[NSWorkspace.applicationUserInfoKey]
                        return (app as? NSRunningApplication)?.bundleIdentifier
                            == "com.apple.systempreferences"
                    }
                    .map { $0.name == ended }
                    .buffer(size: 8, prefetch: .keepFull, whenFull: .dropOldest)
                for await quit in left.values {
                    if quit { break }
                    if await Self.isOn() { break }
                }
                try? await NSFileProviderManager.remove(switchFolder)
                lock.withLock { offering = nil }
            }
            if copies == nil { offering?.cancel() }
        }
    }

    /// Whether the person has turned the extension on.
    fileprivate static func isOn() async -> Bool {
        ((try? await NSFileProviderManager.domains()) ?? []).contains(where: \.userEnabled)
    }

    /// Removes the copies of app processes that ended without a stop. Call it once, at launch.
    public static func removeLeftovers() {
        // A build of the package alone has no id to know the app's processes by.
        guard let id = Bundle.main.bundleIdentifier else { return }
        Task.detached(priority: .utility) {
            await remove { pid in
                pid != getpid()
                    && NSRunningApplication(processIdentifier: pid)?.bundleIdentifier != id
            }
        }
    }

    /// Removes this process's copies as it quits. Waits for macOS, which `stop` does not, but not
    /// for long: the next launch removes what is left.
    static func quit() {
        let gone = DispatchSemaphore(value: 0)
        Task.detached(priority: .userInitiated) {
            await remove { $0 == getpid() }
            gone.signal()
        }
        _ = gone.wait(timeout: .now() + 2)
    }

    /// Removes the domains and inboxes of the app processes `whose` names. Their names begin with
    /// the process id.
    private static func remove(_ whose: (pid_t) -> Bool) async {
        func goes(_ name: String) -> Bool {
            name.split(separator: "-").first.flatMap { pid_t($0) }.map(whose) ?? true
        }
        for domain in (try? await NSFileProviderManager.domains()) ?? []
        where goes(domain.identifier.rawValue) {
            try? await NSFileProviderManager.remove(domain)
        }
        guard let inboxes = CopyLink.inboxes else { return }
        let files = FileManager.default
        for inbox in (try? files.contentsOfDirectory(atPath: inboxes.path)) ?? [] where goes(inbox) {
            try? files.removeItem(at: inboxes.appendingPathComponent(inbox))
        }
    }
}

/// One copy of the host's, and this app's answers to the files extension that shows it.
private final class ShownCopy: NSObject, CopyHolder, @unchecked Sendable {
    private static let log = Logger(subsystem: "io.unom.punktfunk", category: "files")
    /// How long the host has for one list, as long as a Linux client gives it: the first one also
    /// opens the connection for files. The session's close waits for it.
    private static let listWait: UInt32 = 5000

    private let seq: UInt32
    private let connection: PunktfunkConnection
    private let domain: NSFileProviderDomain
    private let lock = NSLock()
    /// One for each time macOS started the extension.
    private var links: [NSXPCConnection] = []
    /// The reads that run, by the name of the file each one writes, with who asked.
    private var reads: [String: (Progress, NSXPCConnection?)] = [:]
    /// The items this app may read, until the copy is removed.
    private var opened: [URL] = []
    private var token = NOTIFY_TOKEN_INVALID
    private var showing: Task<Void, Never>?

    init(_ seq: UInt32, over connection: PunktfunkConnection, host: String) {
        self.seq = seq
        self.connection = connection
        let id = UUID().uuidString
        // macOS refuses two domains of one name, and a folder name of more than 255 bytes.
        domain = NSFileProviderDomain(
            identifier: NSFileProviderDomainIdentifier("\(getpid())-\(id)"),
            displayName: "\(String(host.unicodeScalars.prefix(40))) \(id.prefix(8))")
        domain.isHidden = true
        super.init()
    }

    /// Shows the copy and says so, or that macOS doesn't allow it yet. When the person then turns
    /// the extension on, `shown` runs again with the files.
    func show(_ shown: @escaping @Sendable (ShownFiles) -> Void) {
        notify_register_dispatch(
            CopyLink.wanted(domain.identifier.rawValue), &token, .global(qos: .userInitiated)
        ) { [weak self] _ in self?.connect() }
        showing = Task(priority: .userInitiated) { [self] in
            do {
                guard let items = await items(""), !items.isEmpty else {
                    return Self.log.error("copied files not shown: the host named none")
                }
                // A newer copy may have taken this one's place meanwhile.
                guard !Task.isCancelled else { return }
                try await NSFileProviderManager.add(domain)
                do {
                    shown(.files(try await urls(items)))
                } catch NSFileProviderError.domainDisabled {
                    shown(.off)
                    guard await turnedOn() else { return }
                    // The switch covers the folders made after it. This one stays off.
                    try await NSFileProviderManager.remove(domain)
                    try await NSFileProviderManager.add(domain)
                    shown(.files(try await urls(items)))
                }
            } catch {
                // Without the extension, as in a build of the package alone, the paste stays text.
                Self.log.error("copied files not shown: \(error)")
            }
        }
    }

    /// Waits until the person has turned the extension on. False when the copy went first.
    private func turnedOn() async -> Bool {
        for await _ in NotificationCenter.default
            .notifications(named: .fileProviderDomainDidChange).map({ _ in () }) {
            if await ShownCopies.isOn() { return true }
        }
        return false
    }

    /// Takes the copy away from macOS. A read that still runs is cancelled.
    func remove() {
        let showing = showing
        showing?.cancel()
        notify_cancel(token)
        cancelReads { _ in true }
        Task { [self] in
            await showing?.value
            try? await NSFileProviderManager.remove(domain)
            lock.withLock {
                links.forEach { $0.invalidate() }
                opened.forEach { $0.stopAccessingSecurityScopedResource() }
                (links, opened) = ([], [])
            }
        }
    }

    private func cancelReads(_ whose: (NSXPCConnection?) -> Bool) {
        lock.withLock { reads.values.filter { whose($0.1) } }.forEach { $0.0.cancel() }
    }

    /// Where the copied items are on this Mac, readable by this app and whom it hands them to.
    private func urls(_ items: [CopiedItem]) async throws -> [URL] {
        guard let manager = NSFileProviderManager(for: domain) else { return [] }
        var urls: [URL] = []
        for item in items {
            let url = try await manager.getUserVisibleURL(
                for: NSFileProviderItemIdentifier(
                    CopyLink.identifier(item.name, in: domain.identifier.rawValue)))
            if url.startAccessingSecurityScopedResource() { lock.withLock { opened.append(url) } }
            urls.append(url)
        }
        return urls
    }

    /// Connects to the extension, which has a question.
    private func connect() {
        NSFileProviderManager(for: domain)?.getService(
            named: NSFileProviderServiceName(CopyLink.service), for: .rootContainer
        ) { [self] service, _ in
            service?.getFileProviderConnection { [self] link, _ in
                guard let link else { return }
                link.exportedInterface = NSXPCInterface(with: CopyHolder.self)
                link.exportedObject = self
                link.remoteObjectInterface = NSXPCInterface(with: CopyReader.self)
                // macOS ended the extension: nobody takes what it asked for.
                let ended = { [weak self, weak link] in
                    guard let self, let link else { return }
                    cancelReads { $0 === link }
                }
                link.interruptionHandler = ended
                link.invalidationHandler = ended
                link.resume()
                lock.withLock { links.append(link) }
                (link.remoteObjectProxy as? CopyReader)?.greet {}
            }
        }
    }

    /// The items of the folder at `path`. The host's answer blocks a thread.
    private func items(_ path: String) async -> [CopiedItem]? {
        await withCheckedContinuation { done in
            DispatchQueue.global(qos: .userInitiated).async { [self] in
                done.resume(
                    returning: connection.copiedItems(
                        seq: seq, path: path, timeoutMs: Self.listWait))
            }
        }
    }

    // MARK: CopyHolder

    func list(_ path: String, reply: @escaping (Data?) -> Void) {
        Task { reply(await items(path).flatMap { try? JSONEncoder().encode($0) }) }
    }

    func read(
        _ path: String, reply: @escaping (_ name: String?, _ end: CopyReadEnd) -> Void
    ) -> Progress {
        let progress = Progress(totalUnitCount: 1)
        let file = UUID().uuidString
        let link = NSXPCConnection.current()
        lock.withLock { reads[file] = (progress, link) }
        let reply = { [self] (name: String?, end: CopyReadEnd) in
            lock.withLock { _ = reads.removeValue(forKey: file) }
            reply(name, end)
        }
        guard let inbox = CopyLink.inbox(getpid()),
              (try? FileManager.default.createDirectory(
                at: inbox, withIntermediateDirectories: true)) != nil,
              let pull = connection.pull(
                seq: seq, path: path, to: inbox.appendingPathComponent(file),
                progress: { got, total in
                    progress.totalUnitCount = Int64(clamping: max(1, total))
                    progress.completedUnitCount = Int64(clamping: got)
                },
                done: { end in
                    switch end {
                    case .done: reply(file, .done)
                    case .cancelled: reply(nil, .cancelled)
                    default: reply(nil, .lost)
                    }
                })
        else {
            reply(nil, .lost)
            return progress
        }
        progress.cancellationHandler = { [connection] in connection.cancelSend(pull) }
        return progress
    }
}
#endif
