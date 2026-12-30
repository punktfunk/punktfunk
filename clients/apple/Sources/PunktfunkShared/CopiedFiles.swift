// The host's copied files on this device, as far as the Mac app and its files extension share it
// (design/clipboard-and-file-transfer.md §8.5).

import Foundation

/// A file or folder the host names: one of its copied or dragged items, or one inside such a
/// folder.
public struct CopiedItem: Codable, Sendable, Equatable {
    public let name: String
    public let folder: Bool
    public let size: UInt64

    public init(name: String, folder: Bool, size: UInt64) {
        self.name = name
        self.folder = folder
        self.size = size
    }

    /// Whether `name`, which the host sent, is one name and no path: this device writes a file
    /// under it. By scalar: a slash with a combining mark after it is no slash `Character`.
    public static func plain(_ name: String) -> Bool {
        !name.isEmpty && name != "." && name != ".."
            && !name.unicodeScalars.contains { $0 == "/" || $0 == "\0" }
    }
}

#if os(macOS)
import CryptoKit
import notify

/// How a file's transfer from the host ended, as the app tells its extension.
@objc public enum CopyReadEnd: Int, Sendable {
    case done, cancelled, lost
}

/// What the app answers its files extension about one copy. A path is `item/sub/…`, and empty for
/// the copied items themselves.
@objc public protocol CopyHolder {
    /// The `[CopiedItem]` of the folder at `path` as JSON, or nil when the host doesn't tell.
    func list(_ path: String, reply: @escaping (Data?) -> Void)
    /// Copies the file at `path` from the host. The reply names it in `CopyLink.inbox`, and the
    /// extension takes it from there. A cancel of the progress stops the transfer.
    func read(_ path: String, reply: @escaping (_ name: String?, _ end: CopyReadEnd) -> Void) -> Progress
}

/// What the files extension answers the app. An XPC connection reaches the other side with its
/// first message only, so the app greets.
@objc public protocol CopyReader {
    func greet(_ reply: @escaping () -> Void)
}

/// Where the app and its files extension meet.
///
/// macOS runs the extension, which asks the app about the host's copy. Only the app can open the
/// connection, and macOS may restart the extension at any time, so an extension without one posts
/// `wanted` and waits for the app to connect.
public enum CopyLink {
    public static let service = "io.unom.punktfunk.files.copy"

    /// The Darwin notification for the copy in the File Provider domain `domain`.
    public static func wanted(_ domain: String) -> String { "\(service).\(domain)" }

    public static func want(_ domain: String) { notify_post(wanted(domain)) }

    /// The File Provider identifier of the item at `path` in `domain`, the same each time. macOS
    /// writes identifiers to its logs but not the domain's, so that seals the path.
    public static func identifier(_ path: String, in domain: String) throws -> String {
        let (key, path) = (key(domain), Data(path.utf8))
        let nonce = Data(HMAC<SHA256>.authenticationCode(for: path, using: key)).prefix(12)
        let sealed = try AES.GCM.seal(path, using: key, nonce: AES.GCM.Nonce(data: nonce))
        return (nonce + sealed.ciphertext + sealed.tag).base64EncodedString()
    }

    /// The path an identifier of `domain` stands for, or nil when it is none of a copied item.
    public static func path(_ identifier: String, in domain: String) -> String? {
        guard let bytes = Data(base64Encoded: identifier),
              let sealed = try? AES.GCM.SealedBox(combined: bytes),
              let path = try? AES.GCM.open(sealed, using: key(domain))
        else { return nil }
        return String(data: path, encoding: .utf8)
    }

    private static func key(_ domain: String) -> SymmetricKey {
        SymmetricKey(data: SHA256.hash(data: Data(domain.utf8)))
    }

    /// The folder of the app group in which the app process `pid` leaves files for the extension.
    public static func inbox(_ pid: Int32) -> URL? {
        inboxes?.appendingPathComponent(String(pid), isDirectory: true)
    }

    /// The folder that holds each process's inbox.
    public static var inboxes: URL? {
        FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: AppGroup.suiteName)?
            .appendingPathComponent("Library/Caches/CopiedFiles", isDirectory: true)
    }
}

/// The names in one copy, as its extension has read them. A copy doesn't change, so each folder
/// is asked for once: macOS asks about every file on its own.
public final class CopyListing: @unchecked Sendable {
    public typealias Answer = ([CopiedItem]?) -> Void
    private let ask: (_ path: String, _ answer: @escaping Answer) -> Void
    private let lock = NSLock()
    private var known: [String: [CopiedItem]] = [:]
    private var waiting: [String: [Answer]] = [:]

    public init(ask: @escaping (_ path: String, _ answer: @escaping Answer) -> Void) {
        self.ask = ask
    }

    /// The items of the folder at `path`, or nil when the host doesn't tell. A nil is not kept:
    /// the next call asks again.
    public func items(_ path: String, _ answer: @escaping Answer) {
        lock.lock()
        if let items = known[path] {
            lock.unlock()
            return answer(items)
        }
        waiting[path, default: []].append(answer)
        let first = waiting[path]?.count == 1
        lock.unlock()
        guard first else { return }
        ask(path) { [self] items in
            // A name that is a path would put a file elsewhere.
            let items = items?.filter { CopiedItem.plain($0.name) }
            lock.lock()
            known[path] = items
            let answers = waiting.removeValue(forKey: path) ?? []
            lock.unlock()
            answers.forEach { $0(items) }
        }
    }

    /// The item at `path` in its folder's list. The outer nil: the host doesn't tell. The inner
    /// one: it has no such item.
    public func item(_ path: String, _ answer: @escaping (CopiedItem??) -> Void) {
        let (folder, name) = Self.split(path)
        items(folder) { items in
            answer(items.map { $0.first { $0.name == name } })
        }
    }

    /// The folder a path lies in, empty for a copied item, and the last name of the path.
    public static func split(_ path: String) -> (folder: String, name: String) {
        let scalars = path.unicodeScalars
        guard let slash = scalars.lastIndex(of: "/") else { return ("", path) }
        return (String(scalars[..<slash]), String(scalars[scalars.index(after: slash)...]))
    }

    public static func join(_ folder: String, _ name: String) -> String {
        folder.isEmpty ? name : "\(folder)/\(name)"
    }
}
#endif
