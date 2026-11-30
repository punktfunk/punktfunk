// Reusable library widgets for the touch grid (LibraryView's `GameCard`), the Library tab and the
// launch hold.

import ImageIO
import PunktfunkKit
import SwiftUI
#if canImport(UIKit)
import UIKit
#elseif canImport(AppKit)
import AppKit
#endif

/// "This one is already running on the host" — the Resume affordance, overlaid on a poster.
///
/// A badge rather than a changed button title because the grid's tiles have no titles to change:
/// the poster *is* the control. A glyph, not a word: a phone's tiles are ~100 pt wide.
struct RunningBadge: View {
    var body: some View {
        Image(systemName: "play.fill")
            .font(.geist(11, .semibold, relativeTo: .caption2))
            // Black on the green: white reads at about 2:1 there. Semantic green rather than the
            // brand violet: a state the host reports, not a Punktfunk surface.
            .foregroundStyle(.black)
            .padding(.horizontal, 6)
            .padding(.vertical, 3)
            .background(Color.green.opacity(0.85), in: Capsule())
            .padding(6)
            .accessibilityLabel(L10n.libBadgeRunningA11y)
    }
}

/// The host sets this title's stream: a glyph on the tile, the "Host: …" line for a screen
/// reader and a pointer.
struct HostOverrideBadge: View {
    let line: String

    var body: some View {
        Image(systemName: "slider.horizontal.3")
            .font(.geist(11, .semibold, relativeTo: .caption2))
            .foregroundStyle(.primary)
            .padding(.horizontal, 6)
            .padding(.vertical, 3)
            .background(.ultraThinMaterial, in: Capsule())
            .padding(6)
            .help(line)
            .accessibilityLabel(line)
    }
}

/// A title's files on its tile: `42 %` downloading, paused, failed, or the size to download.
struct FilesBadge: View {
    let badge: TileBadge

    var body: some View {
        Label {
            Text(badge.text)
        } icon: {
            Image(systemName: badge.icon == "pause" ? "pause.fill"
                : badge.icon == "alert" ? "exclamationmark.triangle.fill" : "arrow.down")
        }
        .labelStyle(.titleAndIcon)
        .font(.geist(11, .semibold, relativeTo: .caption2))
        .foregroundStyle(.white)
        .padding(.horizontal, 6)
        .padding(.vertical, 3)
        .background(Color.black.opacity(0.72), in: Capsule())
        .padding(6)
    }
}

#if canImport(UIKit)
private typealias PlatformImage = UIImage
#elseif canImport(AppKit)
private typealias PlatformImage = NSImage
#endif

private extension Image {
    init(platformImage: PlatformImage) {
        #if canImport(UIKit)
        self.init(uiImage: platformImage)
        #elseif canImport(AppKit)
        self.init(nsImage: platformImage)
        #endif
    }
}

/// Decode cover art at the size it will be DRAWN, not the size the CDN shipped.
///
/// A Steam capsule is 600×900 (some custom art 1000×1500); decoded, that is 2–6 MB per poster
/// and stays resident for as long as its tile does. A grid holds dozens at once, and the smallest
/// devices this runs on (Apple TV HD, iPad 6th generation) have little memory to spare.
/// `CGImageSourceCreateThumbnailAtIndex` decodes straight to a bounded bitmap and never
/// materialises the full-size one. `maxPixels` is the longer edge, in
/// PIXELS (the caller multiplies its point size by the screen scale, ×2 for headroom under the
/// focus pop). nil ⇒ decode as shipped — still capped by DECLARED pixels, since the wire bound
/// caps bytes, not those. Either way the bitmap is decoded HERE, off the main actor: a plain
/// `UIImage(data:)` would defer the decode to its first draw.
private func decodePoster(_ data: Data, maxPixels: Int?) -> PlatformImage? {
    guard let source = CGImageSourceCreateWithData(data as CFData, nil),
          let edge = maxPixels.flatMap({ $0 > 0 ? $0 : nil }) ?? declaredEdge(source)
    else { return nil }
    let options: [CFString: Any] = [
        kCGImageSourceCreateThumbnailFromImageAlways: true,
        kCGImageSourceCreateThumbnailWithTransform: true,
        kCGImageSourceShouldCacheImmediately: true,
        kCGImageSourceThumbnailMaxPixelSize: edge,
    ]
    guard let cg = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else {
        // A format ImageIO can't thumbnail (rare) still gets the decode — with the same pixel
        // cap, since a full-size bitmap is the unbounded case.
        return imageWithinPixelCap(data)
    }
    #if canImport(UIKit)
    return UIImage(cgImage: cg)
    #elseif canImport(AppKit)
    return NSImage(cgImage: cg, size: NSSize(width: cg.width, height: cg.height))
    #endif
}

