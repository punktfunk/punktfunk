// The iOS/iPadOS half of the clipboard seam: `UIPasteboard.general`.
//
// Two things differ from AppKit in ways that shape the code here.
//
// **A write can't be lazy.** `setItemProviders` loads every format before it returns (iOS 27), so a
// promise pulls the bytes all the same, and holds up the thread that made it. The sync pulls them
// first and this adapter places them.
//
// **Reading the pasteboard is a privacy event.** Since iOS 14 the system tells the user when an
// app reads pasteboard *contents*, and since iOS 16 it asks first when the content came from
// another app. Reading *metadata* — the change count, the list of type identifiers — does not.
// That maps exactly onto the lazy design: the announce poll only ever looks at metadata, so it is
// silent no matter how long a session runs, and the one moment a read really happens is when
// someone on the host pastes, which is a deliberate act the user is present for.
#if !os(tvOS) && !os(macOS) && canImport(UIKit)
import Foundation
import UIKit
import UniformTypeIdentifiers

typealias SystemPasteboard = UIKitPasteboard

final class UIKitPasteboard: ClipboardPasteboard {
    private let pb = UIPasteboard.general
    private var activationObserver: NSObjectProtocol?

    var changeCount: Int { pb.changeCount }

    /// `types` reports the identifiers present without touching a single byte of content, so the
    /// poll costs the user nothing and raises no banner.
    var typeIdentifiers: [String] { pb.types }

    /// Read one wire format, converting where iOS stores a different native type: `image/png` is
    /// served from a real PNG entry when present, else re-encoded from whatever image the
    /// pasteboard holds — a photo copied out of Photos is HEIC, a screenshot may arrive as TIFF,
    /// and neither is something a host can be expected to place.
    ///
    /// This is the one call that reads contents, and on iOS 16+ it can put a permission alert in
    /// front of the user and wait for their answer. `ClipboardSync` calls it off the drain thread
    /// for exactly that reason.
    func read(wire: String) -> Data? {
        guard wire == "image/png" else {
            guard let uti = ClipboardFormats.uti(forWire: wire) else { return nil }
            if let data = pb.data(forPasteboardType: uti) {
                return data
            }
            // UIPasteboard stores plain text as a string rather than a data representation often
            // enough that the typed read comes back empty on content we can plainly see.
            guard uti == UTType.utf8PlainText.identifier else { return nil }
            return pb.string?.data(using: .utf8)
        }
        if let png = pb.data(forPasteboardType: UTType.png.identifier) {
            return png
        }
        return pb.image?.pngData()
    }

    let takesPromises = false

    /// `localOnly`: Universal Clipboard would send everything the host copies to the person's other
    /// devices.
    func installResolved(_ items: [(uti: String, data: Data)]) -> Int {
        var representations: [String: Any] = [:]
        for (uti, data) in items {
            representations[uti] = data
        }
        pb.setItems([representations], options: [.localOnly: true])
        return pb.changeCount
    }

    func clear() -> Int {
        pb.items = []
        return pb.changeCount
    }

    func startObserving(onActivate: @escaping () -> Void) {
        activationObserver = NotificationCenter.default.addObserver(
            forName: UIApplication.didBecomeActiveNotification, object: nil, queue: nil
        ) { _ in onActivate() }
    }

    func stopObserving() {
        if let activationObserver {
            NotificationCenter.default.removeObserver(activationObserver)
            self.activationObserver = nil
        }
    }
}
#endif
