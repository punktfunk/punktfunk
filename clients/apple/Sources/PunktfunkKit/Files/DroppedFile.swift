// What a person dropped on the stream or picked to send, as files the core can read by path.

#if !os(tvOS)
import Foundation
import UniformTypeIdentifiers

/// A file or folder dropped on the stream or picked to send, readable until `release`.
public struct DroppedFile: Sendable {
    public let url: URL
    /// The folder this app made for its own copy of the file. `release` removes it.
    private let scratch: URL?
    /// The URL's security scope is open. `release` closes it.
    private let scoped: Bool

    /// Give back what the drop held: call once the send that reads the file is over.
    public func release() {
        if scoped { url.stopAccessingSecurityScopedResource() }
        if let scratch { try? FileManager.default.removeItem(at: scratch) }
    }

    /// The files and folders a person chose in the system's file picker.
    public static func picked(_ urls: [URL]) -> [DroppedFile] {
        urls.map { DroppedFile(url: $0, scratch: nil, scoped: $0.startAccessingSecurityScopedResource()) }
    }

    /// The files and folders `providers` hold. A provider that holds neither gives none.
    public static func load(_ providers: [NSItemProvider]) async -> [DroppedFile] {
        var files: [DroppedFile] = []
        for provider in providers {
            if let file = await load(provider) { files.append(file) }
        }
        return files
    }

    private static func load(_ provider: NSItemProvider) async -> DroppedFile? {
        #if os(macOS)
        // A drag from the Finder carries the file's own URL, and the drop lets this app read it.
        guard provider.canLoadObject(ofClass: URL.self) else { return nil }
        return await withCheckedContinuation { done in
            _ = provider.loadObject(ofClass: URL.self) { url, _ in
                let file = url.flatMap { $0.isFileURL ? DroppedFile(url: $0, scratch: nil, scoped: false) : nil }
                done.resume(returning: file)
            }
        }
        #else
        // A file is what its source can open in place, as the Files app does, or a picture, video
        // or sound, as Photos gives them. Dragged text or a link is no file.
        let media = provider.registeredTypeIdentifiers.first { id in
            guard let type = UTType(id) else { return false }
            return type.conforms(to: .image) || type.conforms(to: .audiovisualContent)
                || type.conforms(to: .audio)
        }
        let inPlace = provider.registeredTypeIdentifiers(fileOptions: .openInPlace).first
        guard let type = inPlace ?? media else { return nil }
        return await withCheckedContinuation { done in
            // A source that can't open in place hands over a copy that lives only inside this
            // callback, so the copy moves to a folder of ours.
            _ = provider.loadInPlaceFileRepresentation(forTypeIdentifier: type) { url, inPlace, _ in
                guard let url else { return done.resume(returning: nil) }
                if inPlace {
                    let scoped = url.startAccessingSecurityScopedResource()
                    return done.resume(returning: DroppedFile(url: url, scratch: nil, scoped: scoped))
                }
                let files = FileManager.default
                let scratch = files.temporaryDirectory
                    .appendingPathComponent("send-\(UUID().uuidString)", isDirectory: true)
                let kept = scratch.appendingPathComponent(url.lastPathComponent)
                do {
                    try files.createDirectory(at: scratch, withIntermediateDirectories: true)
                    try files.moveItem(at: url, to: kept)
                    done.resume(returning: DroppedFile(url: kept, scratch: scratch, scoped: false))
                } catch {
                    try? files.removeItem(at: scratch)
                    done.resume(returning: nil)
                }
            }
        }
        #endif
    }
}
#endif
