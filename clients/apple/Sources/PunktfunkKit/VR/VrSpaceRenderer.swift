// One view of a Vision Pro, drawn on the GPU: the newest frame turned to the head's pose over the
// waiting room, the room screen and the card of text, with the depth of each. It draws into any
// textures, so the presenter draws into the compositor's drawable and a test into its own.
//
// The compositor undoes the lens, wants linear Display P3 with SDR white at 1, and depth reverse-Z: it
// moves each pixel by its depth when the head has moved on since the pose. Everything is mixed in
// Display P3 codes, which are on sRGB's curve, and made linear at the end.
//
// An HDR frame would need frame textures that hold light above SDR white, half-float ones, and the
// display's headroom as the end of the roll-off. Until then its highlights are cut at SDR white.
//
// Axes are the tracking axes: metres, +x right, +y up, -z forward.

#if os(macOS) || os(visionOS)
import CoreGraphics
import Metal
import simd

final class VrSpaceRenderer {
    /// The stream carries no depth, so all of a frame stands this far away, and so does what the waiting
    /// room shows beyond it. From there a step of the head moves nothing one could see.
    static let farM: Float = 100

    /// Where one view goes.
    struct Target {
        let colour, depth: MTLTexture
        var slice = 0
        let viewport: MTLViewport
        var rateMap: MTLRasterizationRateMap?
        /// The first view in these textures. A later one keeps what is there.
        var clears = true
    }

    /// What a refresh shows, the same for each of its views.
    struct Scene {
        let head: VrView
        /// The floor point the waiting room is centred on.
        let room: SIMD3<Float>
        var frame: VrFrameDraw?
        var card: VrCardDraw?
        var screen: VrRoomScreenDraw?
    }

    let device: MTLDevice
    let queue: MTLCommandQueue
    private let converter: VrFrameConverter
    /// The colours the codes are in: Display P3 with sRGB's curve.
    private let panel = VrPanel(display: CGColorSpace(name: CGColorSpace.displayP3)!) ?? .srgb
    private let cards: VrCards
    private var frames, screens: VrFrameConverter.Ring
    /// Bound in place of a frame or a card, so the shader always has its textures.
    private let nothing: MTLTexture
    private let depthState: MTLDepthStencilState
    private let plain, withScreen: MTLRenderPipelineState

