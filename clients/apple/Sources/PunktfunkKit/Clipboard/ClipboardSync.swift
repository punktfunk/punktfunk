// Shared clipboard, client half (design/clipboard-and-file-transfer.md §5.2). One implementation
// for macOS and iOS/iPadOS; everything that touches an actual pasteboard sits behind
// `ClipboardPasteboard`.
//
// * **Local copy → host**: a changeCount poll announces the *format list* (`clipOffer`); the bytes
//   cross only when a host app pastes (a `.fetchRequest` event, answered from the live pasteboard
//   by `clipServe`).
// * **Host copy → Mac**: a `.remoteOffer` places a pasteboard item whose data provider fires only
//   when a local app actually pastes — the provider then pulls the bytes over a `clipFetch`. The
//   end of the stream pulls them too, and leaves them for a paste after it (`stop`).
// * **Host copy → iPhone, iPad, Vision Pro**: a `.remoteOffer` pulls the bytes at once and places
//   them (`pull`). The system takes no promise, and the stream ends when the person leaves the app.
//
// Password-manager respect: pasteboards marked `org.nspasteboard.ConcealedType` or
// `org.nspasteboard.TransientType` are never announced, never fetchable. Echo suppression: the
// changeCount of every write WE make is recorded so the announce poll skips it (§3.4).
//
// Text, RTF, HTML, PNG, JPEG and GIF cross both ways. Files copied on a Mac cross to the host:
// the offer names them to the core (`clipFiles`), which reads them itself when the host pastes.
// Files copied on the host cross to a Mac, whose system shows them as files (`CopyShow`).
#if !os(tvOS)
import Foundation
import os

/// The player's clipboard switch against the host's last answer. The host answers unasked too, as
/// when the box switches between Game Mode and a desktop, so a refusal never ends the wish.
public struct ClipboardWish {
    /// What a press of the switch does.
    public enum Press { case start, ask, stop }

    /// The host refused, or withdrew its clipboard, and has not shared since.
    private var refused = false

    init() {}

    /// Takes the host's answer. True when it shares again after a refusal: it dropped every offer
    /// in between, so what is on the pasteboard must be announced again.
    mutating func answered(enabled: Bool) -> Bool {
        defer { refused = !enabled }
        return enabled && refused
    }

    /// `wished`: the session keeps a sync running. `shares`: the host said yes to it. A press
    /// while the host refuses reads "share", so it asks again and keeps the wish.
    public static func press(wished: Bool, shares: Bool) -> Press {
        guard wished else { return .start }
        return shares ? .stop : .ask
    }
}

/// The connection, as much of it as the shared clipboard needs. Tests stand in for the host here.
protocol ClipboardWire: AnyObject {
    /// Why the host takes no files now, or nil when it takes them.
    var fileRefusal: PunktfunkConnection.FileRefusal? { get }
    func clipControl(enabled: Bool, files: Bool)
    func clipFiles(seq: UInt32, paths: [String]) -> Bool
    func clipOffer(seq: UInt32, kinds: [PunktfunkConnection.ClipKind])
    func clipFetch(seq: UInt32, mime: String, fileIndex: UInt32) -> UInt32?
    func clipServe(reqId: UInt32, data: Data, last: Bool)
    func clipCancel(id: UInt32)
    func nextClipboard(timeoutMs: UInt32) throws -> PunktfunkConnection.ClipEvent?
}

extension PunktfunkConnection: ClipboardWire {}

/// Whether this device shows the files of a host copy.
enum ShownFiles: Sendable {
    /// Where the copied files are on this device. Their bytes come from the host at the first read.
    case files([URL])
    /// The system doesn't allow it until the person turns it on.
    case off
}

/// Shows the host's copied files on this device, so a paste gets files. Tests stand in for the
/// system here.
protocol CopyShow: AnyObject {
    /// Shows the files of host copy `seq`. `shown` runs on any thread, never when they can't be
    /// shown, and a second time when the person turns an `.off` on.
    func show(_ seq: UInt32, _ shown: @escaping @Sendable (ShownFiles) -> Void)
    /// Makes the system's settings list the app's switch while they are open.
    func offerSwitch() async
    /// Takes every copy away. Nothing is shown after it.
    func stop()
}

