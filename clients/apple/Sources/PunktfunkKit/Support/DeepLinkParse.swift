// `DeepLink.parse` over the C call. Its own file in PunktfunkKit, because the widget extension
// writes links and must not link the Rust library.

import Foundation
import PunktfunkCore

extension DeepLink {
    public init(url: URL) throws {
        self = try DeepLink.parse(url.absoluteString)
    }

    /// Read a `punktfunk://` link or an invite's web address. Rust refuses everything hostile here,
    /// once, for every screen.
    public static func parse(_ text: String) throws -> DeepLink {
        // A C string ends at its first NUL, so the rest of the link would go unread.
        guard !text.utf8.contains(0) else { throw DeepLinkError.controlChar }
        guard let raw = punktfunk_link_parse(text) else { throw DeepLinkError.badEscape }
        defer { punktfunk_console_string_free(raw) }
        return try DeepLink(json: Data(String(cString: raw).utf8))
    }
}
