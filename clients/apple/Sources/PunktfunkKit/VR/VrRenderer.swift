// One refresh of the PS VR2's panel, drawn on the GPU: each eye through its lens mesh, showing
// the newest frame turned to the head's pose over the waiting room and its card of text, and the room
// screen when there is one. It draws into any texture, so the presenter draws into the display link's
// drawable and a test into an offscreen one. The mirror (`VrMirror.swift`) is the same pass over the
// left eye alone, without the lens.
//
// Axes are OpenVR's tracking axes end to end: metres, +x right, +y up, -z forward. An eye looks
// down its own -z; a point of its picture at tangents (x, y-down) looks along (x, -y, -1).

#if os(macOS)
import Metal
import simd

final class VrRenderer {
    /// The converted frames' format, for the target too: the waiting room's dark gradients band in 8
    /// bits.
    static let pixelFormat = VrFrameConverter.pixelFormat

    let device: MTLDevice
    let queue: MTLCommandQueue
    /// The panel the codes are for. Set it before the first frame.
    var panel = VrPanel.srgb
    private let pipeline: MTLRenderPipelineState
    private let converter: VrFrameConverter
    private let eyes: [Eye]
    /// Bound in place of a frame or a card, so the shader always has its textures.
    private let noFrame: MTLTexture
    private let cards: VrCards
    private var frames: VrFrameConverter.Ring
    /// The room screen's textures, and the lens pass that draws it; made for its first picture.
    private var screen: (ring: VrFrameConverter.Ring, pipeline: MTLRenderPipelineState)?
    private let lens: MTLLibrary
    var hasRoomScreen: Bool { screen != nil }
    /// Reused each refresh; only the target changes.
    let pass = MTLRenderPassDescriptor()

    fileprivate struct Eye {
        let vertices: MTLBuffer
        let indices: MTLBuffer
        let count: Int
        let tangents: SIMD4<Float>
        let offset: SIMD3<Float>

        init?(_ device: MTLDevice, _ mesh: Psvr2Lens.Mesh, tangents: SIMD4<Float>, offset: SIMD3<Float>) {
            guard let v = device.makeBuffer(
                    bytes: mesh.vertices, length: mesh.vertices.count * MemoryLayout<Psvr2Lens.Vertex>.stride),
                  let i = device.makeBuffer(bytes: mesh.indices, length: mesh.indices.count * 4)
            else { return nil }
            (vertices, indices, count) = (v, i, mesh.indices.count)
            (self.tangents, self.offset) = (tangents, offset)
        }
    }

    /// What `encode` draws the mirror with: the left eye alone, flat and as large as its target. It
    /// shares nothing that a refresh writes.
    struct Mirror {
        fileprivate let eyes: [Eye]
        fileprivate let pass: MTLRenderPassDescriptor
        /// Takes the room screen's place while there is none. The mirror always draws with one, as only
        /// that pass scales a frame's codes.
        let noScreen: VrRoomScreenPicture
        /// The picture's width and height, in tangents.
        let shape: CGSize
    }

