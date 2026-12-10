// What a Mac's screens really measure — read by the settings mode list AND by the fullscreen
// choice, which must agree or the offered below-the-notch mode gets the wrong fullscreen — and
// how they sit, which the screens a session asks for follow.

#if os(macOS)
import AppKit
import PunktfunkCore
import PunktfunkShared

/// One screen of a session on this Mac: the record the host is asked for, the size it is shown at
/// when smaller (zero for none), where it sits and its picture's size on the glass (zero for
/// screen 0), the display it stands for and that display's frame. Two equal plans ask the host
/// for the same screens and cover the same glass.
struct DisplayScreen: Equatable {
    let record: PunktfunkScreen
    let view: PunktfunkScreenView
    let area: PunktfunkScreenArea
    let display: CGDirectDisplayID
    let frame: CGRect

    init(
        record: PunktfunkScreen, view: PunktfunkScreenView, area: PunktfunkScreenArea = .init(),
        display: CGDirectDisplayID, frame: CGRect
    ) {
        (self.record, self.view, self.area, self.display, self.frame) =
            (record, view, area, display, frame)
    }

    static func == (a: DisplayScreen, b: DisplayScreen) -> Bool {
        let (r, s) = (a.record, b.record)
        let (p, q) = (a.area, b.area)
        return (r.index, r.primary, r.width, r.height, r.refresh_hz)
            == (s.index, s.primary, s.width, s.height, s.refresh_hz)
            && (r.x, r.y, a.view.width, a.view.height, a.display, a.frame)
            == (s.x, s.y, b.view.width, b.view.height, b.display, b.frame)
            && (p.x, p.y, p.width, p.height, p.width_mm, p.height_mm)
            == (q.x, q.y, q.width, q.height, q.width_mm, q.height_mm)
    }
}

extension ScreenAsk {
    /// A host screen per display of this Mac, screen 0 the main one at `mode`, the others at the
    /// render `scale` under the codec's per-axis ceiling; none with one.
    @MainActor
    public static func ofThisMac(
        mode: (width: UInt32, height: UInt32, hz: UInt32),
        scale: (factor: Double, maxDimension: Int)
    ) -> ScreenAsk {
        guard NSScreen.screens.count > 1, let main = NSScreen.main else { return .none }
        let planned = NSScreen.sessionScreens(first: main, mode: mode, scale: scale)
        return ScreenAsk(
            records: planned.map(\.record), views: planned.map(\.view), areas: planned.map(\.area))
    }
}

extension NSScreen {
    /// The display's CoreGraphics id, stable while it stays connected.
    var displayID: CGDirectDisplayID? {
        (deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)
            .map { CGDirectDisplayID($0.uint32Value) }
    }

    /// The session's screens on this Mac: `first` at `mode`, then each other display at its panel
    /// pixels and top refresh, at most `PUNKTFUNK_SCREENS_MAX` in all. Above 1x a further display
    /// asks for its panel × `scale` and is shown at its panel (`RenderScale.screenAsk`).
    @MainActor
    static func sessionScreens(
        first: NSScreen, mode: (width: UInt32, height: UInt32, hz: UInt32),
        scale: (factor: Double, maxDimension: Int)
    ) -> [DisplayScreen] {
        guard let firstID = first.displayID else { return [] }
        let primary = NSScreen.screens.first?.displayID
        var head = PunktfunkScreen()
        (head.width, head.height, head.refresh_hz) = (mode.width, mode.height, mode.hz)
        head.primary = firstID == primary ? 1 : 0
        var out = [DisplayScreen(
            record: head, view: PunktfunkScreenView(), display: firstID, frame: first.frame)]
        for screen in NSScreen.screens {
            guard out.count < Int(PUNKTFUNK_SCREENS_MAX), let id = screen.displayID, id != firstID
            else { continue }
            let panel = screen.panelPixelSize
            let ask = RenderScale.screenAsk(
                baseWidth: panel.width, baseHeight: panel.height, scale: scale.factor,
                maxDimension: scale.maxDimension)
            let at = offset(
                of: screen.frame, size: (Int(ask.mode.width), Int(ask.mode.height)),
                from: first.frame, mode: (mode.width, mode.height))
            var r = PunktfunkScreen()
            r.index = UInt8(out.count)
            r.width = ask.mode.width
            r.height = ask.mode.height
            r.refresh_hz = UInt32(max(screen.maximumFramesPerSecond, 1))
            (r.x, r.y) = at
            r.primary = id == primary ? 1 : 0
            let view = PunktfunkScreenView(
                width: ask.view?.width ?? 0, height: ask.view?.height ?? 0)
            // The screen's window covers the whole display and shows the picture at Fit.
            var placed = Self.area(
                of: screen.frame, from: first.frame, mode: (mode.width, mode.height))
            (placed.width_mm, placed.height_mm) = Self.pictureSizeMM(
                mode: (ask.mode.width, ask.mode.height), covered: panel, fit: .fit, panel: panel,
                mm: CGDisplayScreenSize(id), points: CGDisplayBounds(id).size)
            out.append(DisplayScreen(
                record: r, view: view, area: placed, display: id, frame: screen.frame))
        }
        return out
    }

