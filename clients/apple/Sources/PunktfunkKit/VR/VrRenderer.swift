// One refresh of the PS VR2's panel, drawn on the GPU: each eye through its lens mesh, showing
// the newest frame turned to the head's pose over the waiting room and its card of text, and the room
// screen when there is one. It draws into any texture, so the presenter draws into the display link's
// drawable and a test into an offscreen one. The mirror (`VrMirror.swift`) is the same pass over the
// left eye alone, without the lens.
//
// Axes are OpenVR's tracking axes end to end: metres, +x right, +y up, -z forward. An eye looks
// down its own -z; a point of its picture at tangents (x, y-down) looks along (x, -y, -1).

#if os(macOS)
import CoreVideo
import Metal
import simd

/// The head at the moment a refresh is seen: the centre between the eyes, and the turn from head
/// axes to tracking axes.
struct VrView: Equatable {
    var position: SIMD3<Float>
    var orientation: simd_quatf

    static let origin = VrView(position: .zero, orientation: simd_quatf(ix: 0, iy: 0, iz: 0, r: 1))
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

/// The lens shader's `Eye`, field for field: 256 bytes.
struct VrEyeUniform {
    var head: simd_float3x3
    var toFrame: simd_float3x3
    var toCard: simd_float3x3
    var tangents: SIMD4<Float>
    var origin: SIMD4<Float>
    var frame: SIMD4<Float>
    var room: SIMD4<Float>
    var card: SIMD4<Float>
    var shape: SIMD2<Float>
    var window: SIMD4<Float>
}

final class VrRenderer {
    /// Panel codes in 10 bits, for the converted frames and the target alike: the lens pass
    /// resamples every pixel, and the waiting room's dark gradients band in 8. The first presenter
    /// prototype showed this format on the headset at 120 Hz.
    static let pixelFormat: MTLPixelFormat = .bgr10a2Unorm

    let device: MTLDevice
    let queue: MTLCommandQueue
    /// The panel the codes are for. Set it before the first frame.
    var panel = VrPanel.srgb
    private let pipeline: MTLRenderPipelineState
    /// `convert`'s passes: a frame in two planes, and one in three, in SDR and in PQ.
    private let biplanar, planar, pqBiplanar, pqPlanar: MTLRenderPipelineState
    private let eyes: [Eye]
    /// Bound in place of a frame or a card, so the shader always has its textures.
    private let noFrame: MTLTexture
    /// Three cards, used in turn, so a card that fades out is not drawn over while a refresh still
    /// reads it. Made once: no refresh ever frees one.
    private let cards: [MTLTexture]
    /// How many cards were written. The main thread's.
    private var written: UInt64 = 0
    private var frames: Ring
    /// The room screen's textures, and the lens pass that draws it; made for its first picture.
    private var screen: (ring: Ring, pipeline: MTLRenderPipelineState)?
    private let lens: MTLLibrary
    var hasRoomScreen: Bool { screen != nil }
    /// Reused each refresh; only the target changes.
    let pass = MTLRenderPassDescriptor()

    /// What one stream's pictures are converted with. Three textures, used in turn: a refresh that
    /// took the newest one just before the next one arrived still reads the one it took, unless two
    /// more arrive before it encodes.
    private struct Ring {
        /// Its own: each stream converts on its decoder's thread.
        let cache: CVMetalTextureCache
        let mipmapped: Bool
        var textures: [MTLTexture] = []
        var next = 0