/// `data` decoded as shipped — but only if its declared dimensions pass the cap. A 16 MB body
/// can name 100 000×100 000 pixels; decoding that at draw time is a memory bomb the wire bound
/// can't see, so an image of more pixels than 4096×4096 is refused instead of a hole.
private let maxFullDecodePixels = 16_777_216 // 4096×4096

private func imageWithinPixelCap(_ data: Data) -> PlatformImage? {
    guard let source = CGImageSourceCreateWithData(data as CFData, nil),
          declaredEdge(source) != nil
    else { return nil }
    return PlatformImage(data: data)
}

/// The image's longer edge as declared, or nil when it's unreadable or past the pixel cap.
private func declaredEdge(_ source: CGImageSource) -> Int? {
    guard let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
          let width = props[kCGImagePropertyPixelWidth] as? Int,
          let height = props[kCGImagePropertyPixelHeight] as? Int,
          width > 0, height > 0, width * height <= maxFullDecodePixels
    else { return nil }
    return max(width, height)
}

/// Where each library poster last drew, in global (window) coordinates, by entry id.
///
/// The launch hold's cover flies out of the tile the player picked, and by the time it mounts that
/// tile is on its way out — the shelf dismisses on launch. So the rect is recorded as the shelf
/// lays out and read once, at the tap. Deliberately plain storage rather than observable state:
/// every poster writes here on every layout pass, and a published change would re-render the
/// shelf from its own scrolling.
///
/// A recycled `LazyVGrid` tile stops updating when it scrolls off, so an entry can hold a stale
/// rect. That is harmless — the hold checks the rect is still on screen and otherwise just scales
/// its cover up in place.
@MainActor
enum TileFrames {
    private static var frames: [String: CGRect] = [:]

    static func record(_ id: String, _ rect: CGRect) { frames[id] = rect }

    static func rect(_ id: String) -> CGRect? {
        frames[id].flatMap { $0.width > 1 && $0.height > 1 ? $0 : nil }
    }
}

/// One poster's rect on its way up to `TileFrames`. A preference rather than a direct read of
/// the proxy, because this has to survive the tile MOVING (a scroll, a window resize, the
/// shelf's own entrance) and not just resizing.
private struct TileFramePreference: PreferenceKey {
    static let defaultValue: CGRect? = nil

    static func reduce(value: inout CGRect?, nextValue: () -> CGRect?) {
        value = nextValue() ?? value
    }
}

/// Decoded posters this run has drawn, by `PosterImage.memoryKey`. A tile scrolled back into
/// view, or a shelf opened again, draws its art in its first frame rather than after a disk read
/// and a decode. The budget counts decoded bytes, not posters.
@MainActor
private enum PosterMemory {
    private static let cache: NSCache<NSString, PlatformImage> = {
        let cache = NSCache<NSString, PlatformImage>()
        // A 24th of RAM, at most 192 MB: ~40 shipped-size capsules (2.2 MB) on a 2 GB Apple TV HD.
        cache.totalCostLimit = Int(min(ProcessInfo.processInfo.physicalMemory / 24, 192 << 20))
        return cache
    }()

    static func image(_ key: String?) -> PlatformImage? {
        key.flatMap { cache.object(forKey: $0 as NSString) }
    }

    static func store(_ image: PlatformImage, _ key: String) {
        #if canImport(UIKit)
        let cg = image.cgImage
        #elseif canImport(AppKit)
        let cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil)
        #endif
        let bytes = cg.map { $0.bytesPerRow * $0.height } ?? 0
        cache.setObject(image, forKey: key as NSString, cost: bytes)
    }
}

