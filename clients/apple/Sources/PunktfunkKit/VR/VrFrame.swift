// What a VR presenter holds between two refreshes, and what one refresh makes of the newest frame.
// `VrPresenter` does it for the PS VR2, `VrSpacePresenter` for an Apple Vision Pro.
//
// Axes are OpenVR's tracking axes: metres, +x right, +y up, -z forward.

#if os(macOS) || os(visionOS)
import Metal
import QuartzCore
import simd

/// What the panel is set to, and what a picture's codes are made for.
public enum VrLight: Equatable, Sendable { case sdr, hdr }

/// The head at the moment a refresh is seen: the centre between the eyes, and the turn from head
/// axes to tracking axes.
struct VrView: Equatable {
    var position: SIMD3<Float>
    var orientation: simd_quatf

    static let origin = VrView(position: .zero, orientation: simd_quatf(ix: 0, iy: 0, iz: 0, r: 1))
}

/// The newest frame of the stream, converted.
struct VrFrame {
    let texture: MTLTexture
    /// The light its codes are made for.
    let light: VrLight
    let renderPose: VrRenderPose?
    let generation: UInt64?
    let arrival: CFTimeInterval
    /// Counts the submits, from 1: a refresh tells a frame's first drawing by it.
    let number: UInt64
    /// How its picture is squeezed.
    var shape = VrShape.flat
}

/// A converted frame as one refresh draws it. `toFrame` turns the eye's axes now into the eye's
/// axes the frame was drawn for; `weight` is how much of the frame covers the waiting room; `shape`
/// is how the frame is squeezed (`VrShape`).
struct VrFrameDraw {
    let texture: MTLTexture
    let toFrame: simd_float3x3
    let weight: Float
    var shape = VrShape.flat
}

/// What the caller asked of the room screen, and its newest picture.
struct VrRoomScreenAsked {
    private(set) var state = VrRoomScreenState.hidden
    /// The newest picture and the light its codes are made for. It stays until the next one: one
    /// that was hidden still has to fade out.
    private(set) var picture: (drawn: VrRoomScreenPicture, light: VrLight)?
    /// The picture came since the screen was hidden last.
    private(set) var isNew = false
    /// When the picture came, or when the screen stopped being hidden, if that is later.
    private var since: CFTimeInterval = 0
    /// Counts the wishes for a new place: each `placeRoomScreen`, each recentring on a Vision Pro that finds the
    /// screen aside, and each `hidden`.
    var places = 0

    mutating func take(_ drawn: VrRoomScreenPicture, _ light: VrLight, at now: CFTimeInterval) {
        (picture, isNew, since) = ((drawn, light), true, now)
    }

    mutating func set(_ state: VrRoomScreenState, at now: CFTimeInterval) {
        if state == .hidden {
            (isNew, places) = (false, places + 1)
        } else if self.state == .hidden {
            since = now
        }
        self.state = state
    }

    /// `VrPresentStats.roomScreenWaitS`.
    func waitS(at now: CFTimeInterval) -> Double? { state == .hidden ? nil : now - since }
}

/// The decisions about a frame that every VR presenter takes alike.
protocol VrFrameShowing {}

extension VrFrameShowing {
    typealias Frame = VrFrame

    /// The floor point the waiting room is centred on for a head at `head`: height 0, the floor
    /// that the poses sent to the host stand on.
    static func roomCentre(under head: SIMD3<Float>) -> SIMD3<Float> { SIMD3(head.x, 0, head.z) }

    /// The render pose of frame `f` if this refresh, drawing as `use` says, shows it turned for
    /// the first time. Nil for a repeated drawing, and for a frame held or not shown: a held
    /// frame's render pose may be of another tracking generation than the head's. `last` is the
    /// number of the frame drawn last.
    static func firstDrawing(_ f: Frame?, use: VrFrameRule.Use, last: inout UInt64) -> VrRenderPose? {
        guard let f, use != .room, f.number != last else { return nil }
        last = f.number
        guard case .turned = use else { return nil }
        return f.renderPose
    }

    /// Frame `f` as a refresh seen at `time` draws it, turned to `head`, the head's orientation,
    /// whose tracking generation is `generation`.
    static func frameDraw(_ f: Frame?, seenAt time: CFTimeInterval, head: simd_quatf,
                          generation: UInt64?) -> (frame: VrFrameDraw?, use: VrFrameRule.Use) {
        guard let f else { return (nil, .room) }
        let use = VrFrameRule.use(
            ageS: time - f.arrival, hasRenderPose: f.renderPose != nil,
            frameGeneration: f.generation, poseGeneration: generation)
        switch use {
        case .turned(let w):
            let m = VrReprojection.toFrame(render: f.renderPose!.orientation, now: head)
            return (VrFrameDraw(texture: f.texture, toFrame: m, weight: w, shape: f.shape), use)
        case .held(let w):
            return (VrFrameDraw(texture: f.texture, toFrame: matrix_identity_float3x3, weight: w, shape: f.shape), use)
        case .room:
            return (nil, use)
        }
    }
}
#endif
