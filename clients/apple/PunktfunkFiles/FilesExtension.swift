// Shows the host's copied files to macOS as files (design/clipboard-and-file-transfer.md §8.5).

import FileProvider
import Foundation
import PunktfunkShared
import UniformTypeIdentifiers

/// One copy of the host's, as a folder macOS can paste from.
///
/// macOS asks for names when it lists a folder and for a file's bytes when something opens the
/// file. The app holds the session, so each question goes to the app. A copy never changes and
/// takes no changes.
@objc(FilesExtension)
final class FilesExtension: NSObject, NSFileProviderReplicatedExtension, NSFileProviderServicing {
    private let domain: NSFileProviderDomain
    private let link: AppLink
    private let names: ItemNames
    private let listing: CopyListing

    required init(domain: NSFileProviderDomain) {
        self.domain = domain
        names = ItemNames(domain: domain.identifier.rawValue)
        let link = AppLink(domain: domain.identifier.rawValue)
        self.link = link
        listing = CopyListing { path, answer in
            link.holder({ answer(nil) }) { holder in
                holder.list(path) { data in
                    answer(data.flatMap { try? JSONDecoder().decode([CopiedItem].self, from: $0) })
                }
            }
        }
        super.init()
    }

    func invalidate() { link.close() }

    func supportedServiceSources(
        for itemIdentifier: NSFileProviderItemIdentifier,
        completionHandler: @escaping ([NSFileProviderServiceSource]?, Error?) -> Void
    ) -> Progress {
        completionHandler([link], nil)
        return Progress()
    }

    func item(
        for identifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest,
        completionHandler: @escaping (NSFileProviderItem?, Error?) -> Void
    ) -> Progress {
        guard let path = names.path(identifier) else {
            completionHandler(nil, NSFileProviderError(.noSuchItem))
            return Progress()
        }
        guard !path.isEmpty else {
            completionHandler(names.item(path, FileItem.root), nil)
            return Progress()
        }
        listing.item(path) { [names] found in
            switch found {
            case .none: completionHandler(nil, NSFileProviderError(.serverUnreachable))
            case .some(.none): completionHandler(nil, NSFileProviderError(.noSuchItem))
            case .some(.some(let item)): completionHandler(names.item(path, item), nil)
            }
        }
        return Progress()
    }

    func fetchContents(
        for itemIdentifier: NSFileProviderItemIdentifier,
        version requestedVersion: NSFileProviderItemVersion?, request: NSFileProviderRequest,
        completionHandler: @escaping (URL?, NSFileProviderItem?, Error?) -> Void
    ) -> Progress {
        let whole = Progress(totalUnitCount: 1)
        guard let path = names.path(itemIdentifier), !path.isEmpty else {
            completionHandler(nil, nil, NSFileProviderError(.noSuchItem))
            return whole
        }
        link.holder({ completionHandler(nil, nil, NSFileProviderError(.serverUnreachable)) }) { holder in
            // The system may have cancelled while the app was connecting.
            guard !whole.isCancelled else {
                completionHandler(nil, nil, CocoaError(.userCancelled))
                return
            }
            let read = holder.read(path) { [self] name, end in
                do {
                    guard let name else {
                        throw end == .cancelled
                            ? CocoaError(.userCancelled) : NSFileProviderError(.serverUnreachable)
                    }
                    let (file, item) = try take(name, of: path)
                    completionHandler(file, item, nil)
                } catch {
                    completionHandler(nil, nil, error)
                }
            }
            whole.addChild(read, withPendingUnitCount: 1)
        }
        return whole
    }

    /// Moves the file `name` out of the app's inbox, to where macOS takes it from. The host may
    /// have a folder at `path` by now, which is no file's contents.
    private func take(_ name: String, of path: String) throws -> (URL, FileItem) {
        guard let from = link.inbox?.appendingPathComponent(name),
              let manager = NSFileProviderManager(for: domain)
        else { throw NSFileProviderError(.serverUnreachable) }
        let file = try manager.temporaryDirectoryURL().appendingPathComponent(name)
        try FileManager.default.moveItem(at: from, to: file)
        let found = try file.resourceValues(
            forKeys: [.isRegularFileKey, .fileSizeKey, .contentModificationDateKey])
        guard found.isRegularFile == true else {
            try? FileManager.default.removeItem(at: file)
            throw NSFileProviderError(.noSuchItem)
        }
        let item = CopiedItem(
            name: CopyListing.split(path).name, folder: false, size: UInt64(found.fileSize ?? 0))
        return (file, names.item(path, item, modified: found.contentModificationDate))
    }