    /// `meshes` overrides the lens meshes, left eye first: a test draws through a plain grid.
    /// `shader` overrides the lens shader for a test.
    init?(optics: Psvr2Optics, meshes: [Psvr2Lens.Mesh]? = nil, shader: String = shaderSource) {
        guard let converter = VrFrameConverter(),
              let library = try? converter.device.makeLibrary(source: shader, options: nil)
        else { return nil }
        let device = converter.device
        let one = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: 1, height: 1, mipmapped: false)
        guard let frames = VrFrameConverter.Ring(device, mipmapped: false), let cards = VrCards(device),
              let noFrame = device.makeTexture(descriptor: one),
              let pipeline = Self.lensPipeline(library, roomScreen: false)
        else { return nil }
        var eyes: [Eye] = []
        for eye in Psvr2Lens.Eye.allCases {
            guard let eye = Eye(device, meshes?[eye.rawValue] ?? optics.mesh(eye),
                                tangents: optics.projection(eye), offset: optics.eyeOffset(eye))
            else { return nil }
            eyes.append(eye)
        }
        self.device = device
        self.converter = converter
        queue = converter.queue
        self.pipeline = pipeline
        self.frames = frames
        lens = library
        self.noFrame = noFrame
        self.cards = cards
        self.eyes = eyes
        Self.clears(pass)
    }

    private static func clears(_ pass: MTLRenderPassDescriptor) {
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].clearColor = MTLClearColor(red: 0, green: 0, blue: 0, alpha: 1)
        pass.colorAttachments[0].storeAction = .store
    }

    func makeMirror() -> Mirror? {
        let left = eyes[0], t = left.tangents
        var flat = Psvr2Lens.grid(cols: 1, rows: 1) { u, v in
            Psvr2Lens.Sample(r: SIMD2(u, v), g: SIMD2(u, v), b: SIMD2(u, v))
        }
        // `vr_lens_vs` gives an eye half of its target, and the mirror's has all of it.
        for i in flat.vertices.indices { flat.vertices[i].position.x *= 2 }
        guard let eye = Eye(device, flat, tangents: t, offset: left.offset),
              let pipeline = Self.lensPipeline(lens, roomScreen: true) else { return nil }
        let pass = MTLRenderPassDescriptor()
        Self.clears(pass)
        return Mirror(eyes: [eye], pass: pass, noScreen: VrRoomScreenPicture(texture: noFrame, pipeline: pipeline),
                      shape: CGSize(width: CGFloat(t.y - t.x), height: CGFloat(t.w - t.z)))
    }

    /// The lens pass. Without the room screen the compiler leaves out all that draws it.
    private static func lensPipeline(_ library: MTLLibrary, roomScreen: Bool) -> MTLRenderPipelineState? {
        let values = MTLFunctionConstantValues()
        var on = roomScreen
        values.setConstantValue(&on, type: .bool, index: 0)
        return VrFrameConverter.state(library, "vr_lens_vs", try? library.makeFunction(name: "vr_lens_fs", constantValues: values))
    }

    /// `VrCards.write`.
    func write(_ words: VrWords) -> UInt64 { cards.write(words) }

    func texture(ofCard number: UInt64) -> MTLTexture { cards[number] }

    /// Encodes both eyes into `target`, a `pixelFormat` texture the panel's size. `room` is the
    /// floor point the waiting room is centred on, `white` the code of SDR white in the light the
    /// panel is in; `screen`'s `frameScale` takes a frame converted for the other light there. The
    /// frame holds both eyes side by side, left first, each drawn with that eye's projection; it
    /// covers the room and a `card` that is not over the game. `screen` covers and dims all but a
    /// card over the game. Allocates nothing of its own. With a `mirror`, `target` has any size and gets
    /// the mirror's one eye.
    func encode(_ cb: MTLCommandBuffer, into target: MTLTexture, view: VrView, room: SIMD3<Float>,
                white: Float = 1, frame: VrFrameDraw? = nil, card: VrCardDraw? = nil,
                screen: VrRoomScreenDraw? = nil, mirror: Mirror? = nil) {
        let pass = mirror?.pass ?? pass, eyes = mirror?.eyes ?? eyes
        pass.colorAttachments[0].texture = target
        guard let encoder = cb.makeRenderCommandEncoder(descriptor: pass) else { return }
        encoder.setRenderPipelineState(screen?.picture.pipeline ?? pipeline)
        if let screen { encoder.setFragmentTexture(screen.picture.texture, index: 2) }
        let texture = frame?.texture ?? noFrame
        encoder.setFragmentTexture(texture, index: 0)
        encoder.setFragmentTexture(card.map { self.texture(ofCard: $0.number) } ?? noFrame, index: 1)
        let head = simd_float3x3(view.orientation)
        for (i, eye) in eyes.enumerated() {
            var side = Float(i)
            let origin = view.position + view.orientation.act(eye.offset)
            var u = VrEyeUniform(
                side: i, origin: origin, axes: head, tangents: eye.tangents, room: room, white: white,
                frame: frame, frameWidth: texture.width, card: card)
            if mirror == nil { // The lens mesh reaches past the panel's edge, into the other eye's half.
                encoder.setScissorRect(MTLScissorRect(x: i * target.width / 2, y: 0, width: target.width / 2, height: target.height))
            }
            encoder.setVertexBuffer(eye.vertices, offset: 0, index: 0)
            encoder.setVertexBytes(&side, length: MemoryLayout<Float>.size, index: 1)
            encoder.setFragmentBytes(&u, length: MemoryLayout<VrEyeUniform>.stride, index: 0)
            if var s = screen?.uniform(eye: origin, axes: head) {
                encoder.setFragmentBytes(&s, length: MemoryLayout<VrRoomScreenUniform>.stride, index: 1)
            }
            encoder.drawIndexedPrimitives(
                type: .triangle, indexCount: eye.count, indexType: .uint32, indexBuffer: eye.indices,
                indexBufferOffset: 0)
        }
        encoder.endEncoding()
    }

    /// Encodes a black `target`.
    func encodeBlack(_ cb: MTLCommandBuffer, into target: MTLTexture) {
        pass.colorAttachments[0].texture = target
        cb.makeRenderCommandEncoder(descriptor: pass)?.endEncoding()
    }

    /// Turns a decoded frame into panel codes once, with the video presenter's own sampling, so
    /// each refresh samples one texture. SDR white gets the code `white`; a PQ frame's highlights
    /// lie above it and roll off onto the top code. Call from one thread at a time. The conversion
    /// runs on the GPU before any refresh encoded after this returns.
    func convert(_ image: ReadyImage, white: Float = 1) -> MTLTexture? {
        converter.convert(image, to: panel, white: white, sdrNits: 80, into: &frames)
    }

    /// `convert` for a picture of the room screen, with mipmaps: the lens pass shrinks it, and fine
    /// text would flicker as the head moves. A flat stream's SDR white is not a VR stream's 80 nits.
    /// Its calls may run beside `convert`'s, one of them at a time.
    func convertRoomScreen(_ image: ReadyImage, white: Float = 1) -> VrRoomScreenPicture? {
        if screen == nil, let ring = VrFrameConverter.Ring(device, mipmapped: true),
           let pipeline = Self.lensPipeline(lens, roomScreen: true) {
            screen = (ring, pipeline)
        }
        guard let pipeline = screen?.pipeline,
              let texture = converter.convert(
                  image, to: panel, white: white, sdrNits: hdrReferenceWhiteNits, into: &screen!.ring)
        else { return nil }
        return VrRoomScreenPicture(texture: texture, pipeline: pipeline)
    }

    static let shaderSource = """
    #include <metal_stdlib>
    using namespace metal;

    struct MeshVertex { float2 position; float2 uvR; float2 uvG; float2 uvB; };

    struct LensOut {
        float4 position [[position]];
        float2 uvR;
        float2 uvG;
        float2 uvB;
    };

    \(VrShader.types)

    vertex LensOut vr_lens_vs(uint vid [[vertex_id]], const device MeshVertex *mesh [[buffer(0)]],
                              constant float &side [[buffer(1)]]) {
        MeshVertex m = mesh[vid];
        LensOut o;
        o.position = float4(side + m.position.x - 1.0, 1.0 - 2.0 * m.position.y, 0.0, 1.0);
        o.uvR = m.uvR;
        o.uvG = m.uvG;
        o.uvB = m.uvB;
        return o;
    }

    \(VrShader.scene)

    // The room screen at a point of the lens's picture, with its cover in alpha. It takes derivatives,
    // so no branch may lead here.
    static float4 onScreen(float2 uv, texture2d<float> screen, constant Eye &e, constant RoomScreen &r) {
        float3 p = r.toScreen * ray(uv, e.tangents);
    \(VrShader.screenAtPoint)
    }

    // One colour channel at a point of the lens's picture; outside the picture the panel is
    // dark. `convert` has scaled the frame to SDR white's code; the room and the card are scaled
    // to it here. Inlined by force: tests compare this shader's pixels with those of shaders built from
    // edited source, and where Metal makes it a call, pixels round differently.
    [[gnu::always_inline]] static float channel(float2 uv, int c, texture2d<float> tex, texture2d<float> card, constant Eye &e,
                         texture2d<float> screen, constant RoomScreen &r) {
        float4 s = 0.0;
        if (SCREEN) s = onScreen(uv, screen, e, r);
        if (any(uv < 0.0) || any(uv > 1.0)) return 0.0;
        float3 d = ray(uv, e.tangents);
        float4 f = framed(d, tex, e);
        if (SCREEN) f.rgb = saturate(f.rgb * r.look.w);
        float3 behind = room(e.origin.xyz, e.head * d, e.room.xyz) * e.room.w;
        behind = carded(behind, d, card, e.card.x, e);
        float3 seen = mix(behind, f.rgb, f.a);
        if (SCREEN) seen = mix(seen * r.look.y, s.rgb, s.a);
        seen = carded(seen, d, card, e.card.y, e);
        return seen[c];
    }

    fragment float4 vr_lens_fs(LensOut in [[stage_in]], constant Eye &e [[buffer(0)]],
                               texture2d<float> tex [[texture(0)]], texture2d<float> card [[texture(1)]],
                               texture2d<float> screen [[texture(2), function_constant(SCREEN)]],
                               constant RoomScreen &r [[buffer(1), function_constant(SCREEN)]]) {
        float3 c = float3(channel(in.uvR, 0, tex, card, e, screen, r), channel(in.uvG, 1, tex, card, e, screen, r),
                          channel(in.uvB, 2, tex, card, e, screen, r));
        return float4(c, 1.0);
    }
    """
}
#endif
