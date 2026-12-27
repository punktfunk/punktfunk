// The Mac's drag of files that are being dragged on the host
// (design/clipboard-and-file-transfer.md §9).

#if os(macOS)
import AppKit
import UniformTypeIdentifiers

/// Begins and follows the Mac's drag of the host's files.
///
/// The stream view tells it where the pointer is while the left button is held in the
/// desktop mouse model. Off the picture it asks the host what is dragged there. With
/// files it begins a drag of one promise per item, and a promise is kept by a pull from
/// the host. AppKit sends a view no mouse event while a drag runs: from its begin to its
/// end this object follows the pointer and sends the button's release.
@MainActor
final class DragOutSource: NSObject, NSDraggingSource, NSFilePromiseProviderDelegate {
    /// A pixel of a screen's picture, as an absolute mouse motion carries it.
    struct Point: Equatable {
        var screen: UInt8 = 0
        let x: Int32
        let y: Int32
        let width: UInt32
        let height: UInt32
    }

    /// One promised item: what to pull, and from which drag.
    private struct Promise {
        let seq: UInt32
        let item: PunktfunkConnection.DraggedItem
    }

    /// A promise's completion, which AppKit takes on any thread.
    private struct Done: @unchecked Sendable {
        let call: (Error?) -> Void
    }

    private var out = DragOut()
    private let connection: PunktfunkConnection
    private weak var view: NSView?
    /// The picture pixel under a point of the Mac's screens, nil off every picture.
    private let pictureAt: (NSPoint) -> Point?
    /// Sends an absolute motion, and the left button's release.
    private let move: (Point) -> Void
    private let release: () -> Void
    /// Where the pointer last was on a picture, and the newest drag event: a drag begins
    /// from one.
    private var last: Point?
    private var event: NSEvent?
    private let pulls = OperationQueue()

    init(
        connection: PunktfunkConnection, view: NSView,
        pictureAt: @escaping (NSPoint) -> Point?,
        move: @escaping (Point) -> Void, release: @escaping () -> Void
    ) {
        self.connection = connection
        self.view = view
        self.pictureAt = pictureAt
        self.move = move
        self.release = release
    }

    /// The Mac's drag runs: the button's release is this object's to send.
    var dragging: Bool { out.dragging }

    /// The left button is held and the pointer moved: `point` on a picture, nil off it.
    func held(_ event: NSEvent, at point: Point?) {
        self.event = event
        follow(point)
    }

    /// The left button went up with no drag of the Mac's running.
    func released() {
        out.released()
        event = nil
    }

    private func follow(_ point: Point?) {
        guard let point else {
            out.left(ask: ask)
            return
        }
        last = point
        run(out.returned())
    }

    private func ask() -> UInt32? {
        guard let last else { return nil }
        return connection.dragAsk(
            screen: last.screen, x: UInt32(max(0, last.x)), y: UInt32(max(0, last.y)),
            width: last.width, height: last.height
        ) { [weak self] ask, seq in
            DispatchQueue.main.async {
                guard let self else { return }
                self.run(self.out.answered(ask: ask, seq: seq))
            }
        }
    }

    private func run(_ effects: [DragOut.Effect]) {
        for effect in effects {
            switch effect {
            case .end(let ask, let end): connection.dragEnd(ask: ask, end)
            case .begin(let seq): list(seq)
            case .release: release()
            }
        }
    }

