// The room screen: a flat game's picture as a large, flat, level screen that stands in the room.
// Where it stands it hides the waiting room and SteamVR's frame, and it dims the rest of them.
//
// The presenter takes its pictures and what the caller wants of it, its render thread decides place
// and weight for each refresh (`VrRoomScreenRule`), and the shader draws it for each eye with the
// newest head pose. Nothing here is allocated or run before the first call.
//
// Axes are the tracking axes: metres, +x right, +y up, -z forward.

#if os(macOS) || os(visionOS)
import Metal
import simd

/// The room screen's numbers. Each is a choice, to be judged with the headset on.
enum VrRoomScreen {
    /// The session's screen that carries the desk's picture.
    static let screen: UInt8 = 1
    /// About 1,460 panel pixels: 2,560 columns give each 1.75 texels, enough for text.
    static let widthDeg: Float = 60
    /// Beyond the card of text, 2 m away, so that the card over it also stands in front of it.
    static let distance: Float = 2.5
    /// The codes of what is behind keep this share, a fifth of their light: the screen is the
    /// brightest thing in view, and the room still shows which way is level.
    static let behind: Float = 0.5
    /// Longer than the card's fade: a field this large that comes in 0.15 s reads as a flash.
    static let fadeS = 0.25
    /// A picture is late after this long: longer than a decoder's wait for a new keyframe.
    static let staleS = 2.0
    /// Within a tracking generation the core moves the floor, in height alone, by 0.25 m or more under a
    /// player who stood up. A change in height above this is taken for that, and the screen goes along. A
    /// head needs 18 m/s for it at 90 Hz, but only a fast duck if refreshes were missed for a while.
    /// Into a new generation, a step of this size in any direction places the screen again.
    static let jumpM: Float = 0.2
    /// A turn of more than this into a new tracking generation places the screen again. The axes are
    /// new, or poses were missing for over 100 ms: nothing here tells the two apart. The tracker also
    /// starts a generation to correct itself by 2° or 3 cm, and the screen must not move for that.
    static let jumpDeg: Float = 15
}

/// What the caller wants of the room screen.
public enum VrRoomScreenState: Sendable {
    /// No screen. The next `shown` waits for a new picture and stands where the head looks then.
    case hidden
    /// Out of sight for a while, as for SteamVR's dashboard. It keeps its place and its panel light.
    case faded
    case shown
}

/// A converted picture of the room screen, and what draws it.
struct VrRoomScreenPicture {
    let texture: MTLTexture
    /// The pass that draws an eye with the room screen in it.
    let pipeline: MTLRenderPipelineState
}

/// The room screen as one refresh draws it.
struct VrRoomScreenDraw {
    let picture: VrRoomScreenPicture
    let place: VrRoomScreenPlace
    let weight: Float
    /// Take the picture's codes, and the eye pictures', from the panel light each was converted for
    /// to the one the panel is in.
    var scale: Float = 1, frameScale: Float = 1

    func uniform(eye: SIMD3<Float>, axes: simd_float3x3) -> VrRoomScreenUniform {
        // The zero matrix takes no ray to the screen: an eye behind its plane sees none.
        let to = place.toScreen(eye: eye, axes: axes, width: picture.texture.width, height: picture.texture.height)
        return VrRoomScreenUniform(
            toScreen: to ?? simd_float3x3(), look: SIMD4(weight, 1 - weight * (1 - VrRoomScreen.behind), scale, frameScale))
    }
}

/// `RoomScreen` in `VrShader.types`, field for field: 64 bytes.
struct VrRoomScreenUniform {
    var toScreen: simd_float3x3
    var look: SIMD4<Float>
}

/// Where the room screen stands: straight ahead of the head it was placed for, upright, its middle
/// at that head's eye height.
struct VrRoomScreenPlace: Equatable {
    var head: SIMD3<Float>
    let ahead: SIMD3<Float>

    /// Ahead of `view`. A head that looks straight up or down points nowhere: the screen then keeps
    /// the direction of `last`.
    init(for view: VrView, last: VrRoomScreenPlace?) {
        head = view.position
        ahead = VrCardPlace.heading(view) ?? last?.ahead ?? SIMD3(0, 0, -1)
    }

    var centre: SIMD3<Float> { head + VrRoomScreen.distance * ahead }

    /// Whether a head at `view` has it ahead, by the steps that place a screen again.
    func isAhead(of view: VrView) -> Bool {
        let new = VrRoomScreenPlace(for: view, last: self)
        return simd_distance(head, new.head) <= VrRoomScreen.jumpM
            && simd_dot(ahead, new.ahead) >= cos(VrRoomScreen.jumpDeg * .pi / 180)
    }

    /// `VrCardPlace.toPlane` for a picture of this size. One higher than wide is as high as
    /// another is wide.
    func toScreen(eye: SIMD3<Float>, axes: simd_float3x3, width: Int, height: Int) -> simd_float3x3? {
        let half = VrRoomScreen.distance * tan(VrRoomScreen.widthDeg / 2 * .pi / 180)
        let size = SIMD2(Float(width), Float(height)) / Float(max(width, height)) * half
        return VrCardPlace.toPlane(
            centre: centre, halfRight: size.x * SIMD3(-ahead.z, 0, ahead.x), halfUp: SIMD3(0, size.y, 0),
            eye: eye, axes: axes)
    }
}

/// Where the room screen stands and how much of it shows, refresh by refresh. Only the
/// render thread uses it; it allocates nothing.
struct VrRoomScreenRule {
    private var place: VrRoomScreenPlace?
    /// The count of wishes for a new place that `place` answers.
    private var placed = 0
    private var weight: Float = 0
    private var last: (time: CFTimeInterval, view: VrView, generation: UInt64?)?

    /// One refresh, seen at `time` by a head at `view` in tracking generation `generation`.
    /// `places` counts the caller's wishes for a new place. Nil when there is no screen; weight 0 is
    /// one that is faded.
    mutating func refresh(_ state: VrRoomScreenState, hasPicture: Bool, places: Int, view: VrView,
                          generation: UInt64?, at time: CFTimeInterval) -> (place: VrRoomScreenPlace, weight: Float)? {
        let step = Float(max(time - (last?.time ?? time), 0) / VrRoomScreen.fadeS)
        // The old place may be in other axes, so the screen moves with no fade.
        if let last, place != nil {
            let moved = view.position - last.view.position
            if last.generation == generation {
                if abs(moved.y) > VrRoomScreen.jumpM { place?.head.y += moved.y }
            } else if simd_length(moved) > VrRoomScreen.jumpM || Self.turned(last.view, view) {
                place = VrRoomScreenPlace(for: view, last: place)
            }
        }
        last = (time, view, generation)
        let wanted = state == .shown && hasPicture
        if wanted, weight == 0, place == nil || placed != places {
            (place, placed) = (VrRoomScreenPlace(for: view, last: place), places)
        }
        if wanted, placed == places {
            weight = min(weight + step, 1)
        } else {
            weight = max(weight - step, 0)
            if weight == 0, state == .hidden || !hasPicture { place = nil }
        }
        return place.map { ($0, weight) }
    }

    private static func turned(_ a: VrView, _ b: VrView) -> Bool {
        abs(simd_dot(a.orientation.vector, b.orientation.vector)) < cos(VrRoomScreen.jumpDeg / 2 * .pi / 180)
    }
}
#endif