/// One live session's clipboard bridge. Created by the session model when streaming begins on a
/// host that advertises `HOST_CAP_CLIPBOARD` and whose per-host toggle is on; `stop()` before the
/// connection closes. All wire traffic runs on one dedicated drain thread, plus the OS-owned
/// threads that fulfil a paste.
public final class ClipboardSync: NSObject, @unchecked Sendable {
    /// How long a paste waits for the host's bytes before giving up and providing nothing (§5.2).
    /// On a Mac this limits the transfer alone. The paste blocks the main thread, so it waits for
    /// `blockedWait`, and bytes that come later are kept for the next paste.
    static let fetchTimeout: TimeInterval = 10
    #if os(macOS)
    static let blockedWait: TimeInterval = 2
    #endif
    /// Serve chunk size for host-side pastes of our data (bounds the per-call ABI copy).
    private static let serveChunk = 4 << 20
    /// Announce poll interval — how stale a local copy may be before the host hears about it.
    private static let announceInterval: TimeInterval = 0.5
    /// A host that starts to share offers what its clipboard already held, right behind its answer.
    /// An offer within this of the answer is that one: nobody copies on the host so soon.
    private static let hostStart: TimeInterval = 1
    /// Hard ceiling on ANY single transfer, either direction. Without it an inbound transfer
    /// would grow a `Data` for whatever the host streamed, bounded only by the fetch deadline, and
    /// an outbound serve would read the whole pasteboard however large it was. `pull` holds all
    /// the formats of one copy to it.
    private static let maxTransferBytes = 64 << 20
    /// How long the bytes of a host copy may hold up teardown. Short on purpose — it sits between
    /// the user leaving and the connection closing, and a LAN round-trip for a few KB of text is
    /// milliseconds. What has not come by then is left out.
    private static let teardownTimeout: TimeInterval = 3

    private let connection: any ClipboardWire
    private let pasteboard: any ClipboardPasteboard
    /// Nil on a device that shows no files.
    private let copies: (any CopyShow)?
    /// The host's last answer. Drain thread only.
    private var wish = ClipboardWish()
    /// When the host last said that it shares (system uptime). Drain thread only.
    private var sharedAt = -TimeInterval.infinity
    /// The last copy made on this device holds something the host can paste. Drain thread only.
    private var copiedHere = false

    /// Host `.state` updates, delivered on the main queue — drives the toggle/footnote UI.
    public var onState: ((_ enabled: Bool, _ policy: UInt8, _ reason: UInt8) -> Void)?
    /// Files were copied on the host, and the system doesn't let this app show them until the
    /// person turns it on. On the main queue.
    public var onFilesOff: (() -> Void)?

    // MARK: Offer bookkeeping
    //
    // Read by the drain thread, and written by the thread tearing the sync down too, so it is all
    // under one lock. Nothing here is held across a fetch or a pasteboard read.
    private let stateLock = NSLock()
    /// The changeCount of the last host offer ANY session wrote. Another window's host clipboard
    /// is not a local copy, so no session announces it to its own host.
    private static let hostWrite = OSAllocatedUnfairLock(initialState: -1)
    private var offerSeq: UInt32 = 0
    /// The files of the newest offer, held while the core may read them: Apple does not promise
    /// that the right to read a file outlives the URL that gave it.
    private var offeredFiles: [URL] = []
    private var lastSeenChangeCount = 0
    /// The changeCount of the last pasteboard write WE made (echo suppression, and "do we still
    /// own the pasteboard" on teardown).
    private var ownedChangeCount = -1
    /// The host offer currently placed on the local pasteboard (nil = none), and its files once
    /// the system shows them.
    private var installedRemote:
        (seq: UInt32, kinds: [PunktfunkConnection.ClipKind], files: [URL])?
    /// The newest host offer, and the pasteboard's changeCount once it was placed: its files may
    /// be shown later, and then join what is there. Before its bytes are pulled, the count it found.
    private var newestRemote: (seq: UInt32, kinds: [PunktfunkConnection.ClipKind], count: Int)?
    /// The files of the newest offer, shown by the system and not placed yet.
    private var shownFiles: [URL] = []

