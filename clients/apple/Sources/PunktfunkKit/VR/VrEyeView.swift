// The sums between a Vision Pro's views and the stream's eyes, the headset description made of them,
// and the head's pose as a refresh used it. No Apple framework but simd: the tests run on the Mac, and
// `VrSpaceRenderer`'s shader is held to them.
//
// Axes are the tracking axes: metres, +x right, +y up, -z forward. ARKit's are the same. Tangents are
// left, right, top, bottom with y down, so left and top are negative.

#if os(macOS) || os(visionOS)
import simd

/// One view (`CONTEXT.md`) as the system gives it for one frame.
struct VrEyeView: Equatable {
    /// View axes into clip space, reverse-Z: depth is 1 at the near plane and 0 far away.
    let projection: simd_float4x4
    /// View axes into head axes.
    let toHead: simd_float4x4

    /// Its field, in the view's own axes.
    var tangents: SIMD4<Float> {
        let (sx, sy, cx, cy) = (projection[0][0], projection[1][1], projection[2][0], projection[2][1])
        return SIMD4((cx - 1) / sx, (cx + 1) / sx, -(cy + 1) / sy, (1 - cy) / sy)
    }

    /// The eye's place in the head, and the turn from view axes to head axes.
    var offset: SIMD3<Float> { Self.xyz(toHead[3]) }
    var axes: simd_float3x3 { simd_float3x3(Self.xyz(toHead[0]), Self.xyz(toHead[1]), Self.xyz(toHead[2])) }

    /// Which half of a stream's frame is its own: 0 left, 1 right.
    var side: Int { toHead[3].x > 0 ? 1 : 0 }

    /// The tangents of its stream eye (`CONTEXT.md`): the least that cover the view's border. A turn
    /// keeps the border's four edges straight, so the corners reach furthest.
    var streamTangents: SIMD4<Float> {
        let t = tangents
        let corners = [SIMD2(t.x, t.z), SIMD2(t.y, t.z), SIMD2(t.x, t.w), SIMD2(t.y, t.w)].map {
            let ray = axes * SIMD3($0.x, -$0.y, -1)
            return SIMD2(ray.x, -ray.y) / -ray.z
        }
        let low = corners.reduce(corners[0], simd_min), high = corners.reduce(corners[0], simd_max)
        return SIMD4(low.x, high.x, low.y, high.y)
    }

    /// The ray through a point of the view, `uv` from the top left, in head axes.
    func ray(_ uv: SIMD2<Float>) -> SIMD3<Float> { axes * VrReprojection.ray(uv, tangents: tangents) }

    /// The projection's numbers a, b, c, d that give a point its depth, (a z + b) / (c z + d), from its
    /// z in view axes. That z is negative ahead.
    var depthTerms: SIMD4<Float> { SIMD4(projection[2][2], projection[3][2], projection[2][3], projection[3][3]) }

    func depth(z: Float) -> Float {
        let k = depthTerms
        return (k.x * z + k.y) / (k.z * z + k.w)
    }

    private static func xyz(_ v: SIMD4<Float>) -> SIMD3<Float> { SIMD3(v.x, v.y, v.z) }
}

extension VrReprojection {
    /// `frameUV` for a point of a view: where the stream eye's picture, which covers `tangents` in a
    /// frame of shape `k`, shows what the view sees at `uv` now.
    static func frameUV(_ uv: SIMD2<Float>, view: VrEyeView, tangents: SIMD4<Float>, toFrame m: simd_float3x3,
                        shape k: SIMD2<Float> = VrShape.flat) -> SIMD2<Float>? {
        frameUV(ray: view.ray(uv), tangents: tangents, toFrame: m, shape: k)
    }
}

extension VrHeadset {
    /// The headset with these views, at `milliHz`. SDR white is its peak and it tells no gaze. A single
    /// view, as the simulator draws, stands for both eyes. Nil without a view.
    init?(views: [VrEyeView], milliHz: UInt32) {
        guard let left = views.first(where: { $0.side == 0 }) ?? views.first,
              let right = views.first(where: { $0.side == 1 }) ?? views.first else { return nil }
        self.init(
            leftProjection: left.streamTangents, rightProjection: right.streamTangents,
            leftEyeOffset: left.offset, rightEyeOffset: right.offset,
            refreshMilliHz: [milliHz], strongestShape: VrFrameShapes.preferred)
    }

