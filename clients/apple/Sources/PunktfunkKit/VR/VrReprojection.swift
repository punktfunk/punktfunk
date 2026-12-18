// What a refresh does with the newest frame: turn it to the head's newest pose, hold it as drawn,
// or leave the waiting room alone. The lens shader's `framed` does the same sums per pixel; these
// are the reference the tests hold it to.
//
// Rotation only. Turning a frame for the head's movement as well needs each pixel's depth, which
// the stream does not carry: without it, a near object and the horizon would move alike.

#if os(macOS)
import simd

enum VrReprojection {
    /// The turn from the eye's axes now to the eye's axes the frame was drawn for. Both poses
    /// turn head axes into tracking axes.
    static func toFrame(render: simd_quatf, now: simd_quatf) -> simd_float3x3 {
        simd_float3x3(render.inverse * now)
    }

    /// The eye's ray through a point of its picture, `uv` from the top left.
    static func ray(_ uv: SIMD2<Float>, tangents t: SIMD4<Float>) -> SIMD3<Float> {
        simd_normalize(SIMD3(t.x + uv.x * (t.y - t.x), -(t.z + uv.y * (t.w - t.z)), -1))
    }

    /// Where the frame's picture of this eye shows what the eye sees at `uv` now. Outside 0...1
    /// the frame does not reach; nil is behind the frame's eye.
    static func frameUV(_ uv: SIMD2<Float>, tangents t: SIMD4<Float>, toFrame m: simd_float3x3) -> SIMD2<Float>? {
        let f = m * ray(uv, tangents: t)
        guard f.z < -1e-4 else { return nil }
        let tan = SIMD2(f.x, -f.y) / -f.z
        return (tan - SIMD2(t.x, t.z)) / (SIMD2(t.y, t.w) - SIMD2(t.x, t.z))
    }
}

/// How long a frame stays on the headset, and how.
enum VrFrameRule {
    /// A frame turned to the head shows this long after it arrived. Longer, its frozen motion
    /// reads as a broken game, and the room is calmer. Tune here.
    static let freshS = 0.25
    /// A frame that cannot be turned shows, fixed to the head, this long: about a round trip and
    /// two frames, time for the next frame to carry a pose. Longer, it swims as the head turns.
    static let heldS = 0.1
    /// Then it fades into the room over this long, not cut.
    static let fadeS = 0.15

    enum Use: Equatable {
        case turned(Float), held(Float), room
    }

    /// A frame is turned only with a render pose in the tracking generation of the newest head
    /// pose. A pose from another generation is in other axes, so turning by it would be wrong.
    static func use(ageS: Double, hasRenderPose: Bool, frameGeneration: UInt64?, poseGeneration: UInt64?) -> Use {
        let turnable = hasRenderPose && frameGeneration != nil && frameGeneration == poseGeneration
        let limit = turnable ? freshS : heldS
        let weight = Float(min(max((limit + fadeS - ageS) / fadeS, 0), 1))
        guard weight > 0 else { return .room }
        return turnable ? .turned(weight) : .held(weight)
    }
}
#endif