    // MARK: Outbound fetches
    //
    // Appended by whichever thread starts a fetch, completed by the drain thread as `.data`
    // arrives. Guarded by `fetchLock`, which is never held while a completion runs.
    private final class PendingFetch {
        let seq: UInt32
        let wire: String
        var buffer = Data()
        /// Nil once a Mac paste has stopped waiting, while its transfer still runs.
        var completion: ((Data?) -> Void)?
        init(seq: UInt32, wire: String, completion: @escaping (Data?) -> Void) {
            (self.seq, self.wire, self.completion) = (seq, wire, completion)
        }
    }
    private let fetchLock = NSLock()
    private var pendingFetches: [UInt32: PendingFetch] = [:]
    /// Finished transfers whose paste had stopped waiting. The next paste of the same host offer
    /// takes their bytes; they go when that offer does.
    private var late: [PendingFetch] = []
    /// The host offer to place again at the next poll (0 = none).
    private var missedSeq: UInt32 = 0
    /// The newest offer placed again without any bytes for it (0 = none).
    private var placedAgain: UInt32 = 0
    #if os(macOS)
    /// When a paste's wait last ran out (system uptime).
    private var missedAt = -TimeInterval.infinity
    #endif
    /// Fires the deadline that keeps a blocked paste from waiting forever on a host that went
    /// quiet mid-transfer.
    private let deadlines = DispatchQueue(label: "io.unom.punktfunk.clipboard.deadline")
    /// Serves host pastes off the drain thread where a pasteboard read can await a user decision
    /// (iOS's paste permission alert) — the drain thread must keep running, it is the one that
    /// would deliver the host's cancel.
    private let serves = DispatchQueue(label: "io.unom.punktfunk.clipboard.serve")
    /// Runs `pull` off the drain thread, which delivers the bytes it waits for.
    private let pulls = DispatchQueue(label: "io.unom.punktfunk.clipboard.pull")
    /// Reads copied files' URLs off the drain thread: macOS can ask the person first.
    private let fileReads = DispatchQueue(label: "io.unom.punktfunk.clipboard.files")

    private final class Flag: @unchecked Sendable {
        private let lock = NSLock()
        private var value = false
        func raise() {
            lock.lock()
            value = true
            lock.unlock()
        }
        var isRaised: Bool {
            lock.lock()
            defer { lock.unlock() }
            return value
        }
        /// Read-and-clear, for the one-shot "check the pasteboard now" nudge.
        func take() -> Bool {
            lock.lock()
            defer { lock.unlock() }
            let was = value
            value = false
            return was
        }
    }
    private let stopped = Flag()
    /// While held, no local copy is announced and no host offer is placed; a copy made meanwhile
    /// goes out once the hold ends. A split window holds every side's but the keyboard side's.
    private let held = OSAllocatedUnfairLock(initialState: false)
    /// Raised by the activation observer, taken by the drain loop: the user may have copied
    /// elsewhere and is coming back to paste — announce now rather than waiting out the poll.
    private let checkNow = Flag()
    private let drainDone = DispatchSemaphore(value: 0)
    /// The syncs between `start` and `stop`, for a quit of the app.
    private static let running = OSAllocatedUnfairLock(initialState: [ClipboardSync]())

    /// `host` is the host's name, as the person sees it.
    public convenience init(connection: PunktfunkConnection, host: String) {
        #if os(macOS)
        let copies = ShownCopies(connection: connection, host: host)
        #else
        let copies: (any CopyShow)? = nil
        #endif
        self.init(wire: connection, pasteboard: SystemPasteboard(), copies: copies)
    }

    init(
        wire: any ClipboardWire, pasteboard: any ClipboardPasteboard, copies: (any CopyShow)? = nil
    ) {
        self.connection = wire
        self.pasteboard = pasteboard
        self.copies = copies
        super.init()
    }

    // MARK: - Lifecycle

    /// Enable sync with the host and start the drain thread. The host answers the enable with a
    /// `.state` event (surfaced via `onState`) — `BACKEND_UNAVAILABLE` et al. arrive there.
    public func start() {
        let fresh = Self.running.withLock { all in
            defer { if !all.contains(self) { all.append(self) } }
            return !all.contains(self)
        }
        guard fresh else { return }
        ask()
        // Baseline: whatever is on the pasteboard when sync starts is announced immediately, and
        // wins over what the host's clipboard holds (`isFromBefore`) — the "copy first, then
        // connect and paste" flow must work.
        stateLock.lock()
        lastSeenChangeCount = -1
        stateLock.unlock()
        pasteboard.startObserving(onActivate: { [checkNow] in checkNow.raise() })
        let thread = Thread { [weak self] in self?.drain() }
        thread.name = "punktfunk-clipboard"
        thread.qualityOfService = .utility
        thread.start()
    }

