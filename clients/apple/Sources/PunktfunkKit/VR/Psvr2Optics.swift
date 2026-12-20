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

    /// Grid cells across and down each eye's lens mesh. 64 is Halliday's (`Optics.distortionMesh`).
    static let meshCells = 64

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

    func mesh(_ eye: Psvr2Lens.Eye) -> Psvr2Lens.Mesh {
        Psvr2Lens.mesh(distortion.params, eye, cols: Self.meshCells, rows: Self.meshCells)
    }
}
#endif