/// A title's cover: the poster `PosterMemory` already holds, drawn in the first frame, or else the
/// cover-art URLs tried in order over `loader` (so a paired client reaches the host's own art
/// proxy, not just public CDNs — see `LibraryArtLoader`), past any that fail, until `round` moves
/// on. Art that arrives after the first frame fades in over the placeholder; art from memory
/// never animates. The image is hard-clipped to fill the card's actual frame whatever its aspect
/// ratio: a portrait capsule fills it as intended, and a fallback banner (wide hero/header art) is
/// cropped to the same tile rather than allowed to size it — see the `Color.clear` in `body` for
/// why that takes more than a `.frame(maxWidth:)` and a `.clipped()`.
struct PosterImage: View {
    let candidates: [URL]
    let title: String
    let loader: (any LibraryArtSource)?
    /// The entry's brand-mark token (`GameEntry.iconToken`), when it has one. A launcher tile ships
    /// no cover art by design, so for those the mark IS the poster — see `placeholder`.
    var icon: String?
    /// The size this poster is drawn at, in POINTS — the decode is bounded to twice its longer
    /// edge in pixels (see `decodePoster`). nil decodes the art as shipped.
    var drawnSize: CGSize?
    /// Publish this poster's on-screen rect to `TileFrames` under this id (the entry's). What the
    /// launch hold flies its cover out of; nil for a poster nothing launches from.
    var frameID: String?
    /// The shelf's `artRound`: when it moves on, a poster whose candidates all failed walks them
    /// again.
    var round = 0
    @State private var index = 0
    @State private var image: PlatformImage?
    @Environment(\.displayScale) private var displayScale

    /// What re-runs the load task: the next candidate, or a loader arriving. A poster can draw
    /// before its loader exists (a shelf's first load builds one, the launch hold on appear), and
    /// keying on `index` alone would spend every candidate on a `nil` loader — the placeholder
    /// for good.
    private struct LoadKey: Equatable {
        var index: Int
        var hasLoader: Bool
    }

    /// Twice the drawn edge in pixels: headroom for the focus pop and a Retina-crisp cover,
    /// without holding the CDN's 600×900 (or larger) bitmap for the life of the tile.
    private var maxPixels: Int? {
        drawnSize.map { Int(max($0.width, $0.height) * displayScale * 2) }
    }

    /// This poster's slot in `PosterMemory`: its first candidate as the loader keys it, and the
    /// decode bound. One slot whichever candidate loaded, so a title whose portrait failed finds
    /// its header there. nil without a loader, and for inline art, which decodes from the manifest.
    private var memoryKey: String? {
        guard let loader, let first = candidates.first, first.scheme?.lowercased() != "data"
        else { return nil }
        return "\(loader.memoryKey(for: first))#\(maxPixels ?? 0)"
    }