    /// Ask the host to share. A host that refused is asked once more. Its answer arrives as a
    /// `.state` event.
    public func ask() { connection.clipControl(enabled: true, files: pasteboard.offersFiles) }

    /// Hold the clipboard (`true`) or share it again (`false`), without telling the host.
    public func hold(_ on: Bool) {
        held.withLock { $0 = on }
    }

    /// Disable sync and join the drain thread. Called off-main before `connection.close()` (the
    /// same discipline as the audio/feedback drains). The drain holds the sync for its loop, so
    /// only this or the connection closing ends it: dropping the sync does not.
    ///
    /// The newest host copy gets a moment to arrive: the user leaving the stream to paste it is what
    /// ends the session. A promise of it becomes those bytes. It is cleared when none came, and for
    /// copied files, because after this returns nothing can answer it.
    public func stop() {
        let runs = Self.running.withLock { all in
            defer { all.removeAll { $0 === self } }
            return all.contains(self)
        }
        guard runs else { return }
        pasteboard.stopObserving()
        // Before anything is torn down — the drain thread has to still be running to deliver the
        // chunks, and the connection still open to carry the fetch.
        let pulled = DispatchSemaphore(value: 0)
        pulls.async { pulled.signal() }
        if !stopped.isRaised { _ = pulled.wait(timeout: .now() + Self.teardownTimeout) }
        let promise = stateLock.withLock { promised }
        let kept = promise.map { bytes(of: $0.seq, $0.kinds, within: Self.teardownTimeout) } ?? []
        connection.clipControl(enabled: false, files: false)
        stopped.raise()
        drainDone.wait()
        // Fail every paste still blocked on us so nothing waits out its timeout against a dead
        // session.
        settleAll(nil)
        pulls.sync {} // a pull cut short places what it has
        stateLock.withLock {
            if let last = promised {
                let whole = last.seq == promise?.seq && !kept.isEmpty
                own(whole ? pasteboard.installResolved(kept) : pasteboard.clear())
            }
            installedRemote = nil
        }
        copies?.stop()
    }

    /// The host copy this pasteboard still promises. Under `stateLock`.
    private var promised: (seq: UInt32, kinds: [PunktfunkConnection.ClipKind], files: [URL])? {
        pasteboard.takesPromises && pasteboard.changeCount == ownedChangeCount
            ? installedRemote : nil
    }

    /// Makes the system's settings list the switch that `onFilesOff` is about, while they are open.
    public func offerFilesSwitch() async { await copies?.offerSwitch() }

    #if os(macOS)
    /// Stops every sync as the app quits, while the connections are still up.
    public static func stopAll() { running.withLock { $0 }.forEach { $0.stop() } }

    /// Takes the host's files off this Mac as the app quits, and waits for it: a `stop` does not.
    public static func quit() { ShownCopies.quit() }
    #endif

    private func drain() {
        var lastAnnounceCheck = -Double.infinity // monotonic: a clock step can't stall the poll
        // Ahead of the host's answer, which brings its own copy.
        if !held.withLock({ $0 }) { announceIfChanged() }
        while !stopped.isRaised {
            placeShownFiles()
            // Drain events (bounded burst so a chatty host can't starve the announce poll).
            var drained = 0
            while drained < 32, !stopped.isRaised {
                let ev: PunktfunkConnection.ClipEvent?
                do {
                    ev = try connection.nextClipboard(timeoutMs: drained == 0 ? 200 : 0)
                } catch {
                    stopped.raise() // session closed
                    break
                }
                guard let ev else { break }
                drained += 1
                handle(ev)
            }
            let now = ProcessInfo.processInfo.systemUptime
            if !held.withLock({ $0 }),
                now - lastAnnounceCheck >= Self.announceInterval || checkNow.take()
            {
                lastAnnounceCheck = now
                placeAgain()
                announceIfChanged()
            }
        }
        drainDone.signal()
    }

