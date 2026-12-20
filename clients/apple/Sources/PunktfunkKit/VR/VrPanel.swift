// The colours of the headset's panel. `VrRenderer.convert` writes each frame as panel codes, and the
// layer carries the colour space those codes are in: the display's own, so that macOS changes
// nothing on their way to the panel.

#if os(macOS)
import CoreGraphics
import simd

struct VrPanel {
    /// The colour space the codes are in.
    let space: CGColorSpace
    /// Linear sRGB to linear `space`.
    let fromSrgb: simd_float3x3
    /// The code SDR white gets, 1 being the panel's top code.
    var white: Float = 1

    /// sRGB codes, which macOS converts for whatever display shows them.
    static let srgb = VrPanel(
        space: CGColorSpace(name: CGColorSpace.sRGB)!, fromSrgb: matrix_identity_float3x3)

    private init(space: CGColorSpace, fromSrgb: simd_float3x3) {
        (self.space, self.fromSrgb) = (space, fromSrgb)
    }

    /// The panel of a display with this colour space. Nil when the shader's three steps miss
    /// CoreGraphics' own conversion by more than one code of 1,023: the steps are sRGB's decode, one
    /// matrix and sRGB's encode, and a profile may hold another curve, tables or nothing.
    init?(display: CGColorSpace) {
        guard display.model == .rgb, let linear = CGColorSpaceCreateExtendedLinearized(display),
              let linearSrgb = CGColorSpace(name: CGColorSpace.extendedLinearSRGB)
        else { return nil }
        let columns = [SIMD3<Double>(1, 0, 0), SIMD3(0, 1, 0), SIMD3(0, 0, 1)]
            .compactMap { Self.convert($0, from: linearSrgb, to: linear) }
        guard columns.count == 3 else { return nil }
        let m = simd_double3x3(columns)
        let levels = (0...8).map { Double($0) / 8 }
        for r in levels {
            for g in levels {
                for b in levels {
                    let c = SIMD3(r, g, b)
                    guard let want = Self.convert(c, from: Self.srgb.space, to: display),
                          simd_reduce_max(abs(Self.codes(c, m) - want)) * 1023 <= 1
                    else { return nil }
                }
            }
        }
        self.init(space: display, fromSrgb: simd_float3x3(columns: (
            SIMD3<Float>(m.columns.0), SIMD3<Float>(m.columns.1), SIMD3<Float>(m.columns.2))))
    }

    /// The shader's `srgbToPanel` at `white` 1.
    private static func codes(_ srgb: SIMD3<Double>, _ m: simd_double3x3) -> SIMD3<Double> {
        func each(_ v: SIMD3<Double>, _ f: (Double) -> Double) -> SIMD3<Double> { SIMD3(f(v.x), f(v.y), f(v.z)) }
        return each(m * each(srgb) { $0 <= 0.04045 ? $0 / 12.92 : pow(($0 + 0.055) / 1.055, 2.4) }) {
            let l = min(max($0, 0), 1)
            return l <= 0.0031308 ? 12.92 * l : 1.055 * pow(l, 1 / 2.4) - 0.055
        }
    }

    /// CoreGraphics' own conversion of one colour.
    static func convert(_ c: SIMD3<Double>, from: CGColorSpace, to: CGColorSpace) -> SIMD3<Double>? {
        guard let out = CGColor(colorSpace: from, components: [c.x, c.y, c.z, 1])?
                .converted(to: to, intent: .relativeColorimetric, options: nil)?.components,
              out.count == 4
        else { return nil }
        return SIMD3(out[0], out[1], out[2])
    }
}
#endif