    /// Where `other`'s top-left sits from `first`'s, both AppKit frames (origin bottom-left, y
    /// up), in pixels of `mode` shown on `first` (y down). A display wholly left of or above
    /// `first` hangs off `first`'s edge by its own `size` in pixels, so a denser `first` leaves
    /// no gap.
    static func offset(
        of other: CGRect, size: (width: Int, height: Int), from first: CGRect,
        mode: (width: UInt32, height: UInt32)
    ) -> (x: Int32, y: Int32) {
        let sx = Double(mode.width) / max(Double(first.width), 1)
        let sy = Double(mode.height) / max(Double(first.height), 1)
        let x = other.maxX <= first.minX
            ? ((other.maxX - first.minX) * sx).rounded() - Double(size.width)
            : ((other.minX - first.minX) * sx).rounded()
        let y = other.minY >= first.maxY
            ? ((first.maxY - other.minY) * sy).rounded() - Double(size.height)
            : ((first.maxY - other.maxY) * sy).rounded()
        return (Int32(clamping: Int(x)), Int32(clamping: Int(y)))
    }

    /// `other`'s rect from `first`'s top-left, both AppKit frames (origin bottom-left, y up), in
    /// pixels of `mode` shown on `first` (y down): both edges, where `offset` gives the near one.
    static func area(
        of other: CGRect, from first: CGRect, mode: (width: UInt32, height: UInt32)
    ) -> PunktfunkScreenArea {
        let sx = Double(mode.width) / max(Double(first.width), 1)
        let sy = Double(mode.height) / max(Double(first.height), 1)
        var a = PunktfunkScreenArea()
        a.x = Int32(clamping: Int(((other.minX - first.minX) * sx).rounded()))
        a.y = Int32(clamping: Int(((first.maxY - other.maxY) * sy).rounded()))
        a.width = UInt32(clamping: Int((other.width * sx).rounded()))
        a.height = UInt32(clamping: Int((other.height * sy).rounded()))
        return a
    }

    /// IOKit's flag for the mode that drives the panel 1:1 (`kDisplayModeNativeFlag`).
    private static let displayModeNativeFlag: UInt32 = 0x0200_0000

    /// The PANEL's pixels, which are not the framebuffer's. A scaled mode ("More Space") renders
    /// into a buffer LARGER than the panel and the window server shrinks it, so
    /// `frame × backingScaleFactor` reads 3420×2224 on a 2560×1664 MacBook Air — a mode the host
    /// would really drive, at a third more pixels per axis than the screen can show. The mode
    /// list carries the panel size on the modes IOKit marks native.
    ///
    /// Falls back to the framebuffer for a display that publishes no native mode at all (Sidecar,
    /// screen sharing, some virtual outputs), which is the best guess available there.
    public var panelPixelSize: (width: Int, height: Int) {
        let fallback = (Int(frame.width * backingScaleFactor), Int(frame.height * backingScaleFactor))
        guard let number = deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber,
            let modes = CGDisplayCopyAllDisplayModes(
                CGDirectDisplayID(number.uint32Value), nil) as? [CGDisplayMode],
            let panel = modes
                .filter({ $0.ioFlags & Self.displayModeNativeFlag != 0 })
                .max(by: { $0.pixelWidth * $0.pixelHeight < $1.pixelWidth * $1.pixelHeight })
        else { return fallback }
        return (panel.pixelWidth, panel.pixelHeight)
    }

    /// Panel pixels per point: what turns a view's bounds into pixels the screen really shows.
    /// Below `backingScaleFactor` in a scaled mode (about 1.5 on a "More Space" Air, not 2).
    public var panelScale: Double {
        Double(panelPixelSize.height) / max(Double(frame.height), 1)
    }