    // MARK: - Local copy → host (announce)

    /// Announce the local pasteboard's format list when it changed, skipping our own writes and
    /// concealed/transient pasteboards. Runs on the drain thread.
    private func announceIfChanged() {
        stateLock.lock()
        // Under the lock: `pull` writes the pasteboard from another thread.
        let count = pasteboard.changeCount
        guard count != lastSeenChangeCount else {
            stateLock.unlock()
            return
        }
        lastSeenChangeCount = count
        guard count != ownedChangeCount else {
            stateLock.unlock() // our own write (a remote offer) — never echo
            return
        }
        installedRemote = nil // a local copy, or another session's host, replaced the offer
        stateLock.unlock()
        guard count != Self.hostWrite.withLock({ $0 }) else { return }

        copiedHere = false
        guard let kinds = pasteboard.offerKinds else { return } // concealed — never announced
        let files = pasteboard.offersFiles && connection.fileRefusal == nil
            && pasteboard.typeIdentifiers.contains(ClipboardFormats.fileURL)
        copiedHere = files || !kinds.isEmpty
        guard files else {
            offer(kinds, files: [], of: count)
            return
        }
        fileReads.async { [weak self] in
            guard let self else { return }
            let files = pasteboard.fileURLs
            // A copy made during the read may be concealed. The next poll sees it.
            guard !stopped.isRaised, pasteboard.changeCount == count else { return }
            offer(kinds, files: files, of: count)
        }
    }

    /// Tell the host of the copy at change count `count`, unless a newer one was seen. Its
    /// `files` are named to the core first, so it can answer for them once the host hears of
    /// the offer. No `kinds` and no `files` means the pasteboard holds nothing we sync, and
    /// clears the host side: the first offer has nothing there to clear. One lock spans both
    /// sends: a file read can end as the drain offers.
    private func offer(_ kinds: [PunktfunkConnection.ClipKind], files: [URL], of count: Int) {
        stateLock.lock()
        defer { stateLock.unlock() }
        guard count == lastSeenChangeCount, offerSeq != 0 || !kinds.isEmpty || !files.isEmpty
        else { return }
        offerSeq &+= 1
        var kinds = kinds
        if !files.isEmpty, connection.clipFiles(seq: offerSeq, paths: files.map(\.path)) {
            kinds.append(PunktfunkConnection.ClipKind(mime: ClipboardFormats.files))
        }
        offeredFiles = files
        connection.clipOffer(seq: offerSeq, kinds: kinds)
    }

    // MARK: - Event handling (drain thread)

    private func handle(_ ev: PunktfunkConnection.ClipEvent) {
        switch ev {
        case let .state(enabled, policy, reason):
            if enabled { sharedAt = ProcessInfo.processInfo.systemUptime }
            if wish.answered(enabled: enabled) {
                stateLock.lock()
                lastSeenChangeCount = -1
                stateLock.unlock()
            }
            if let onState {
                DispatchQueue.main.async { onState(enabled, policy, reason) }
            }
        case let .remoteOffer(seq, kinds):
            if !held.withLock({ $0 }), !isFromBefore() {
                installRemoteOffer(seq: seq, kinds: kinds)
            }
        case let .fetchRequest(reqId, seq, _, mime):
            serves.async { [weak self] in self?.serveFetch(reqId: reqId, seq: seq, mime: mime) }
        case let .data(xferId, chunk, last):
            fetchLock.lock()
            pendingFetches[xferId]?.buffer.append(chunk)
            let overrun = (pendingFetches[xferId]?.buffer.count ?? 0) > Self.maxTransferBytes
            // Past the ceiling this is not a clipboard item any more — drop it rather than let
            // the host decide how much of this device's memory to take.
            let finished = (last || overrun) ? pendingFetches.removeValue(forKey: xferId) : nil
            if let finished { noteMiss(finished, complete: !overrun) }
            fetchLock.unlock()
            if overrun {
                connection.clipCancel(id: xferId)
                finished?.completion?(nil)
                return
            }
            // Outside the lock: a completion may start the next fetch (or wake a thread that will).
            if let finished {
                finished.completion?(finished.buffer)
            }
        case let .cancelled(id), let .error(id, _):
            settle(id, nil)
        }
    }

