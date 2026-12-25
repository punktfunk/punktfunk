// What the PS VR2's lenses do to a picture, in the two forms that need it: the per-eye
// projection and eye offset a VR connect describes to the host, and the lens meshes the
// presenter draws through. Both come from one lens calibration and the IPD dial.

#if os(macOS)
import simd

/// The PS VR2's optics for one session. The projection is the lens model's fixed field of view
/// (`Psvr2Lens.fov`): the calibration moves where each panel pixel lands in that picture, not
/// the picture's edges. The eyes sit half the IPD dial either side of the head's centre.
public struct Psvr2Optics: Sendable, Equatable {
    public var distortion: Psvr2Distortion
    /// The IPD dial, mm, as `Psvr2Status.ipdMM` reads it; kept within the dial's 59 to 72.
    public var ipdMM: UInt8

    /// Each eye's lens mesh is rings around the lens's centre, cut by spokes. With this many the straight
    /// lines between its points stay within a fifth of a panel pixel of the lens model, which bends most
    /// at the rim. A square grid that good has over six times the points, and each refresh draws them all.
    static let rings = 241, spokes = 256
    /// The squared radius the rings step evenly towards. With 241 rings one of them lies at 0.943, where
    /// the lens model has a sharp corner in blue. A number of rings or an end that puts the corner between
    /// two rings makes the largest error a third larger.
    static let ringsEnd: Float = 1.255

    public init(distortion: Psvr2Distortion, ipdMM: UInt8) {
        self.distortion = distortion
        self.ipdMM = min(max(ipdMM, 59), 72)
    }

    /// One eye's tangents as OpenVR's `GetProjectionRaw` gives them: left, right, top, bottom,
    /// with y down, so top is negative. A picture's u runs from left to right and its v from top
    /// to bottom.
    func projection(_ eye: Psvr2Lens.Eye) -> SIMD4<Float> {
        let f = Psvr2Lens.fov(eye)
        return SIMD4(tan(f.left), tan(f.right), -tan(f.up), -tan(f.down))
    }

    /// One eye's offset from the head's centre in head axes, metres.
    func eyeOffset(_ eye: Psvr2Lens.Eye) -> SIMD3<Float> {
        let half = Float(ipdMM) / 2000
        return SIMD3(eye == .left ? -half : half, 0, 0)
    }

    /// The headset as a VR connect describes it, with the refresh rates the panel offers and how
    /// far it reaches above SDR white.
    public func headset(refreshMilliHz: [UInt32], peakOverSdrWhite: Float = 1) -> VrHeadset {
        VrHeadset(
            leftProjection: projection(.left), rightProjection: projection(.right),
            leftEyeOffset: eyeOffset(.left), rightEyeOffset: eyeOffset(.right),
            refreshMilliHz: refreshMilliHz, peakOverSdrWhite: peakOverSdrWhite)
    }

    /// The lens mesh of one eye. It reaches past the eye's half of the panel on every side.
    func mesh(_ eye: Psvr2Lens.Eye) -> Psvr2Lens.Mesh {
        // Lengths are `Psvr2Lens.sample`'s, from the lens's centre: the panel is 1.879 high in them, and
        // `middle` is where its middle lies.
        let c = distortion.params, middle = eye == .left ? SIMD2(c[0], c[1]) : SIMD2(c[2], c[3])
        let halfPanel = SIMD2<Float>(0.980_392_2, 1) * 0.939_498_7
        /// Along a spoke by `ring`, around by `spoke`, both 0 to 1. The rings stand evenly in the squared
        /// radius, as the lens model's table does. The last but one has a squared radius of 1.25, where
        /// every colour is dark; the last has a radius of 2 and lies outside the panel's corners.
        func point(_ ring: Float, _ spoke: Float) -> SIMD2<Float> {
            let radius = ring == 1 ? 2 : (ring * Self.ringsEnd).squareRoot()
            // The last spoke is the first one again, to the bit: no gap opens between them.
            let angle = spoke == 1 ? 0 : spoke * 2 * .pi
            return ((radius * SIMD2(cos(angle), sin(angle)) - middle) / halfPanel + 1) / 2
        }
        var mesh = Psvr2Lens.grid(cols: Self.rings, rows: Self.spokes) {
            let p = point($0, $1)
            return Psvr2Lens.sample(c, eye, u: p.x, v: p.y)
        }
        for i in mesh.vertices.indices {
            let at = mesh.vertices[i].position
            mesh.vertices[i].position = point(at.x, at.y)
        }
        return mesh
    }
}
#endif
