// The size a picture has on an iPhone's or iPad's own panel. iOS states no physical size, so
// the size comes from the panel's pixels and the pixels per inch of its kind of device.

import Foundation
import PunktfunkShared
#if os(iOS)
import UIKit
#endif

/// An iPhone's or iPad's built-in panel.
public enum DevicePanel {
    /// The kind of device, as far as its pixels per inch go.
    enum Kind { case phone, pad }

    /// Pixels per inch of a `kind` device's panel. An iPad is 264, but an iPad mini 326: the
    /// one with `shortSide` 1488 pixels, or the fifth generation's `model`. An iPhone is 326
    /// at two pixels to a point and 460 at three, which every such iPhone is within 4 % of.
    static func pixelsPerInch(kind: Kind, shortSide: Int, scale: Double, model: String) -> Double {
        switch kind {
        case .pad:
            let mini = shortSide == 1488 || ["iPad11,1", "iPad11,2"].contains(model)
            return mini ? 326 : 264
        case .phone:
            return scale > 2.5 ? 460 : 326
        }
    }

    /// `covered` as the picture is looked at. A picture that has the whole screen is watched
    /// with the device turned to its shape, however the device is held now.
    static func turned(
        _ covered: (width: Int, height: Int), for mode: (width: UInt32, height: UInt32),
        wholeScreen: Bool
    ) -> (width: Int, height: Int) {
        guard wholeScreen else { return covered }
        let (long, short) = (max(covered.width, covered.height), min(covered.width, covered.height))
        return mode.width >= mode.height ? (long, short) : (short, long)
    }

    /// The size `mode` has on the glass in millimetres once `fit` shows it over `covered`
    /// pixels of a panel at `ppi` pixels per inch. `(0, 0)` is unknown.
    static func pictureSizeMM(
        mode: (width: UInt32, height: UInt32), covered: (width: Int, height: Int), fit: VideoFit,
        ppi: Double
    ) -> (width: UInt16, height: UInt16) {
        let shown = fit.place(view: covered, frame: (Int(mode.width), Int(mode.height)))
        guard !shown.isEmpty, ppi > 0 else { return (0, 0) }
        let side = { (pixels: Double) in UInt16(clamping: Int((pixels * 25.4 / ppi).rounded())) }
        return (side(Double(mode.width) * shown.scaleX), side(Double(mode.height) * shown.scaleY))
    }
}

#if os(iOS)
extension DevicePanel {
    /// The hardware model: `iPad14,1` is the sixth iPad mini.
    static var model: String {
        var info = utsname()
        uname(&info)
        return withUnsafeBytes(of: &info.machine) { bytes in
            String(decoding: bytes.prefix { $0 != 0 }, as: UTF8.self)
        }
    }

    /// The size a stream of `mode` has on this device's own screen, shown at `fit` over
    /// `covered` points of it; nil is the app's whole window. Under `matchWindow` the mode
    /// follows the window while the host keeps one size until a resize sends another, so it is
    /// the whole panel. `(0, 0)` is unknown: the picture is on a monitor (`onExternal`), or
    /// the app runs on a Mac or a headset, whose screen is no iPhone's or iPad's.
    @MainActor
    public static func pictureSizeMM(
        mode: (width: UInt32, height: UInt32), fit: VideoFit, matchWindow: Bool, onExternal: Bool,
        covered: CGSize? = nil
    ) -> (width: UInt16, height: UInt16) {
        let kind: Kind
        switch UIDevice.current.userInterfaceIdiom {
        case .phone: kind = .phone
        case .pad: kind = .pad
        default: return (0, 0)
        }
        guard !onExternal, !ProcessInfo.processInfo.isiOSAppOnMac else { return (0, 0) }
        let screen = NativeDisplay.screen
        let panel = (width: Int(screen.nativeBounds.width), height: Int(screen.nativeBounds.height))
        let ppi = pixelsPerInch(
            kind: kind, shortSide: min(panel.width, panel.height), scale: screen.nativeScale,
            model: model)
        let window = UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .flatMap(\.windows).first(where: \.isKeyWindow)
        let points = covered ?? window?.bounds.size ?? screen.bounds.size
        var pixels = (
            width: Int((points.width * screen.nativeScale).rounded()),
            height: Int((points.height * screen.nativeScale).rounded()))
        if matchWindow { pixels = panel }
        // Within two pixels of the panel either way up: the picture has the whole screen.
        let whole = abs(max(pixels.width, pixels.height) - max(panel.width, panel.height)) <= 2
            && abs(min(pixels.width, pixels.height) - min(panel.width, panel.height)) <= 2
        return pictureSizeMM(
            mode: mode, covered: turned(pixels, for: mode, wholeScreen: whole), fit: fit, ppi: ppi)
    }
}
#endif