    // MARK: - Host copy → local (lazy placement + paste-time fetch)

    /// Whether the offer that just came is what the host's clipboard held before it shared, while
    /// this device holds a copy of its own. That copy stays: the host's apps paste it, and the
    /// host lets go of the older one.
    private func isFromBefore() -> Bool {
        ProcessInfo.processInfo.systemUptime - sharedAt < Self.hostStart && copiedHere
            && stateLock.withLock { pasteboard.changeCount } != Self.hostWrite.withLock { $0 }
    }

    /// Place the host's offer. Copied files follow once the system shows them; until then a paste
    /// gets the offer's other formats.
    private func installRemoteOffer(seq: UInt32, kinds: [PunktfunkConnection.ClipKind]) {
        if !pasteboard.takesPromises {
            // The pull of an older copy ends.
            for id in fetchLock.withLock({ Array(pendingFetches.keys) }) where settle(id, nil) {
                connection.clipCancel(id: id)
            }
            if !ClipboardFormats.placeableUtis(for: kinds).isEmpty {
                stateLock.withLock {
                    // What is here now is older than the host's copy, so it is not announced.
                    lastSeenChangeCount = pasteboard.changeCount
                    newestRemote = (seq, kinds, lastSeenChangeCount)
                }
                pulls.async { [weak self] in self?.pull(seq: seq, kinds: kinds) }
                return
            }
        }
        stateLock.withLock {
            shownFiles = []
            place(seq: seq, kinds: kinds)
        }
        guard kinds.contains(where: { $0.mime == ClipboardFormats.files }) else { return }
        copies?.show(seq) { [weak self] shown in
            guard let self else { return }
            switch shown {
            case .files(let urls):
                stateLock.withLock {
                    if self.newestRemote?.seq == seq { self.shownFiles = urls }
                }
            case .off: DispatchQueue.main.async { self.onFilesOff?() }
            }
        }
    }

    /// Place the files the system now shows, unless either side has copied something since.
    private func placeShownFiles() {
        stateLock.lock()
        defer { stateLock.unlock() }
        let files = shownFiles
        shownFiles = []
        guard !files.isEmpty, !held.withLock({ $0 }),
            let newest = newestRemote, newest.count == pasteboard.changeCount
        else { return }
        place(seq: newest.seq, kinds: newest.kinds, files: files)
    }

    /// Note the pasteboard write that led to change count `count` as this app's. Under `stateLock`.
    private func own(_ count: Int) {
        ownedChangeCount = count
        lastSeenChangeCount = count
        Self.hostWrite.withLock { $0 = count }
    }

    /// Place a pasteboard item advertising the host's formats, each backed by a lazy provider —
    /// bytes cross only when a local app pastes — and `files` with it. Without anything to place,
    /// as when the host cleared its clipboard, drop our item if it's still current. On the drain
    /// thread, under `stateLock`.
    private func place(
        seq: UInt32, kinds: [PunktfunkConnection.ClipKind], files: [URL] = []
    ) {
        let before = pasteboard.changeCount
        let utis = ClipboardFormats.placeableUtis(for: kinds)
        guard !utis.isEmpty || !files.isEmpty else {
            let owned = installedRemote != nil && before == ownedChangeCount
            installedRemote = nil
            newestRemote = (seq, kinds, before)
            guard owned else { return }
            let after = pasteboard.clear()
            newestRemote = (seq, kinds, after)
            own(after)
            return
        }
        let fetch: ClipboardFetch = { [weak self] wire, done in
            guard let self else {
                done(nil)
                return
            }
            self.fetch(seq: seq, wire: wire, completion: done)
        }
        let after = files.isEmpty
            ? pasteboard.installLazy(utis: utis, fetch: fetch)
            : pasteboard.installFiles(files, utis: utis, fetch: fetch)
        installedRemote = (seq, kinds, files)
        newestRemote = (seq, kinds, after)
        // Only claim the pasteboard if the write actually landed. Recording a change count we did
        // not cause is the one bookkeeping mistake with no recovery: the announce poll would read
        // the user's own next copy as our echo and never tell the host about it again.
        if after != before { own(after) }
    }

