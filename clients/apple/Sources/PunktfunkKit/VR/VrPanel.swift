// The colours a headset's pictures are written in. `VrFrameConverter` writes each frame in their codes.
// On the Mac those are panel codes: the layer carries their colour space, the display's own, so that
// macOS changes nothing on their way to the panel. On a Vision Pro they are Display P3 codes.

#if os(macOS) || os(visionOS)
import CoreGraphics
import simd

struct VrPanel {
    /// The colour space the codes are in.
    let space: CGColorSpace
    /// Linear sRGB and linear BT.2020 to linear `space`.
    let fromSrgb, fromBt2020: simd_float3x3

    private static let linearSrgb = CGColorSpace(name: CGColorSpace.extendedLinearSRGB)!

    /// sRGB codes, which macOS converts for whatever display shows them.
    static let srgb = VrPanel(
        space: CGColorSpace(name: CGColorSpace.sRGB)!, fromSrgb: matrix_identity_double3x3, linear: linearSrgb)!

    private init?(space: CGColorSpace, fromSrgb: simd_double3x3, linear: CGColorSpace) {
        guard let fromBt2020 = Self.matrix(CGColorSpace(name: CGColorSpace.extendedLinearITUR_2020)!, to: linear)
        else { return nil }
        func single(_ m: simd_double3x3) -> simd_float3x3 {
            simd_float3x3(SIMD3<Float>(m.columns.0), SIMD3<Float>(m.columns.1), SIMD3<Float>(m.columns.2))
        }
        (self.space, self.fromSrgb, self.fromBt2020) = (space, single(fromSrgb), single(fromBt2020))
    }

    /// The panel of a display with this colour space. Nil when the shader's three steps miss
    /// CoreGraphics' own conversion by more than one code of 1,023: the steps are sRGB's decode, one
    /// matrix and sRGB's encode, and a profile may hold another curve, tables or nothing.
    init?(display: CGColorSpace) {
        guard display.model == .rgb, let linear = CGColorSpaceCreateExtendedLinearized(display),
              let m = Self.matrix(Self.linearSrgb, to: linear)
        else { return nil }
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
        self.init(space: display, fromSrgb: m, linear: linear)
    }

    /// From one linear space to another.
    private static func matrix(_ from: CGColorSpace, to: CGColorSpace) -> simd_double3x3? {
        let columns = [SIMD3<Double>(1, 0, 0), SIMD3(0, 1, 0), SIMD3(0, 0, 1)]
            .compactMap { convert($0, from: from, to: to) }
        return columns.count == 3 ? simd_double3x3(columns) : nil
    }

    /// The roll-off's ends where SDR white, 80 nits in a VR stream, gets the code `white`. The panel
    /// then reaches `white`^-2.2 above it. The content's peak is the one whose curve starts to
    /// bend exactly at SDR white (`eetfScale`'s `ks`), so no SDR colour moves. At `white` 1 both ends
    /// are SDR white: highlights are cut there.
    static func rollOff(white: Float) -> HdrTargetUniform {
        func code(_ nits: Double) -> Double {
            let p = pow(nits / 10000, 0.1593017578125)
            return pow((0.8359375 + 18.8515625 * p) / (1 + 18.6875 * p), 78.84375)
        }
        let peak = 80 * pow(Double(white), -2.2)
        let p = pow(3 * code(peak) - 2 * code(80), 1 / 78.84375)
        let content = 10000 * pow((p - 0.8359375) / (18.8515625 - 18.6875 * p), 1 / 0.1593017578125)
        return HdrTargetUniform(srcNits: Float(max(content, peak)), dstNits: Float(peak))
    }

    /// The shader's `srgbToPanel` with SDR white at the top code.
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