    /// `colour` and `depth` are the targets' formats, `shader` overrides the shader for a test. Nil
    /// without a Metal device.
    init?(colour: MTLPixelFormat = .rgba16Float, depth: MTLPixelFormat = .depth32Float, shader: String = shaderSource) {
        guard let converter = VrFrameConverter() else { return nil }
        let device = converter.device
        let one = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 1, height: 1, mipmapped: false)
        // Everything lies in one pass and each pixel is drawn once.
        let always = MTLDepthStencilDescriptor()
        (always.depthCompareFunction, always.isDepthWriteEnabled) = (.always, true)
        guard let library = try? device.makeLibrary(source: shader, options: nil),
              let cards = VrCards(device), let nothing = device.makeTexture(descriptor: one),
              let frames = VrFrameConverter.Ring(device, mipmapped: false),
              let screens = VrFrameConverter.Ring(device, mipmapped: true),
              let depthState = device.makeDepthStencilState(descriptor: always)
        else { return nil }
        func pipeline(roomScreen: Bool) -> MTLRenderPipelineState? {
            let values = MTLFunctionConstantValues(), d = MTLRenderPipelineDescriptor()
            var on = roomScreen
            values.setConstantValue(&on, type: .bool, index: 0)
            d.vertexFunction = library.makeFunction(name: "vr_space_vs")
            d.fragmentFunction = try? library.makeFunction(name: "vr_space_fs", constantValues: values)
            d.colorAttachments[0].pixelFormat = colour
            d.depthAttachmentPixelFormat = depth
            return try? device.makeRenderPipelineState(descriptor: d)
        }
        guard let plain = pipeline(roomScreen: false), let withScreen = pipeline(roomScreen: true) else { return nil }
        (self.device, queue, self.converter, self.cards, self.nothing) = (device, converter.queue, converter, cards, nothing)
        (self.frames, self.screens, self.depthState) = (frames, screens, depthState)
        (self.plain, self.withScreen) = (plain, withScreen)
    }

    /// `VrCards.write`.
    func write(_ words: VrWords) -> UInt64 { cards.write(words) }

    func texture(ofCard number: UInt64) -> MTLTexture { cards[number] }

    /// Turns a decoded frame into codes once, so each refresh samples one texture. Call from one thread at a
    /// time. The conversion runs on the GPU before any refresh encoded on `queue` after this returns.
    func convert(_ image: ReadyImage) -> MTLTexture? {
        converter.convert(image, to: panel, white: 1, sdrNits: 80, into: &frames)
    }

    /// `convert` for a picture of the room screen, with mipmaps. Its calls may run beside `convert`'s, one
    /// of them at a time.
    func convertRoomScreen(_ image: ReadyImage) -> VrRoomScreenPicture? {
        converter.convert(image, to: panel, white: 1, sdrNits: hdrReferenceWhiteNits, into: &screens)
            .map { VrRoomScreenPicture(texture: $0, pipeline: withScreen) }
    }

    /// Encodes one view into `target`. `tangents` are what the eye's picture in the frame covers: those of
    /// the headset description the host drew it for. The system may have changed the view since.
    ///
    /// A pass a view, whatever the layout. Every eye draws three vertices, so there is no geometry to share.
    func encode(_ cb: MTLCommandBuffer, into target: Target, view: VrEyeView, tangents: SIMD4<Float>, scene: Scene) {
        let pass = MTLRenderPassDescriptor(), action = target.clears ? MTLLoadAction.clear : .load
        pass.colorAttachments[0].texture = target.colour
        pass.colorAttachments[0].slice = target.slice
        pass.colorAttachments[0].loadAction = action
        pass.colorAttachments[0].clearColor = MTLClearColor(red: 0, green: 0, blue: 0, alpha: 1)
        pass.colorAttachments[0].storeAction = .store
        pass.depthAttachment.texture = target.depth
        pass.depthAttachment.slice = target.slice
        pass.depthAttachment.loadAction = action
        pass.depthAttachment.clearDepth = 0
        pass.depthAttachment.storeAction = .store
        pass.rasterizationRateMap = target.rateMap
        guard let encoder = cb.makeRenderCommandEncoder(descriptor: pass) else { return }
        let texture = scene.frame?.texture ?? nothing, axes = simd_float3x3(scene.head.orientation)
        let origin = scene.head.position + axes * view.offset
        var eye = VrEyeUniform(
            side: view.side, origin: origin, axes: axes, tangents: tangents, room: scene.room, white: 1,
            frame: scene.frame, frameWidth: texture.width, card: scene.card)
        var place = VrSpaceUniform(toHead: view.axes, tangents: view.tangents, depth: view.depthTerms)
        encoder.setRenderPipelineState(scene.screen?.picture.pipeline ?? plain)
        encoder.setDepthStencilState(depthState)
        encoder.setViewport(target.viewport)
        encoder.setFragmentTexture(texture, index: 0)
        encoder.setFragmentTexture(scene.card.map { cards[$0.number] } ?? nothing, index: 1)
        encoder.setFragmentBytes(&eye, length: MemoryLayout<VrEyeUniform>.stride, index: 0)
        if let screen = scene.screen {
            var uniform = screen.uniform(eye: origin, axes: axes)
            encoder.setFragmentTexture(screen.picture.texture, index: 2)
            encoder.setFragmentBytes(&uniform, length: MemoryLayout<VrRoomScreenUniform>.stride, index: 1)
        }
        encoder.setFragmentBytes(&place, length: MemoryLayout<VrSpaceUniform>.stride, index: 2)
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        encoder.endEncoding()
    }

    /// `Eye`'s axes are the stream eye's here: the head's, at the view's place.
    static let shaderSource = """
    #include <metal_stdlib>
    using namespace metal;

    \(VrShader.types)

    \(VrShader.scene)

    static float4 onScreen(float3 p, texture2d<float> screen, constant RoomScreen &r) {
    \(VrShader.screenAtPoint)
    }

    // `VrSpaceUniform` in Swift.
    struct View {
        float3x3 toHead;   // view axes into head axes
        float4 tangents;   // the view's own field: left, right, top, bottom with y down
        float4 depth;      // `VrEyeView.depthTerms`
    };

    // The place in the view is interpolated. `position` counts the texture's own pixels, and under a
    // rate map those are not evenly spread over the view.
    struct SpaceOut { float4 position [[position]]; float2 uv [[center_no_perspective]]; };

    vertex SpaceOut vr_space_vs(uint id [[vertex_id]]) {
        SpaceOut o;
        o.uv = float2((id << 1) & 2, id & 2);
        o.position = float4(o.uv.x * 2.0 - 1.0, 1.0 - o.uv.y * 2.0, 0.0, 1.0);
        return o;
    }

    // How much of what is behind it the card hides along `d`.
    static float cardCover(float3 d, texture2d<float> card, float weight, constant Eye &e) {
        return 1.0 - (carded(1.0, d, card, weight, e) - carded(0.0, d, card, weight, e)).x;
    }

    static float3 lightOf(float3 code) {
        return select(pow((code + 0.055) / 1.055, 2.4), code / 12.92, code <= 0.04045);
    }

    constant float FAR = \(farM);

    struct SpacePixel { float4 colour [[color(0)]]; float depth [[depth(any)]]; };

    fragment SpacePixel vr_space_fs(SpaceOut in [[stage_in]], constant Eye &e [[buffer(0)]],
                                    constant View &w [[buffer(2)]],
                                    texture2d<float> tex [[texture(0)]], texture2d<float> card [[texture(1)]],
                                    texture2d<float> screen [[texture(2), function_constant(SCREEN)]],
                                    constant RoomScreen &r [[buffer(1), function_constant(SCREEN)]]) {
        float3 v = ray(in.uv, w.tangents), d = w.toHead * v, world = e.head * d;
        float4 s = 0.0;
        if (SCREEN) s = onScreen(r.toScreen * d, screen, r);
        float4 f = framed(d, tex, e);
        float3 seen = carded(room(e.origin.xyz, world, e.room.xyz), d, card, e.card.x, e);
        seen = mix(seen, f.rgb, f.a);
        if (SCREEN) seen = mix(seen * r.look.y, s.rgb, s.a);
        seen = carded(seen, d, card, e.card.y, e);

        // How far along the ray the thing lies that gives this pixel most of its light. In the order they
        // cover each other; the card's and the screen's rays reach their plane where z is 1.
        float far = FAR / -v.z, at = far;
        if (world.y < -1e-4 && e.origin.y > e.room.y) at = min(far, (e.room.y - e.origin.y) / world.y);
        float onCard = 1.0 / (e.toCard * d).z;
        if (cardCover(d, card, e.card.x, e) > 0.5) at = onCard;
        if (f.a > 0.5) at = far;
        if (SCREEN) { if (s.a > 0.5) at = 1.0 / (r.toScreen * d).z; }
        if (cardCover(d, card, e.card.y, e) > 0.5) at = onCard;

        SpacePixel o;
        o.colour = float4(lightOf(seen), 1.0);
        float z = at * v.z;
        o.depth = (w.depth.x * z + w.depth.y) / (w.depth.z * z + w.depth.w);
        return o;
    }
    """
}

/// The space shader's `View`, field for field: 80 bytes.
struct VrSpaceUniform {
    var toHead: simd_float3x3
    var tangents: SIMD4<Float>
    var depth: SIMD4<Float>
}
#endif