    /// The panel below the menu bar's band, where native fullscreen stops — the mode a full-screen
    /// stream shows 1:1. Equal to [`panelPixelSize`] on a screen with no housing, which is what
    /// lets callers treat "the two agree" as "there is no notch here".
    public var notchSafePixelSize: (width: Int, height: Int) {
        let panel = panelPixelSize
        let top = SafeDisplay.fullscreenTopInset(
            housing: Double(safeAreaInsets.top), menuBar: Double(frame.maxY - visibleFrame.maxY))
        // Points → panel pixels. NOT backingScaleFactor — see `SafeDisplay.mode(topInsetPoints:)`.
        return SafeDisplay.mode(
            nativeWidth: panel.width, nativeHeight: panel.height,
            topInsetPoints: top, scale: panelScale)
    }

    /// `NSScreen.pictureSizeMM` for a stream of `mode` on this screen, with this screen as
    /// its monitor. In `fullscreen` the picture covers the area `FullscreenController` takes:
    /// the whole panel when it shows bigger there, else the part below the housing. Otherwise
    /// it covers `window`'s content; none is unknown.
    public func pictureSizeMM(
        mode: (width: UInt32, height: UInt32), fit: VideoFit, fullscreen: Bool, window: NSWindow?
    ) -> PictureMM {
        guard let id = displayID else { return PictureMM() }
        let (panel, safe) = (panelPixelSize, notchSafePixelSize)
        let covered: (width: Int, height: Int)
        if fullscreen {
            let content = (Int(mode.width), Int(mode.height))
            covered = SafeDisplay.coversHousing(content: content, panel: panel, safe: safe) ? panel : safe
        } else if let size = window?.contentView?.bounds.size {
            covered = (Int(size.width * panelScale), Int(size.height * panelScale))
        } else {
            return PictureMM()
        }
        let (mm, points) = (CGDisplayScreenSize(id), CGDisplayBounds(id).size)
        return PictureMM(
            Self.pictureSizeMM(
                mode: mode, covered: covered, fit: fit, panel: panel, mm: mm, points: points),
            monitor: Self.monitorSizeMM(panel: panel, mm: mm, points: points))
    }

    /// Whether `mm` is the real size of a display with `panel` pixels and `points`. A size is
    /// not real at 0 mm, as the 72-DPI guess macOS makes from `points` for a display without
    /// EDID, at exactly 160×90 mm (the aspect ratio many TVs write as their size), or with
    /// the panel outside 40…1000 PPI.
    static func isRealSize(
        _ mm: CGSize, panel: (width: Int, height: Int), points: CGSize
    ) -> Bool {
        let guessed = abs(mm.width - points.width * 25.4 / 72) < 0.5
            && abs(mm.height - points.height * 25.4 / 72) < 0.5
        let sides = (min(mm.width, mm.height), max(mm.width, mm.height))
        let aspectOnly = abs(sides.0 - 90) < 0.5 && abs(sides.1 - 160) < 0.5
        let ppi = (Double(panel.width) * 25.4 / mm.width, Double(panel.height) * 25.4 / mm.height)
        return !guessed && !aspectOnly
            && (40...1000).contains(ppi.0) && (40...1000).contains(ppi.1)
    }

    /// A whole display's size in millimetres: `mm`, rounded. `(0, 0)` is unknown: a display
    /// with no real size (`isRealSize`).
    static func monitorSizeMM(
        panel: (width: Int, height: Int), mm: CGSize, points: CGSize
    ) -> (width: UInt16, height: UInt16) {
        guard isRealSize(mm, panel: panel, points: points) else { return (0, 0) }
        let side = { (mm: Double) in UInt16(clamping: Int(mm.rounded())) }
        return (side(mm.width), side(mm.height))
    }

    /// The size `mode` has on the glass in millimetres once `fit` shows it over `covered`
    /// pixels of a panel `panel` pixels and `mm` across. `(0, 0)` is unknown: a display with
    /// no real size (`isRealSize`).
    static func pictureSizeMM(
        mode: (width: UInt32, height: UInt32), covered: (width: Int, height: Int), fit: VideoFit,
        panel: (width: Int, height: Int), mm: CGSize, points: CGSize
    ) -> (width: UInt16, height: UInt16) {
        guard isRealSize(mm, panel: panel, points: points) else { return (0, 0) }
        let side = { (mm: Double) in UInt16(clamping: Int(mm.rounded())) }
        let shown = fit.place(view: covered, frame: (Int(mode.width), Int(mode.height)))
        guard !shown.isEmpty else { return (0, 0) }
        return (
            side(Double(mode.width) * shown.scaleX * mm.width / Double(panel.width)),
            side(Double(mode.height) * shown.scaleY * mm.height / Double(panel.height)))
    }
}
#endif