    /// Start pulling one wire format of host offer `seq`. `completion` runs exactly once — with
    /// the bytes, or with nil on a stale offer, a timeout, a cancel, or a closing session. On a Mac
    /// no format is pulled twice at once, nor again when its bytes came too late for their paste.
    private func fetch(seq: UInt32, wire: String, completion: @escaping (Data?) -> Void) {
        fetchLock.lock()
        #if os(macOS)
        if let kept = late.first(where: { $0.seq == seq && $0.wire == wire }) {
            fetchLock.unlock()
            completion(kept.buffer)
            return
        }
        // macOS asks for a missed format again only once the offer is placed again. When another
        // format's end caused that, the transfer of this one can still run.
        if let (xferId, running) = pendingFetches
            .first(where: { $0.value.seq == seq && $0.value.wire == wire })
        {
            let earlier = running.completion
            running.completion = {
                earlier?($0)
                completion($0)
            }
            fetchLock.unlock()
            limitWait(for: xferId)
            return
        }
        #endif
        guard !stopped.isRaised,
            let xferId = connection.clipFetch(seq: seq, mime: wire, fileIndex: .max)
        else {
            fetchLock.unlock()
            completion(nil)
            return
        }
        pendingFetches[xferId] = PendingFetch(seq: seq, wire: wire, completion: completion)
        fetchLock.unlock()
        #if os(macOS)
        if pasteboard.takesPromises { limitWait(for: xferId) }
        #endif
        deadlines.asyncAfter(deadline: .now() + Self.fetchTimeout) { [weak self] in
            guard let self, self.settle(xferId, nil) else { return }
            self.connection.clipCancel(id: xferId)
        }
    }

    #if os(macOS)
    /// End a paste's wait after `blockedWait`. The transfer runs on. An app that got nothing asks
    /// for its next format within milliseconds: the same paste, so that ask gets a short wait,
    /// enough for a host that answers.
    private func limitWait(for xferId: UInt32) {
        let sinceMiss = ProcessInfo.processInfo.systemUptime - fetchLock.withLock { missedAt }
        let limit = sinceMiss > 0.5 ? Self.blockedWait : 0.25
        deadlines.asyncAfter(deadline: .now() + limit) { [weak self] in
            guard let self else { return }
            let waiting = self.fetchLock.withLock {
                let running = self.pendingFetches[xferId]
                defer { running?.completion = nil }
                if running?.completion != nil {
                    self.missedAt = ProcessInfo.processInfo.systemUptime
                }
                return running?.completion
            }
            waiting?(nil)
        }
    }
    #endif

    /// Have the offer of `ended` placed again if its paste had stopped waiting: with the bytes of
    /// a `complete` transfer, or once per offer without any. A clipboard manager reads every new
    /// pasteboard at once, and each read of a stalled host blocks the main thread. Under
    /// `fetchLock`.
    private func noteMiss(_ ended: PendingFetch, complete: Bool) {
        guard ended.completion == nil, complete || ended.seq > placedAgain else { return }
        if complete { late.append(ended) } else { placedAgain = ended.seq }
        missedSeq = max(missedSeq, ended.seq)
    }

    /// Place an offer again after a paste of it ran out of time. macOS never asks again for a
    /// format that gave a paste nothing, so without this the same copy stays dead. An offer that
    /// a newer copy replaced is left alone, and its late bytes are freed. Waits for a paste that
    /// is still being answered.
    private func placeAgain() {
        fetchLock.lock()
        let busy = pendingFetches.values.contains { $0.completion != nil }
        guard !busy, missedSeq != 0 || !late.isEmpty else {
            fetchLock.unlock()
            return
        }
        let missed = missedSeq
        missedSeq = 0
        fetchLock.unlock()
        stateLock.lock()
        defer { stateLock.unlock() }
        let offer = pasteboard.changeCount == ownedChangeCount ? installedRemote : nil
        fetchLock.withLock { late.removeAll { $0.seq != offer?.seq } }
        guard let offer, offer.seq == missed else { return }
        place(seq: offer.seq, kinds: offer.kinds, files: offer.files)
    }