    /// The tangents of the eye on `side`, 0 left and 1 right.
    func projection(side: Int) -> SIMD4<Float> { side == 0 ? leftProjection : rightProjection }
}

/// The display's refresh rate, read off the moments its pictures are due. The system tells it nowhere.
struct VrRefreshRate {
    /// The rates of the Vision Pro's displays.
    static let known = [90.0, 96, 100, 120]
    /// A sixth of a second at 90 Hz.
    static let gaps = 16

    private var last: (time: Double, frame: UInt64)?
    private var seen: [Double] = []

    /// Notes a picture due at `time`, in seconds, as the display's picture number `frame`: a missed refresh
    /// leaves a number out. The rate in millihertz once there are enough.
    mutating func due(at time: Double, frame: UInt64) -> UInt32? {
        if let last, time > last.time, frame > last.frame {
            seen.append((time - last.time) / Double(frame - last.frame))
        }
        last = (time, frame)
        return seen.count >= Self.gaps ? Self.milliHz(seen) : nil
    }

    /// The nearest known rate, or the measured one where none is within 1%: half the way from 96 to
    /// 100 Hz is 2%. The median, so that odd gaps change nothing while they are fewer than half.
    static func milliHz(_ gaps: [Double]) -> UInt32? {
        guard !gaps.isEmpty else { return nil }
        let hz = 1 / gaps.sorted()[gaps.count / 2]
        let near = known.min { abs($0 - hz) < abs($1 - hz) }!
        return UInt32(((abs(near - hz) <= near * 0.01 ? near : hz) * 1000).rounded())
    }
}

/// The wearer's head as one refresh used it.
public struct VrHeadPose: Sendable, Equatable {
    /// Metres a second, a sprinter's speed. Over it the origin moved, not the head.
    static let fastestMove: Float = 10
    /// Radians a second, about twice what a hard shake of the head reaches. Over it the origin turned.
    static let fastestTurn: Float = 30

    /// The moment it is predicted for, `CLOCK_UPTIME_RAW`: the refresh's own.
    public var uptimeNs: Int64
    /// Poses of two generations have different origins (`CONTEXT.md`).
    public var trackingGeneration: UInt64
    public var body: VrBody

    /// The head at `toTracking`, head axes into tracking axes, after the pose `last`. It starts a tracking
    /// generation when the wearer `recentred`, or when no head goes the way from `last` in that time.
    ///
    /// It moves as that way says, and stands still where the way tells nothing: a new generation, lost
    /// tracking, or a time that did not pass or is over 100 ms.
    init(_ toTracking: simd_float4x4, tracking: VrBody.Tracking, uptimeNs: Int64, recentred: Bool = false,
         after last: VrHeadPose?) {
        let at = toTracking[3]
        (self.uptimeNs, trackingGeneration) = (uptimeNs, last?.trackingGeneration ?? 1)
        body = VrBody(position: SIMD3(at.x, at.y, at.z), orientation: simd_quatf(toTracking), tracking: tracking)
        guard let last else { return }
        let move = body.position - last.body.position, turn = Self.turn(from: last.body.orientation, to: body.orientation)
        // Half the shortest refresh at the least: two poses for nearly one moment differ by noise alone.
        let seconds = max(Float(uptimeNs - last.uptimeNs) / 1e9, 1 / 240)
        guard !recentred, simd_length(move) <= Self.fastestMove * seconds, simd_length(turn) <= Self.fastestTurn * seconds else {
            trackingGeneration += 1
            return
        }
        guard tracking != .lost, last.body.tracking != .lost, uptimeNs > last.uptimeNs, seconds <= 0.1 else { return }
        body.angularVelocity = turn / seconds
        if tracking == .tracked, last.body.tracking == .tracked { body.linearVelocity = move / seconds }
    }

    /// The shortest turn from one orientation to another, in tracking axes: its axis times its angle.
    static func turn(from a: simd_quatf, to b: simd_quatf) -> SIMD3<Float> {
        let q = b * a.inverse, v = q.real < 0 ? -q.imag : q.imag
        let sine = simd_length(v) // of half the angle
        return sine > 1e-6 ? v / sine * 2 * atan2(sine, abs(q.real)) : v * 2
    }

    /// The head this pose puts in the picture.
    var view: VrView { VrView(position: body.position, orientation: body.orientation) }
}
#endif