    var body: some View {
        Group {
            if let shown = image ?? PosterMemory.image(memoryKey) {
                // `Color.clear` is what takes the proposed size; the art rides along as its
                // overlay, where it can be DRAWN but never MEASURED. As the sizing view,
                // `scaledToFill` reports a size that covers the proposal, and the flexible frame
                // below clamps it to `.infinity`: a fallback banner would overrun the tile.
                Color.clear
                    .overlay {
                        Image(platformImage: shown)
                            .resizable()
                            .scaledToFill()
                    }
            } else {
                placeholder
            }
        }
        .background {
            if frameID != nil {
                GeometryReader { geo in
                    Color.clear.preference(
                        key: TileFramePreference.self, value: geo.frame(in: .global))
                }
            }
        }
        .onPreferenceChange(TileFramePreference.self) { rect in
            guard let frameID, let rect else { return }
            TileFrames.record(frameID, rect)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .clipped()
        .task(id: LoadKey(index: index, hasLoader: loader != nil)) { await loadCurrent() }
        .onChange(of: round) { if image == nil, index >= candidates.count { index = 0 } }
    }

    /// Takes the poster from memory, or fetches and decodes the current candidate. Every
    /// assignment fades: a poster `body` already drew from memory shows no change, so only art
    /// that replaces the placeholder animates.
    private func loadCurrent() async {
        // Already drawn: a new loader (a tab switch back) must not fetch and decode it again.
        // Past the end: the placeholder IS the final look.
        guard image == nil, index < candidates.count else { return }
        // No loader yet is not a failed candidate — the task refires when one arrives.
        guard let loader else { return }
        let key = memoryKey
        if let hit = PosterMemory.image(key) {
            withAnimation(.easeOut(duration: 0.2)) { image = hit }
            return
        }
        let maxPixels = maxPixels
        guard let data = try? await loader.data(for: candidates[index]) else {
            // A cancelled fetch is the shelf leaving, not a dead URL: keep `index` here so
            // the next appearance retries this candidate rather than skipping it.
            if !Task.isCancelled { index += 1 }
            return
        }
        // Decoding is CPU work a scroll shouldn't pay on the main actor.
        let loaded = await Task.detached(priority: .userInitiated) {
            decodePoster(data, maxPixels: maxPixels)
        }.value
        // Kept even when the tile has scrolled away: scrolling back is when it pays.
        if let loaded, let key { PosterMemory.store(loaded, key) }
        guard !Task.isCancelled else { return }
        guard let loaded else {
            index += 1
            return
        }
        withAnimation(.easeOut(duration: 0.2)) { image = loaded }
    }

    #if os(tvOS)
    private static let titleSize: CGFloat = 22
    #else
    private static let titleSize: CGFloat = 13
    #endif

    /// What a poster without art shows, loading or for good: a flat card with the launcher's
    /// mark, or else the title.
    private var placeholder: some View {
        ZStack {
            Rectangle().fill(.fill.tertiary)
            // A launcher's brand mark IS the poster. `scaledToFit` in a fraction of the card keeps a
            // non-square master (Steam's is 496×512) in its own aspect ratio. Without a mark the
            // title shows instead, so an unshipped mark loses nothing.
            if let mark = launcherIconImage(for: icon) {
                GeometryReader { geo in
                    mark
                        .resizable()
                        .scaledToFit()
                        .foregroundStyle(.secondary)
                        .frame(width: geo.size.width * 0.44, height: geo.size.height * 0.44)
                        .frame(width: geo.size.width, height: geo.size.height)
                }
            } else {
                Text(title)
                    .font(.geist(Self.titleSize, .semibold, relativeTo: .footnote))
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.secondary)
                    .lineLimit(4)
                    .minimumScaleFactor(0.8)
                    .padding(8)
            }
        }
    }
}

/// A saved host's desktop in the Library tab's Desktops row: its mark and name, a presence dot,
/// and what a tap does — `Desktop`, or `Resume <title>` while the host has a game up.
struct LibraryDesktopTile: View {
    let host: StoredHost
    let isOnline: Bool
    let nowPlaying: String?
    let action: () -> Void

    /// A fixed width and at least the card's height: large type makes it taller, never cut.
    /// VoiceOver reads the dot as Online or Offline.
    var body: some View {
        let m = Metrics.current
        return Button(action: action) {
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Group {
                        if let mark = osIconImage(for: host.osChain) {
                            mark.resizable().scaledToFit()
                        } else {
                            Image(systemName: "desktopcomputer").resizable().scaledToFit()
                        }
                    }
                    .frame(width: m.mark, height: m.mark)
                    .foregroundStyle(Color.brand)
                    Spacer(minLength: 0)
                    Circle()
                        .fill(isOnline ? Color.green : Color.secondary.opacity(0.4))
                        .frame(width: m.dot, height: m.dot)
                }
                Spacer(minLength: 0)
                Text(host.displayName)
                    .font(.geist(m.name, .bold, relativeTo: .headline))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                Text(nowPlaying.map { L10n.libResumeTitle(title: $0) } ?? String(localized: L10n.libDesktop))
                    .font(.geist(m.status, relativeTo: .caption))
                    .foregroundStyle(nowPlaying == nil ? AnyShapeStyle(.secondary) : AnyShapeStyle(Color.green))
                    .lineLimit(1)
            }
            .padding(m.padding)
            .frame(width: m.width, alignment: .leading)
            .frame(minHeight: m.height, idealHeight: m.height)
            #if !os(tvOS)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder(.quaternary, lineWidth: 1)
            }
            #endif
        }
        #if os(tvOS)
        // The card style owns the platter and the focus lift, as on the host cards.
        .buttonStyle(.card)
        #else
        .buttonStyle(.plain)
        #endif
        #if os(visionOS)
        .cardHover(RoundedRectangle(cornerRadius: 12, style: .continuous))
        #endif
        .accessibilityElement(children: .combine)
        .accessibilityValue(Text(isOnline ? L10n.hostcardStatusOnline : L10n.hostcardStatusOffline))
    }

    /// Touch and pointer sizes, and 10-foot ones on a TV.
    private struct Metrics {
        let width, height, padding, mark, dot, name, status: CGFloat

        static var current: Metrics {
            #if os(tvOS)
            Metrics(width: 380, height: 200, padding: 24, mark: 40, dot: 12, name: 28, status: 22)
            #else
            Metrics(width: 190, height: 108, padding: 12, mark: 22, dot: 7, name: 15, status: 12)
            #endif
        }
    }
}

