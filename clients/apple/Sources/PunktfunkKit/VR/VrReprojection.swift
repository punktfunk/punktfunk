// What a refresh does with the newest frame: turn it to the head's newest pose, hold it as drawn,
// or leave the waiting room alone. `framed` in `VrShader.scene` does the same sums per pixel; these
// are the reference the tests hold it to.
//
// Rotation only. Turning a frame for the head's movement as well needs each pixel's depth, which
// the stream does not carry: without it, a near object and the horizon would move alike.
//
// A frame may be squeezed towards its rim. `VrShape` holds that curve, which is undone after the turn.

#if os(macOS) || os(visionOS)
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

    /// Where the picture of this eye in a frame of shape `k` shows what the eye sees at `uv` now.
    /// Outside 0...1 the frame does not reach; nil is behind the frame's eye.
    static func frameUV(_ uv: SIMD2<Float>, tangents t: SIMD4<Float>, toFrame m: simd_float3x3,
                        shape k: SIMD2<Float> = VrShape.flat) -> SIMD2<Float>? {
        frameUV(ray: ray(uv, tangents: t), tangents: t, toFrame: m, shape: k)
    }

    /// `frameUV` along a ray in the eye's axes, whose picture covers `t`.
    static func frameUV(ray: SIMD3<Float>, tangents t: SIMD4<Float>, toFrame m: simd_float3x3,
                        shape k: SIMD2<Float>) -> SIMD2<Float>? {
        let f = m * ray
        guard f.z < -1e-4 else { return nil }
        let window = VrShape.window(t, k)
        return (VrShape.squeeze(SIMD2(f.x, -f.y) / -f.z, k) - window.lowHalf) / window.highHalf
    }
}

/// A frame's shape (`CONTEXT.md`): how strongly its picture is squeezed towards its rim, one number k
/// for x and one for y. The curve works on tangents from straight ahead, each axis by itself. At k = 1
/// it is the sine law the PS VR2's lens follows, so the picture is about as dense as the panel; at 0
/// nothing changes.
enum VrShape {
    static let flat = SIMD2<Float>.zero

    /// The curve: where the tangents `x` lie in a picture of shape `k`.
    static func squeeze(_ x: SIMD2<Float>, _ k: SIMD2<Float>) -> SIMD2<Float> { x / (1 + k * k * x * x).squareRoot() }

    /// The way back through the curve.
    static func unsqueeze(_ p: SIMD2<Float>, _ k: SIMD2<Float>) -> SIMD2<Float> { p / (1 - k * k * p * p).squareRoot() }

    /// Where the picture of an eye with tangents `t` lies on the curve: its left and top, its width
    /// and height.
    static func window(_ t: SIMD4<Float>, _ k: SIMD2<Float>) -> SIMD4<Float> {
        let from = squeeze(SIMD2(t.x, t.z), k)
        return SIMD4(lowHalf: from, highHalf: squeeze(SIMD2(t.y, t.w), k) - from)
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