    func enumerator(
        for containerItemIdentifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest
    ) throws -> NSFileProviderEnumerator {
        FolderEnumerator(of: names.path(containerItemIdentifier), names, listing)
    }

    // MARK: A copy takes no changes

    func createItem(
        basedOn itemTemplate: NSFileProviderItem, fields: NSFileProviderItemFields,
        contents url: URL?, options: NSFileProviderCreateItemOptions,
        request: NSFileProviderRequest,
        completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void
    ) -> Progress {
        completionHandler(nil, [], false, CocoaError(.fileWriteNoPermission))
        return Progress()
    }

    func modifyItem(
        _ item: NSFileProviderItem, baseVersion version: NSFileProviderItemVersion,
        changedFields: NSFileProviderItemFields, contents newContents: URL?,
        options: NSFileProviderModifyItemOptions, request: NSFileProviderRequest,
        completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void
    ) -> Progress {
        completionHandler(nil, [], false, CocoaError(.fileWriteNoPermission))
        return Progress()
    }

    func deleteItem(
        identifier: NSFileProviderItemIdentifier, baseVersion version: NSFileProviderItemVersion,
        options: NSFileProviderDeleteItemOptions, request: NSFileProviderRequest,
        completionHandler: @escaping (Error?) -> Void
    ) -> Progress {
        completionHandler(CocoaError(.fileWriteNoPermission))
        return Progress()
    }
}

/// The app's connection to the extension of one copy.
private final class AppLink: NSObject, NSFileProviderServiceSource, NSXPCListenerDelegate, CopyReader {
    /// How long a question waits for the app to connect. The app answers `CopyLink.wanted` at
    /// once, so one that doesn't is gone.
    private static let patience: TimeInterval = 5

    private let domain: String
    private let listener = NSXPCListener.anonymous()
    private let questions = DispatchQueue(label: "io.unom.punktfunk.files.questions", attributes: .concurrent)
    private let connected = NSCondition()
    private var connection: NSXPCConnection?

    init(domain: String) {
        self.domain = domain
        super.init()
        listener.delegate = self
        listener.resume()
    }

    func close() { listener.invalidate() }

    var serviceName: NSFileProviderServiceName { NSFileProviderServiceName(CopyLink.service) }

    /// Only the app this extension belongs to may connect.
    var isRestricted: Bool { true }

    func makeListenerEndpoint() throws -> NSXPCListenerEndpoint { listener.endpoint }

    func listener(_ listener: NSXPCListener, shouldAcceptNewConnection new: NSXPCConnection) -> Bool {
        new.exportedInterface = NSXPCInterface(with: CopyReader.self)
        new.exportedObject = self
        new.remoteObjectInterface = NSXPCInterface(with: CopyHolder.self)
        new.invalidationHandler = { [weak self, weak new] in
            guard let self else { return }
            connected.withLock { if self.connection === new { self.connection = nil } }
        }
        connected.withLock {
            connection = new
            connected.broadcast()
        }
        new.resume()
        return true
    }

    func greet(_ reply: @escaping () -> Void) { reply() }

    /// Where the connected app process leaves the files it read.
    var inbox: URL? {
        connected.withLock { connection }.flatMap { CopyLink.inbox($0.processIdentifier) }
    }

    /// Runs `ask`, which sends the app one message, or `failed` when the app can't be reached. XPC
    /// runs `failed` in place of the message's reply when the app goes away before it answers.
    func holder(_ failed: @escaping () -> Void, _ ask: @escaping (CopyHolder) -> Void) {
        questions.async { [self] in
            let proxy = wait()?.remoteObjectProxyWithErrorHandler { _ in failed() }
            guard let holder = proxy as? CopyHolder else { return failed() }
            ask(holder)
        }
    }

    private func wait() -> NSXPCConnection? {
        connected.withLock {
            let end = Date(timeIntervalSinceNow: Self.patience)
            if connection == nil { CopyLink.want(domain) }
            while connection == nil {
                if !connected.wait(until: end) { return nil }
            }
            return connection
        }
    }
}

/// What macOS calls the items of one copy.
private struct ItemNames {
    let domain: String

