// The room screen: a flat game's picture as a large, flat, level screen that stands in the room.
// It hides the game's eye pictures and the waiting room where it stands, and dims the rest of them.
//
// `VrPresenter` takes its pictures and what the caller wants of it, its link thread decides place
// and weight for each refresh (`VrRoomScreenRule`), and the lens shader draws it for each eye with
// the newest head pose. Nothing here is allocated or run before the first call.
//
// Axes are the tracking axes: metres, +x right, +y up, -z forward.

#if os(macOS)
import Metal
import simd

/// The room screen's numbers. Each is a choice, to be judged with the headset on.
enum VrRoomScreen {
    /// About 1,460 panel pixels: 2,560 columns give each 1.75 texels, enough for text.
    static let widthDeg: Float = 60
    /// Beyond the card of text, 2 m away, so that the card over it also stands in front of it.
    static let distance: Float = 2.5
    /// The panel codes of what is behind keep this share, a fifth of their light: the game is the
    /// brightest thing in view, and the room still shows which way is level.
    static let behind: Float = 0.5
    /// Longer than the card's fade: a field this large that comes in 0.15 s reads as a flash.
    static let fadeS = 0.25
    /// A picture is late after this long: longer than a decoder's wait for a new keyframe.
    static let staleS = 2.0
    /// The axes moved, not the head, when it is this much further on at the next refresh: a head would
    /// need 18 m/s at 90 Hz. The floor moves by at least 0.25 m under a player who stood up.
    static let jumpM: Float = 0.2
    /// The same for a turn, but only into a new tracking generation: a fast head turns 11° in a
    /// refresh. The tracker also starts one when it corrects itself by 2° or 3 cm, in the same axes,
    /// and the screen must not move for that.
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
    /// The lens pass with the room screen in it.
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

/// The lens shader's `RoomScreen`, field for field: 64 bytes.
struct VrRoomScreenUniform {
    var toScreen: simd_float3x3
    var look: SIMD4<Float>
}

/// Where the room screen stands: straight ahead of the head it was placed for, upright, its middle
/// at that head's eye height.
struct VrRoomScreenPlace: Equatable {
    let head: SIMD3<Float>
    let ahead: SIMD3<Float>

    /// Ahead of `view`. A head that looks straight up or down points nowhere: the screen then keeps
    /// the direction of `last`.
    init(for view: VrView, last: VrRoomScreenPlace?) {
        head = view.position
        ahead = VrCardPlace.heading(view) ?? last?.ahead ?? SIMD3(0, 0, -1)
    }

    var centre: SIMD3<Float> { head + VrRoomScreen.distance * ahead }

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

/// Where the room screen stands and how much of it shows, refresh by refresh. The link thread's own;
/// it allocates nothing.
struct VrRoomScreenRule {
    private var place: VrRoomScreenPlace?
    /// The caller's count of `placeRoomScreen` that `place` answers.
    private var placed = 0
    private var weight: Float = 0
    private var last: (time: CFTimeInterval, view: VrView, generation: UInt64?)?

    /// One refresh, seen at `time` by a head at `view` in tracking generation `generation`.
    /// `places` counts the caller's wishes for a new place. Nil when there is no screen; weight 0 is
    /// one that is faded.
    mutating func refresh(_ state: VrRoomScreenState, hasPicture: Bool, places: Int, view: VrView,
                          generation: UInt64?, at time: CFTimeInterval) -> (place: VrRoomScreenPlace, weight: Float)? {
        let step = Float((time - (last?.time ?? time)) / VrRoomScreen.fadeS)
        // The old place is in other axes, so the screen moves with no fade.
        if let last, place != nil, Self.jumped(last.view, view, sameGeneration: last.generation == generation) {
            place = VrRoomScreenPlace(for: view, last: place)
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

    private static func jumped(_ a: VrView, _ b: VrView, sameGeneration: Bool) -> Bool {
        if simd_distance(a.position, b.position) > VrRoomScreen.jumpM { return true }
        let half = abs(simd_dot(a.orientation.vector, b.orientation.vector))
        return !sameGeneration && half < cos(VrRoomScreen.jumpDeg / 2 * .pi / 180)
    }
}
#endif