    /// Asks the host for the dragged items' names, off the main thread, then drags them.
    private func list(_ seq: UInt32) {
        let connection = connection
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let items = connection.draggedItems(seq: seq) ?? []
            DispatchQueue.main.async { self?.drag(seq, items) }
        }
    }

    private func drag(_ seq: UInt32, _ items: [PunktfunkConnection.DraggedItem]) {
        // A drag begun after the button went up would never end.
        guard out.begins(seq), !items.isEmpty, let view, let event,
              NSEvent.pressedMouseButtons & 1 != 0
        else {
            run(out.failed())
            return
        }
        let at = view.convert(event.locationInWindow, from: nil)
        let dragged = items.enumerated().map { index, item in
            let type = item.folder
                ? UTType.folder
                : UTType(filenameExtension: (item.name as NSString).pathExtension) ?? .data
            let provider = NSFilePromiseProvider(fileType: type.identifier, delegate: self)
            provider.userInfo = Promise(seq: seq, item: item)
            let dragging = NSDraggingItem(pasteboardWriter: provider)
            // A small stack under the pointer, each icon a step below the one before.
            let step = CGFloat(min(index, 4)) * 4
            dragging.setDraggingFrame(
                NSRect(x: at.x - 16 + step, y: at.y - 16 - step, width: 32, height: 32),
                contents: NSWorkspace.shared.icon(for: type))
            return dragging
        }
        let session = view.beginDraggingSession(with: dragged, event: event, source: self)
        session.animatesToStartingPositionsOnCancelOrFail = false
        DragOut.underWay = true
    }

    // MARK: NSDraggingSource

    func draggingSession(
        _ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext
    ) -> NSDragOperation {
        .copy
    }

    func draggingSession(_ session: NSDraggingSession, movedTo screenPoint: NSPoint) {
        let point = pictureAt(screenPoint)
        follow(point)
        // On the picture the host's own drag goes on under the pointer.
        if let point { move(point) }
    }

    func draggingSession(
        _ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation
    ) {
        DragOut.underWay = false
        event = nil
        run(out.ended(taken: operation != []))
    }

    // MARK: NSFilePromiseProviderDelegate

    nonisolated func filePromiseProvider(
        _ provider: NSFilePromiseProvider, fileNameForType fileType: String
    ) -> String {
        (provider.userInfo as? Promise)?.item.name ?? ""
    }

    nonisolated func operationQueue(for provider: NSFilePromiseProvider) -> OperationQueue {
        pulls
    }

    nonisolated func filePromiseProvider(
        _ provider: NSFilePromiseProvider, writePromiseTo url: URL,
        completionHandler: @escaping (Error?) -> Void
    ) {
        guard let promise = provider.userInfo as? Promise else {
            completionHandler(CocoaError(.fileWriteUnknown))
            return
        }
        Self.pull(promise, to: url, over: connection, done: Done(call: completionHandler))
    }

    /// Copies the promised item from the host to `url`. The copy's progress is published
    /// for `url`, and a cancel of that progress stops the pull.
    private nonisolated static func pull(
        _ promise: Promise, to url: URL, over connection: PunktfunkConnection, done: Done
    ) {
        // The item is pulled into this app's own folder and then moved: one more copy when
        // `url` is on another disk. A pull beside `url` needs the sandbox to grant that folder.
        let scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("drag-\(UUID().uuidString)")
        let part = scratch.appendingPathComponent(promise.item.name)
        do {
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        } catch {
            done.call(error)
            return
        }
        let progress = Progress(totalUnitCount: Int64(clamping: max(1, promise.item.size)))
        progress.kind = .file
        progress.setUserInfoObject(Progress.FileOperationKind.copying, forKey: .fileOperationKindKey)
        progress.setUserInfoObject(url, forKey: .fileURLKey)
        progress.publish()
        let pull = connection.pull(
            seq: promise.seq, path: promise.item.name, to: part,
            progress: { got, total in
                progress.totalUnitCount = Int64(clamping: max(1, total))
                progress.completedUnitCount = Int64(clamping: got)
            },
            done: { end in
                // A move to another disk is a copy: off the thread that drains file events.
                DispatchQueue.global(qos: .utility).async {
                    progress.unpublish()
                    var failure: Error?
                    if case .done = end {
                        do { try FileManager.default.moveItem(at: part, to: url) } catch { failure = error }
                    } else {
                        failure = CocoaError(end == .cancelled ? .userCancelled : .fileWriteUnknown)
                    }
                    try? FileManager.default.removeItem(at: scratch)
                    done.call(failure)
                }
            })
        guard let pull else {
            progress.unpublish()
            try? FileManager.default.removeItem(at: scratch)
            done.call(CocoaError(.fileWriteUnknown))
            return
        }
        progress.cancellationHandler = { connection.cancelSend(pull) }
    }
}
#endif