/// What the host recorded about playing a title, in words: the grid's captions and the details
/// sheet's stats line share the phrasing.
enum PlayStatsText {
    /// `2 hr. ago`, or nil for a title never played.
    static func lastPlayed(_ stats: GameStats?) -> String? {
        guard let ms = stats?.lastPlayedUnixMs, ms > 0 else { return nil }
        let date = Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
        return relativeDate.localizedString(for: date, relativeTo: Date())
    }

    /// `14 hr` in all.
    static func playTime(_ stats: GameStats?) -> String? { duration(stats?.playTimeMs) }

    /// `1 hr`: the latest run, still growing while it runs.
    static func lastSession(_ stats: GameStats?) -> String? { duration(stats?.lastRunMs) }

    /// Under a minute says nothing: a launch that never really ran is not play time.
    private static func duration(_ ms: UInt64?) -> String? {
        guard let ms, ms >= 60_000 else { return nil }
        return Duration.milliseconds(Int64(clamping: ms)).formatted(
            .units(allowed: [.hours, .minutes], width: .abbreviated, maximumUnitCount: 1))
    }

    /// `Last played 2 hr. ago · 14 hr total · 12 launches`, or nil with nothing recorded.
    static func summary(_ stats: GameStats?) -> String? {
        var parts: [String] = []
        if let last = lastPlayed(stats) { parts.append(L10n.appleLibLastPlayed(when: last)) }
        if let total = playTime(stats) { parts.append(L10n.appleLibPlayTimeTotal(duration: total)) }
        if let count = stats?.launchCount, count > 0 {
            parts.append(L10n.libLaunches(count: Int(count)))
        }
        return parts.isEmpty ? nil : parts.joined(separator: " \u{b7} ")
    }

    private static let relativeDate: RelativeDateTimeFormatter = {
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .short
        return formatter
    }()
}

/// The Library tab with no paired host: nothing to browse yet, and the way to fix that.
struct LibraryNoHostView: View {
    let showHosts: () -> Void

    var body: some View {
        ContentUnavailableView {
            Label(L10n.libNoHostTitle, systemImage: "square.grid.2x2")
        } description: {
            Text(L10n.libNoHostBody)
        } actions: {
            Button(L10n.libNoHostShowHosts, action: showHosts)
        }
    }
}

/// A profile's picture filling a circle of `size` points, read off `host`. Clear until it lands,
/// and for good if it never does: what sits under it is the face.
struct ProfilePicture: View {
    let path: String
    let host: StoredHost
    let size: CGFloat
    @State private var image: PlatformImage?
    @Environment(\.displayScale) private var displayScale

    var body: some View {
        Color.clear
            .overlay {
                if let image {
                    Image(platformImage: image).resizable().scaledToFill()
                }
            }
            .frame(width: size, height: size)
            .clipShape(Circle())
            .task(id: path) { await load() }
    }

    private func load() async {
        let (path, host, edge) = (path, host, Int(size * displayScale * 2))
        let loaded = await Task.detached(priority: .userInitiated) { () -> PlatformImage? in
            guard case .success(let target) = MgmtTarget.make(host: host),
                  let url = LibraryClient.pictureURL(path, on: target),
                  let data = try? await LibraryArtLoader(target).data(for: url)
            else { return nil }
            return decodePoster(data, maxPixels: edge)
        }.value
        if !Task.isCancelled { image = loaded }
    }
}