    /// The path an identifier stands for, or nil for the trash and other places a copy lacks.
    func path(_ identifier: NSFileProviderItemIdentifier) -> String? {
        identifier == .rootContainer ? "" : CopyLink.path(identifier.rawValue, in: domain)
    }

    private func identifier(_ path: String) -> NSFileProviderItemIdentifier {
        guard !path.isEmpty, let sealed = try? CopyLink.identifier(path, in: domain)
        else { return .rootContainer }
        return NSFileProviderItemIdentifier(sealed)
    }

    func item(_ path: String, _ item: CopiedItem, modified: Date? = nil) -> FileItem {
        FileItem(
            item, identifier(path), in: identifier(CopyListing.split(path).folder),
            modified: modified)
    }
}

/// A file or folder of a copy.
private final class FileItem: NSObject, NSFileProviderItem {
    static let root = CopiedItem(name: "Punktfunk", folder: true, size: 0)

    private let item: CopiedItem
    let itemIdentifier: NSFileProviderItemIdentifier
    let parentItemIdentifier: NSFileProviderItemIdentifier
    let contentModificationDate: Date?

    init(
        _ item: CopiedItem, _ identifier: NSFileProviderItemIdentifier,
        in parent: NSFileProviderItemIdentifier, modified: Date?
    ) {
        self.item = item
        (itemIdentifier, parentItemIdentifier) = (identifier, parent)
        contentModificationDate = modified
    }

    var filename: String { item.name }
    var contentType: UTType {
        item.folder
            ? .folder : UTType(filenameExtension: (item.name as NSString).pathExtension) ?? .data
    }
    var capabilities: NSFileProviderItemCapabilities {
        item.folder ? [.allowsReading, .allowsContentEnumerating] : .allowsReading
    }
    /// A pasted file keeps these, so it is writable. No file from the host is executable.
    var fileSystemFlags: NSFileProviderFileSystemFlags {
        item.folder ? [.userReadable, .userWritable, .userExecutable] : [.userReadable, .userWritable]
    }
    /// Marks it as a download, so macOS checks a program before it first opens. macOS takes the
    /// mark because `Info.plist` names it.
    var extendedAttributes: [String: Data] { ["com.apple.quarantine": Self.mark] }
    /// The flags of a download, the time in hex and who brought it.
    private static let mark = Data(
        "0081;\(String(Int(Date().timeIntervalSince1970), radix: 16));Punktfunk;".utf8)
    var documentSize: NSNumber? { item.folder ? nil : NSNumber(value: item.size) }
    var itemVersion: NSFileProviderItemVersion {
        NSFileProviderItemVersion(contentVersion: Data([1]), metadataVersion: Data([1]))
    }
}

/// Lists one folder of a copy, whole.
private final class FolderEnumerator: NSObject, NSFileProviderEnumerator {
    /// Items one call hands over: macOS allows about a hundred times its suggested page.
    private static let batch = 1000
    private let path: String?
    private let names: ItemNames
    private let listing: CopyListing

    init(of path: String?, _ names: ItemNames, _ listing: CopyListing) {
        (self.path, self.names, self.listing) = (path, names, listing)
    }

    func invalidate() {}

    func enumerateItems(
        for observer: NSFileProviderEnumerationObserver, startingAt page: NSFileProviderPage
    ) {
        // The working set and the trash of a copy are empty.
        guard let path else { return observer.finishEnumerating(upTo: nil) }
        listing.items(path) { [names] items in
            guard let items else {
                return observer.finishEnumeratingWithError(NSFileProviderError(.serverUnreachable))
            }
            for start in stride(from: 0, to: items.count, by: Self.batch) {
                observer.didEnumerate(
                    items[start..<min(start + Self.batch, items.count)].map {
                        names.item(CopyListing.join(path, $0.name), $0)
                    })
            }
            observer.finishEnumerating(upTo: nil)
        }
    }

    func enumerateChanges(
        for observer: NSFileProviderChangeObserver, from anchor: NSFileProviderSyncAnchor
    ) {
        observer.finishEnumeratingChanges(upTo: anchor, moreComing: false)
    }

    func currentSyncAnchor(completionHandler: @escaping (NSFileProviderSyncAnchor?) -> Void) {
        completionHandler(NSFileProviderSyncAnchor(Data([1])))
    }
}