        init?(_ device: MTLDevice, mipmapped: Bool) {
            var cache: CVMetalTextureCache?
            CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache)
            guard let cache else { return nil }
            (self.cache, self.mipmapped) = (cache, mipmapped)
        }
    }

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
        guard let video = MetalVideoPresenter.pipelines, let queue = video.device.makeCommandQueue(),
              let library = try? video.device.makeLibrary(source: shader, options: nil)
        else { return nil }
        let device = video.device
        let one = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: 1, height: 1, mipmapped: false)
        let card = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: VrCardLayout.width, height: VrCardLayout.height, mipmapped: false)
        let cards = (0..<3).compactMap { _ in device.makeTexture(descriptor: card) }
        guard let frames = Ring(device, mipmapped: false), let noFrame = device.makeTexture(descriptor: one), cards.count == 3 else { return nil }
        func state(_ fragment: String) -> MTLRenderPipelineState? {
            Self.state(video.library, "pf_vtx", video.library.makeFunction(name: fragment))
        }
        guard let pipeline = Self.lensPipeline(library, roomScreen: false),
              let biplanar = state("pf_frag_panel"), let planar = state("pf_frag_planar_panel"),
              let pqBiplanar = state("pf_frag_pq_panel"), let pqPlanar = state("pf_frag_planar_pq_panel")
        else { return nil }
        var eyes: [Eye] = []
        for eye in Psvr2Lens.Eye.allCases {
            guard let eye = Eye(device, meshes?[eye.rawValue] ?? optics.mesh(eye),
                                tangents: optics.projection(eye), offset: optics.eyeOffset(eye))
            else { return nil }
            eyes.append(eye)
        }
        self.device = device
        self.queue = queue
        self.pipeline = pipeline
        self.biplanar = biplanar
        self.planar = planar
        self.pqBiplanar = pqBiplanar
        self.pqPlanar = pqPlanar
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

    private static func state(_ library: MTLLibrary, _ vertex: String, _ fragment: MTLFunction?) -> MTLRenderPipelineState? {
        let d = MTLRenderPipelineDescriptor()
        d.vertexFunction = library.makeFunction(name: vertex)
        d.fragmentFunction = fragment
        d.colorAttachments[0].pixelFormat = pixelFormat
        return try? library.device.makeRenderPipelineState(descriptor: d)
    }

    /// The lens pass. Without the room screen the compiler leaves out all that draws it.
    private static func lensPipeline(_ library: MTLLibrary, roomScreen: Bool) -> MTLRenderPipelineState? {
        let values = MTLFunctionConstantValues()
        var on = roomScreen
        values.setConstantValue(&on, type: .bool, index: 0)
        return state(library, "vr_lens_vs", try? library.makeFunction(name: "vr_lens_fs", constantValues: values))
    }

    /// Draws `words` into the next card texture and returns the card's number, 1 for the first. A
    /// refresh encoded after this returns may show it. The main thread's.
    func write(_ words: VrWords) -> UInt64 {
        written += 1
        let texture = texture(ofCard: written)
        VrCardLayout(words).draw { bytes, bytesPerRow in
            texture.replace(region: MTLRegionMake2D(0, 0, VrCardLayout.width, VrCardLayout.height),
                            mipmapLevel: 0, withBytes: bytes, bytesPerRow: bytesPerRow)
        }
        return written
    }

    func texture(ofCard number: UInt64) -> MTLTexture { cards[Int(number % 3)] }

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
        let texture = frame?.texture ?? noFrame, shape = frame?.shape ?? VrShape.flat
        encoder.setFragmentTexture(texture, index: 0)
        encoder.setFragmentTexture(card.map { self.texture(ofCard: $0.number) } ?? noFrame, index: 1)
        let head = simd_float3x3(view.orientation)
        for (i, eye) in eyes.enumerated() {
            var side = Float(i)
            let origin = view.position + view.orientation.act(eye.offset)
            let toCard = card?.place.toCard(eye: origin, axes: head)
            let shown = toCard == nil ? 0 : card?.weight ?? 0, over = card?.overGame ?? false
            var u = VrEyeUniform(
                head: head, toFrame: frame?.toFrame ?? matrix_identity_float3x3,
                toCard: toCard ?? matrix_identity_float3x3, tangents: eye.tangents,
                origin: SIMD4(origin, frame?.weight ?? 0),
                frame: SIMD4(side / 2, 0.5, 0.5 / Float(texture.width), 0), room: SIMD4(room, white),
                card: SIMD4(over ? 0 : shown, over ? shown : 0, 0, 0),
                shape: shape, window: VrShape.window(eye.tangents, shape))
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
        convert(image, white: white, sdrNits: 80, into: &frames)
    }

    /// `convert` for a picture of the room screen, with mipmaps: the lens pass shrinks it, and fine
    /// text would flicker as the head moves. A flat stream's SDR white is not a VR stream's 80 nits.
    /// Its calls may run beside `convert`'s, one of them at a time.
    func convertRoomScreen(_ image: ReadyImage, white: Float = 1) -> VrRoomScreenPicture? {
        if screen == nil, let ring = Ring(device, mipmapped: true),
           let pipeline = Self.lensPipeline(lens, roomScreen: true) {
            screen = (ring, pipeline)
        }
        guard let pipeline = screen?.pipeline,
              let texture = convert(image, white: white, sdrNits: hdrReferenceWhiteNits, into: &screen!.ring)
        else { return nil }
        return VrRoomScreenPicture(texture: texture, pipeline: pipeline)
    }

    /// `sdrNits`: how bright SDR white is in a PQ picture.
    private func convert(_ image: ReadyImage, white: Float, sdrNits: Float, into ring: inout Ring) -> MTLTexture? {
        let pq = image.isHDR
        var csc: CscUniform
        var planes: [MTLTexture]
        var keep: Any
        let pipeline: MTLRenderPipelineState
        switch image {
        case .video(let buffer, _):
            let tenBit = MetalVideoPresenter.tenBitBuffer(buffer)
            guard let y = MetalVideoPresenter.makeTexture(
                      buffer, plane: 0, format: tenBit ? .r16Unorm : .r8Unorm, cache: ring.cache),
                  let c = MetalVideoPresenter.makeTexture(
                      buffer, plane: 1, format: tenBit ? .rg16Unorm : .rg8Unorm, cache: ring.cache),
                  let yt = CVMetalTextureGetTexture(y), let ct = CVMetalTextureGetTexture(c)
            else { return nil }
            csc = CscRows.rows(CscRows.signal(of: buffer), depth: tenBit ? 10 : 8, msbPacked: tenBit)
            planes = [yt, ct]
            keep = [y, c, buffer]
            pipeline = pq ? pqBiplanar : biplanar
            CVMetalTextureCacheFlush(ring.cache, 0)
        case .planar(let p):
            csc = p.csc
            planes = [p.y, p.cb, p.cr]
            keep = p
            pipeline = pq ? pqPlanar : planar
        }
        let w = planes[0].width, h = planes[0].height
        if ring.textures.first?.width != w || ring.textures.first?.height != h {
            let d = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: Self.pixelFormat, width: w, height: h, mipmapped: ring.mipmapped)
            d.usage = [.renderTarget, .shaderRead]
            d.storageMode = .private
            ring.textures = (0..<3).compactMap { _ in device.makeTexture(descriptor: d) }
        }
        guard ring.textures.count == 3, let cb = queue.makeCommandBuffer() else { return nil }
        let target = ring.textures[ring.next]
        ring.next = (ring.next + 1) % 3
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target
        pass.colorAttachments[0].loadAction = .dontCare
        pass.colorAttachments[0].storeAction = .store
        guard let encoder = cb.makeRenderCommandEncoder(descriptor: pass) else { return nil }
        var rects = UvRects(frame: SIMD4(0, 0, 1, 1), luma: SIMD4(0, 0, 1, 1), mode: .zero)
        // The shader and the roll-off put SDR white at 80 nits.
        var codes = PanelUniform(toPanel: pq ? 80 / sdrNits * panel.fromBt2020 : panel.fromSrgb, white: white)
        var rollOff = VrPanel.rollOff(white: white)
        encoder.setRenderPipelineState(pipeline)
        encoder.setVertexBytes(&rects, length: MemoryLayout<UvRects>.stride, index: 0)
        for (i, t) in planes.enumerated() { encoder.setFragmentTexture(t, index: i) }
        encoder.setFragmentBytes(&csc, length: MemoryLayout<CscUniform>.stride, index: 0)
        encoder.setFragmentBytes(&codes, length: MemoryLayout<PanelUniform>.stride, index: 1)
        encoder.setFragmentBytes(&rollOff, length: MemoryLayout<HdrTargetUniform>.stride, index: 2)
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        encoder.endEncoding()
        if target.mipmapLevelCount > 1, let blit = cb.makeBlitCommandEncoder() {
            blit.generateMipmaps(for: target)
            blit.endEncoding()
        }
        cb.addCompletedHandler { _ in withExtendedLifetime(keep) {} }
        cb.commit()
        return target
    }

    /// The waiting room: a dim floor with a 1 m grid under a darker sky, a faint band of light at
    /// the horizon and a pool of light round the room's centre. Every colour stays under a fifth
    /// of SDR white: a bright full field glares in a headset. The colours are panel codes as they
    /// stand, on any panel.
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

    // `VrEyeUniform` in Swift.
    struct Eye {
        float3x3 head;     // eye axes into tracking axes
        float3x3 toFrame;  // eye axes into the axes the frame was drawn in
        float3x3 toCard;   // eye axes into the card's (`VrCardPlace.toCard`)
        float4 tangents;   // left, right, top, bottom with y down
        float4 origin;     // the eye in tracking space; w: the frame's weight
        float4 frame;      // the eye's left edge and width in the frame texture, half a texel
        float4 room;       // the floor point the room is centred on; w: the code of SDR white
        float4 card;       // the card's weight; x: under the frame, y: over it
        float2 shape;      // the frame's shape (`VrShape`)
        float4 window;     // the eye's picture on the curve (`VrShape.window`)
    };

    // Whether this pass draws the room screen.
    constant bool SCREEN [[function_constant(0)]];

    // `VrRoomScreenUniform` in Swift.
    struct RoomScreen {
        float3x3 toScreen; // eye axes into the screen's (`VrRoomScreenPlace.toScreen`)
        float4 look;       // its weight, the share the rest keeps, the scale of its codes and the frame's
    };

    constant float3 HORIZON = float3(0.16, 0.17, 0.19);
    constant float3 ZENITH = float3(0.05, 0.055, 0.07);
    constant float3 GLOW = float3(0.03, 0.03, 0.028);
    constant float3 FLOOR = float3(0.09, 0.09, 0.095);
    constant float3 POOL = float3(0.05, 0.047, 0.043);
    constant float3 LINES = float3(0.055, 0.06, 0.07);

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

    static float3 ray(float2 uv, float4 t) {
        return normalize(float3(mix(t.x, t.y, uv.x), -mix(t.z, t.w, uv.y), -1.0));
    }

    static float3 room(float3 o, float3 d, float3 centre) {
        float3 sky = mix(HORIZON, ZENITH, smoothstep(0.0, 0.5, d.y)) + GLOW * exp(-abs(d.y) * 30.0);
        if (d.y > -1e-4 || o.y <= centre.y) return sky;
        float t = (centre.y - o.y) / d.y;
        float2 p = (o + t * d).xz - centre.xz;
        // Lines 2 cm wide, softened over about two pixels at this distance, gone where they
        // would shimmer.
        float aa = t * 0.002;
        float2 cell = abs(fract(p + 0.5) - 0.5);
        float line = (1.0 - smoothstep(0.01, 0.01 + aa, min(cell.x, cell.y))) * saturate(1.0 - aa * 25.0);
        float3 floor = FLOOR + POOL * exp(-dot(p, p) / 8.0) + LINES * line;
        return mix(floor, sky, 1.0 - exp(-t * 0.08));
    }

    // `VrShape.squeeze`.
    static float2 squeeze(float2 x, float2 k) { return x / sqrt(1.0 + k * k * x * x); }

    // The frame's edge fades into the room over this share of the eye's width, about 20 panel
    // pixels: a hard edge flickers as the head turns. Taken in tangents, whatever the frame's shape.
    constant float EDGE = 0.01;

    // The frame along eye ray `d`, with its cover in alpha: 0 where the frame does not reach.
    static float4 framed(float3 d, texture2d<float> tex, constant Eye &e) {
        float3 f = e.toFrame * d;
        if (e.origin.w <= 0.0 || f.z > -1e-4) return 0.0;
        float2 tangent = float2(f.x, -f.y) / -f.z;
        float2 at = (tangent - e.tangents.xz) / (e.tangents.yw - e.tangents.xz);
        float2 inside = min(at, 1.0 - at);
        float cover = smoothstep(0.0, EDGE, min(inside.x, inside.y));
        if (cover <= 0.0) return 0.0;
        float2 uv = (squeeze(tangent, e.shape) - e.window.xy) / e.window.zw;
        // Clamped half a texel inside the eye, so the other eye never bleeds in at the seam.
        float x = clamp(e.frame.x + uv.x * e.frame.y, e.frame.x + e.frame.z, e.frame.x + e.frame.y - e.frame.z);
        constexpr sampler s(filter::linear, address::clamp_to_edge);
        return float4(tex.sample(s, float2(x, uv.y)).rgb, cover * e.origin.w);
    }

    // The card of text along eye ray `d` at `weight`, over what is behind it. Its texels are
    // premultiplied and clear outside the card, so nothing shows of the texture's own edge.
    static float3 carded(float3 behind, float3 d, texture2d<float> card, float weight, constant Eye &e) {
        if (weight <= 0.0) return behind;
        float3 p = e.toCard * d;
        if (p.z <= 0.0 || any(abs(p.xy) >= p.z)) return behind;
        constexpr sampler s(filter::linear, address::clamp_to_edge);
        float4 t = card.sample(s, 0.5 + 0.5 * float2(p.x, -p.y) / p.z) * weight;
        return behind * (1.0 - t.a) + t.rgb * e.room.w;
    }

    // The room screen at a point of the lens's picture, with its cover in alpha. It takes derivatives,
    // so no branch may lead here.
    static float4 onScreen(float2 uv, texture2d<float> screen, constant Eye &e, constant RoomScreen &r) {
        float3 p = r.toScreen * ray(uv, e.tangents);
        float2 at = float2(p.x, -p.y) / p.z, dx = dfdx(at), dy = dfdy(at);
        // Its edge is two panel pixels wide: a hard one flickers as the head turns.
        float2 inside = (1.0 - abs(at)) / max(abs(dx) + abs(dy), 1e-6);
        float cover = saturate(min(inside.x, inside.y) * 0.5) * r.look.x;
        if (p.z <= 0.0 || cover <= 0.0) return 0.0;
        constexpr sampler s(filter::linear, mip_filter::linear, address::clamp_to_edge);
        float3 c = screen.sample(s, 0.5 + 0.5 * at, gradient2d(0.5 * dx, 0.5 * dy)).rgb;
        return float4(saturate(c * r.look.z), cover);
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