    /// Complete one pending fetch if it hasn't been already. Returns whether this call is the one
    /// that settled it, so a deadline knows whether it still has to cancel the transfer.
    @discardableResult
    private func settle(_ xferId: UInt32, _ data: Data?) -> Bool {
        fetchLock.lock()
        let pending = pendingFetches.removeValue(forKey: xferId)
        if let pending { noteMiss(pending, complete: false) }
        fetchLock.unlock()
        pending?.completion?(data)
        return pending != nil
    }

    private func settleAll(_ data: Data?) {
        fetchLock.lock()
        let all = pendingFetches
        pendingFetches.removeAll()
        late.removeAll()
        fetchLock.unlock()
        for (_, pending) in all {
            pending.completion?(data)
        }
    }

    // MARK: - Pulling a host copy (iOS)

    /// Pull the host's copy `seq` and place its bytes, unless either side copies something newer
    /// first. A format that does not come in time is left out. On `pulls`, never the drain thread:
    /// that one delivers what this waits for.
    private func pull(seq: UInt32, kinds: [PunktfunkConnection.ClipKind]) {
        let items = bytes(of: seq, kinds, within: Self.fetchTimeout)
        stateLock.withLock {
            guard !items.isEmpty, isNewest(seq), !held.withLock({ $0 }) else { return }
            let before = pasteboard.changeCount
            let after = pasteboard.installResolved(items)
            guard after != before else { return } // as in `place`
            installedRemote = (seq, kinds, [])
            newestRemote = (seq, kinds, after)
            own(after)
        }
    }

    /// The bytes of host copy `seq`, a format at a time, until either side copies something newer.
    /// None of a copy of files: its text is their paths on the host.
    private func bytes(
        of seq: UInt32, _ kinds: [PunktfunkConnection.ClipKind], within limit: TimeInterval
    ) -> [(uti: String, data: Data)] {
        if pasteboard.takesPromises, kinds.contains(where: { $0.mime == ClipboardFormats.files }) {
            return []
        }
        let deadline = Date().addingTimeInterval(limit)
        var items: [(uti: String, data: Data)] = []
        var room = Self.maxTransferBytes
        for kind in kinds {
            guard let uti = ClipboardFormats.uti(forWire: kind.mime) else { continue }
            let left = deadline.timeIntervalSinceNow
            guard left > 0, stateLock.withLock({ isNewest(seq) }) else { break }
            let box = ClipboardResultBox()
            fetch(seq: seq, wire: kind.mime) { box.settle($0) }
            guard let data = box.wait(timeout: left), data.count <= room else { continue }
            room -= data.count
            items.append((uti, data))
        }
        return items
    }

    /// Whether neither side has copied anything since the host's offer `seq`. Under `stateLock`.
    private func isNewest(_ seq: UInt32) -> Bool {
        newestRemote?.seq == seq && newestRemote?.count == pasteboard.changeCount
    }

    // MARK: - Host paste of our data (serve)

    /// Answer a host paste of our offered data from the live pasteboard. A stale `seq` (the local
    /// clipboard changed since that announce) is cancelled — never serve mismatched bytes.
    ///
    /// Runs on `serves`, not the drain thread: reading the pasteboard can block on a user decision
    /// (iOS's paste permission alert), and the drain thread has to stay live throughout. The
    /// pasteboard and the session can both change under that wait, so both are checked again
    /// once the read returns.
    private func serveFetch(reqId: UInt32, seq: UInt32, mime: String) {
        stateLock.lock()
        let count = pasteboard.changeCount
        // `installedRemote == nil` matters: installing the HOST's offer on our own pasteboard
        // updates the change count too, so without it a fetch for our promise would be served by
        // reading that promise — which fetches back from the host and blocks this queue on it.
        let fresh = seq == offerSeq && count == lastSeenChangeCount && installedRemote == nil
        stateLock.unlock()
        guard fresh, !stopped.isRaised,
              let data = pasteboard.read(wire: mime, unchangedSince: count),
              !stopped.isRaised, data.count <= Self.maxTransferBytes
        else {
            connection.clipCancel(id: reqId)
            return
        }
        var offset = 0
        while offset < data.count {
            let end = min(offset + Self.serveChunk, data.count)
            connection.clipServe(
                reqId: reqId, data: data.subdata(in: offset..<end), last: end == data.count)
            offset = end
        }
        if data.isEmpty {
            connection.clipServe(reqId: reqId, data: Data(), last: true)
        }
    }
}
#endif
