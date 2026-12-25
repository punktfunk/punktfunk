// The still wall: a test picture in place of the host's, for a person in the headset who judges by eye
// what a squeezed frame (`VrShape`) gives and takes. `PUNKTFUNK_VR_STILL` asks for it, a diagnostic
// switch; without it nothing here is made.
//
// For each frame of a running VR stream the GPU does what the game and the host's VR driver would do:
// it draws the wall for that frame's render pose at the size a game draws, squeezes it into one frame of
// the stream's size, and hands that to the presenter. So the poses and the rhythm are the stream's own.
// A wall reaches the presenter only once the GPU has drawn it, and so may show a refresh later than the
// host's frame would, a large variant's more often. No encoder is in between.
//
// The wall is cards of text and line pairs all around, fixed in the tracking axes at no distance: the
// head's turns move it, its steps do not. Axes: +x right, +y up, -z forward.

#if os(macOS)
import CoreText
import Metal
import QuartzCore
import os
import simd

final class VrStill: @unchecked Sendable {
    /// One way to prepare the wall. The wearer sees its letter and nothing else that tells them apart.
    struct Variant: Equatable {
        let letter: String
        /// The pixels the game draws for one eye.
        let game: SIMD2<Int>
        /// The strongest shape it may get. At 0 the squeeze is the driver's one plain read.
        let most: Float
    }

    static let variants = [
        Variant(letter: "A", game: SIMD2(2448, 2496), most: 1),
        Variant(letter: "B", game: SIMD2(2448, 2496), most: 0),
        Variant(letter: "C", game: SIMD2(3118, 2976), most: 0.8),
        Variant(letter: "D", game: SIMD2(3561, 3390), most: 1),
    ]
    /// How long each variant stays when several take turns.
    static let turnS = 8.0
    /// One eye's part of a frame.
    static let stream = SIMD2(Float(VrDisplay.panelWidth / 2), Float(VrDisplay.panelHeight))
    /// Frames on the GPU at once. One more is left out, so a slow GPU does not make the rest older.
    static let atOnce = 2

    /// The variants that `PUNKTFUNK_VR_STILL` names, to show in turn: 1 for all of them, or their letters.
    static func asked(_ environment: [String: String] = ProcessInfo.processInfo.environment) -> [Variant] {
        guard let name = environment["PUNKTFUNK_VR_STILL"], name != "0" else { return [] }
        let named = name == "1" ? variants : name.compactMap { c in variants.first { $0.letter == String(c) } }
        if named.isEmpty { stillLog.warning("PUNKTFUNK_VR_STILL=\(name) names no still wall") }
        return named
    }

    /// The still wall, if the switch asks for one.
    static func wanted(device: MTLDevice, optics: Psvr2Optics) -> VrStill? {
        let variants = asked()
        guard !variants.isEmpty else { return nil }
        let still = VrStill(variants, device: device, optics: optics)
        if still == nil { stillLog.warning("vr still wall not made: the host's picture shows") }
        return still
    }

    /// The shape for a game's picture of `game` pixels in a stream of `stream` pixels, both for one eye:
    /// straight ahead, one pixel of the game is one of the stream. Flat for a picture no larger than the
    /// stream's, and at most `most`. `t` is the left eye; the right one's window is its mirror image, so
    /// the same shape does the same there.
    ///
    /// Across, the shape is moved a little so that the two pixel grids lie on each other straight ahead. For
    /// several degrees around it they stay as they lie there, and half a pixel apart each stream pixel would
    /// mix two of the game's. Up and down only an even difference of the heights does that, whatever the shape.
    static func fitting(game: SIMD2<Float>, stream: SIMD2<Float>, tangents t: SIMD4<Float>, most: Float) -> SIMD2<Float> {
        /// The k at which `f`, which climbs with k, reaches `want`, or `most` if it does not.
        func solve(_ want: Float, _ f: (Float) -> Float) -> Float {
            if f(most) <= want { return most }
            var low: Float = 0, high = most
            for _ in 0..<24 {
                let k = (low + high) / 2
                if f(k) < want { low = k } else { high = k }
            }
            return low
        }
        func window(_ k: Float) -> SIMD4<Float> { VrShape.window(t, SIMD2(repeating: k)) }
        /// The game's pixels for one of the stream straight ahead, where the curve has slope 1.
        func needs(_ k: Float) -> SIMD2<Float> { window(0).highHalf / window(k).highHalf }
        /// How far straight ahead lies further from the left edge in the game's pixels than in the stream's.
        func apart(_ k: Float) -> Float { stream.x * window(k).x / window(k).z - game.x * window(0).x / window(0).z }
        let has = game / stream
        var k = SIMD2(solve(has.x) { needs($0).x }, solve(has.y) { needs($0).y })
        // Not for a game over a pixel larger than the strongest shape needs: its grid soon leaves the stream's.
        if k.x > 0, game.x < stream.x * needs(most).x + 1 {
            let whole = apart(k.x).rounded()
            k.x = solve(apart(most) < whole ? whole - 1 : whole, apart)
        }
        return k
    }

    /// A variant, ready to draw.
    struct Look {
        let letter: String
        let shape: SIMD2<Float>
        let card: MTLTexture
        /// The game's picture for each eye, the left one first. Each frame is drawn over the last one.
        let game: [MTLTexture]
    }

    /// The shaders' `Still`, field for field: 128 bytes.
    private struct Uniform {
        var head: simd_float3x3
        var flat: SIMD4<Float>
        var window: SIMD4<Float>
        var shape: SIMD2<Float>
        var game: SIMD2<Float>
        var stream: SIMD2<Float>
        var origin: SIMD2<Float>
        var texelsPerTangent: Float
        var side: Float
    }

    /// What a variant did while it was shown.
    private struct Stay {
        let look: Int
        /// The refreshes missed before it.
        let missed: Int
        var gpuMs = VrTally.Histogram(), leftOut = 0
    }

    /// Its own, so a refresh is not queued behind a wall. They still share the GPU.
    let queue: MTLCommandQueue
    let looks: [Look]
    private let tangents: [SIMD4<Float>]
    private let wall, squeeze: MTLRenderPipelineState
    /// Used in turn: `atOnce` being drawn, the one the refreshes show, and the one before it, which a
    /// refresh may still read.
    private let frames: [MTLTexture]
    /// `draw`'s own: the frames drawn, when the first one was, and which look the last one had.
    private var drawn = 0, began: CFTimeInterval?, shown: Int?
    /// The walls being drawn, and what the variant that is shown has done so far.
    private let work = OSAllocatedUnfairLock(uncheckedState: (drawing: 0, stay: Stay?.none))
    /// The refreshes the headset has missed so far. Set before the first `draw`.
    var missed: () -> Int = { 0 }

    /// Nil without a variant, or when Metal refuses a part.
    init?(_ variants: [Variant], device: MTLDevice, optics: Psvr2Optics) {
        guard !variants.isEmpty, let queue = device.makeCommandQueue(),
              let library = try? device.makeLibrary(source: Self.shaderSource, options: nil)
        else { return nil }
        let tangents = Psvr2Lens.Eye.allCases.map(optics.projection)
        func texture(_ format: MTLPixelFormat, _ size: SIMD2<Int>) -> MTLTexture? {
            let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: format, width: size.x, height: size.y, mipmapped: false)
            d.usage = [.renderTarget, .shaderRead]
            d.storageMode = .private
            return device.makeTexture(descriptor: d)
        }
        func state(_ fragment: String, _ format: MTLPixelFormat) -> MTLRenderPipelineState? {
            let d = MTLRenderPipelineDescriptor()
            d.vertexFunction = library.makeFunction(name: "still_vs")
            d.fragmentFunction = library.makeFunction(name: fragment)
            d.colorAttachments[0].pixelFormat = format
            return try? device.makeRenderPipelineState(descriptor: d)
        }
        // A game's own format: linear when read, so the squeeze averages light.
        let game = MTLPixelFormat.rgba8Unorm_srgb
        let looks = variants.compactMap { v -> Look? in
            let pictures = tangents.compactMap { _ in texture(game, v.game) }
            guard pictures.count == tangents.count, let card = Self.card(v.letter, queue) else { return nil }
            let shape = Self.fitting(
                game: SIMD2<Float>(v.game), stream: Self.stream, tangents: tangents[0], most: v.most)
            return Look(letter: v.letter, shape: shape, card: card, game: pictures)
        }
        let size = SIMD2(Int(Self.stream.x) * tangents.count, Int(Self.stream.y))
        let frames = (0..<Self.atOnce + 2).compactMap { _ in texture(VrRenderer.pixelFormat, size) }
        guard let wall = state("still_wall_fs", game), let squeeze = state("still_squeeze_fs", VrRenderer.pixelFormat),
              looks.count == variants.count, frames.count == Self.atOnce + 2
        else { return nil }
        (self.queue, self.looks, self.tangents, self.frames) = (queue, looks, tangents, frames)
        (self.wall, self.squeeze) = (wall, squeeze)
    }

    deinit { log(work.withLockUnchecked { $0.stay }) }

    /// Says what a variant did, so that one that cost the headset refreshes is found in the client's log.
    private func log(_ stay: Stay?) {
        guard let stay else { return }
        stillLog.info("""
            vr still wall variant=\(looks[stay.look].letter) gpu_ms=\(stay.gpuMs.spread.logged) \
            left_out=\(stay.leftOut) missed=\(missed() - stay.missed)
            """)
    }

    /// Draws the wall for a head at `head` and hands the frame and its shape to `then`, on one of Metal's
    /// threads, once the GPU is done: a refresh that takes a frame then never waits for it. One caller.
    func draw(for head: simd_quatf, at now: CFTimeInterval = CACurrentMediaTime(),
              then: @escaping @Sendable (MTLTexture, SIMD2<Float>) -> Void) {
        let start = began ?? now, turn = Int((now - start) / Self.turnS) % looks.count
        began = start
        if turn != shown {
            shown = turn
            let stay = Stay(look: turn, missed: missed())
            log(work.withLockUnchecked { w in
                defer { w.stay = stay }
                return w.stay
            })
        }
        guard let cb = queue.makeCommandBuffer() else { return }
        let free = work.withLockUnchecked { w -> Bool in
            guard w.drawing < Self.atOnce else {
                w.stay?.leftOut += 1
                return false
            }
            w.drawing += 1
            return true
        }
        guard free else { return }
        let look = looks[turn], frame = frames[drawn % frames.count]
        drawn += 1
        drawGame(cb, look, head: head)
        squeeze(cb, look, into: frame)
        cb.addCompletedHandler { [work] cb in
            // First: the next draw's frame is free once this one is shown.
            then(frame, look.shape)
            work.withLockUnchecked {
                $0.drawing -= 1
                if $0.stay?.look == turn { $0.stay?.gpuMs.add((cb.gpuEndTime - cb.gpuStartTime) * 1000) }
            }
        }
        cb.commit()
    }

    /// The game's step: both eyes' pictures of the wall, for a head at `head`.
    func drawGame(_ cb: MTLCommandBuffer, _ look: Look, head: simd_quatf) {
        for (eye, picture) in look.game.enumerated() {
            encode(cb, wall, into: picture) { encoder in
                draw(encoder, look, eye, head: simd_float3x3(head), reading: look.card)
            }
        }
    }

    /// The driver's step: both pictures side by side in `frame`, squeezed, in panel codes. The wall is
    /// grey, and a grey has the same code on every panel.
    func squeeze(_ cb: MTLCommandBuffer, _ look: Look, into frame: MTLTexture) {
        encode(cb, squeeze, into: frame) { encoder in
            for (eye, picture) in look.game.enumerated() {
                encoder.setViewport(MTLViewport(
                    originX: Double(eye) * Double(Self.stream.x), originY: 0, width: Double(Self.stream.x),
                    height: Double(Self.stream.y), znear: 0, zfar: 1))
                draw(encoder, look, eye, head: matrix_identity_float3x3, reading: picture)
            }
        }
    }

    private func encode(_ cb: MTLCommandBuffer, _ pipeline: MTLRenderPipelineState, into target: MTLTexture,
                        _ body: (MTLRenderCommandEncoder) -> Void) {
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target
        pass.colorAttachments[0].loadAction = .dontCare
        pass.colorAttachments[0].storeAction = .store
        guard let encoder = cb.makeRenderCommandEncoder(descriptor: pass) else { return }
        encoder.setRenderPipelineState(pipeline)
        body(encoder)
        encoder.endEncoding()
    }

    private func draw(_ encoder: MTLRenderCommandEncoder, _ look: Look, _ eye: Int, head: simd_float3x3,
                      reading texture: MTLTexture) {
        var u = Uniform(
            head: head, flat: VrShape.window(tangents[eye], VrShape.flat),
            window: VrShape.window(tangents[eye], look.shape), shape: look.shape,
            game: SIMD2(Float(look.game[eye].width), Float(look.game[eye].height)), stream: Self.stream,
            origin: SIMD2(Float(eye) * Self.stream.x, 0), texelsPerTangent: Float(Self.texelsPerTangent),
            side: Float(Self.side))
        encoder.setFragmentBytes(&u, length: MemoryLayout<Uniform>.stride, index: 0)
        encoder.setFragmentTexture(texture, index: 0)
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
    }

    // MARK: The card

    /// A card's texels along one side, and for one unit of tangent: 8 for a panel pixel straight ahead,
    /// where the panel has 1258. The texture spans 11.6°; beyond it the wall is bare.
    static let side = 2048, texelsPerTangent = 10064.0
    /// The line pairs' periods in texels: 2, 3, 4 and 6 panel pixels straight ahead, 0.09° to 0.27°.
    static let periods = [16, 24, 32, 48]
    /// The heights of the capital letters, line by line.
    static let capsDeg = [1.2, 0.8, 0.55, 0.4, 0.3, 0.22]
    /// Codes of the wall and of all that is on it, as shares of SDR white.
    static let ground: CGFloat = 0.1, ink: CGFloat = 0.85
    private static let words = [
        "Rim", "4827", "Harbor", "fox", "3196", "Quartz", "jumps", "5078", "Violet", "beacon", "6142", "Maple",
        "winding", "7359", "Gentle", "skyline", "8034", "Copper", "island", "2615", "Jigsaw", "9470", "young"]

    /// Where the pairs of `periods[i]` lie on the card, in texels from its left top corner. `upright`
    /// ones stand side by side, the others lie on top of each other. Each begins with a bar, at a multiple
    /// of 16 texels: beside one, the finest bars and gaps mix in the mip levels before a game reads them.
    static func pairs(_ i: Int, upright: Bool) -> CGRect {
        CGRect(x: 688 + 304 * i, y: upright ? 128 : 432, width: 288, height: 288)
    }

    /// The card of `letter`, with mipmaps.
    private static func card(_ letter: String, _ queue: MTLCommandQueue) -> MTLTexture? {
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm_srgb, width: side, height: side, mipmapped: true)
        guard let texture = queue.device.makeTexture(descriptor: d), let cb = queue.makeCommandBuffer(),
              let space = CGColorSpace(name: CGColorSpace.sRGB), let ctx = CGContext(
                data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: side * 4, space: space,
                bitmapInfo: CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue)
        else { return nil }
        draw(letter, ctx)
        guard let data = ctx.data else { return nil }
        texture.replace(region: MTLRegionMake2D(0, 0, side, side), mipmapLevel: 0, withBytes: data, bytesPerRow: ctx.bytesPerRow)
        guard let blit = cb.makeBlitCommandEncoder() else { return nil }
        blit.generateMipmaps(for: texture)
        blit.endEncoding()
        cb.commit()
        return texture
    }

    private static func draw(_ letter: String, _ ctx: CGContext) {
        BrandFont.registerIfNeeded()
        let bright = CGColor(srgbRed: ink, green: ink, blue: ink, alpha: 1), side = CGFloat(side)
        ctx.setShouldSmoothFonts(false) // no colour fringes of a flat display
        ctx.setFillColor(CGColor(srgbRed: ground, green: ground, blue: ground, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: side, height: side))
        ctx.setStrokeColor(bright)
        ctx.stroke(CGRect(x: 80, y: 80, width: side - 160, height: side - 160), width: 16)
        ctx.setFillColor(bright)
        for (i, period) in periods.enumerated() {
            for upright in [true, false] {
                let at = pairs(i, upright: upright)
                for from in stride(from: 0, to: at.width, by: CGFloat(period)) {
                    let bar = upright ? CGRect(x: at.minX + from, y: at.minY, width: CGFloat(period / 2), height: at.height)
                        : CGRect(x: at.minX, y: at.minY + from, width: at.width, height: CGFloat(period / 2))
                    // The context's y runs up.
                    ctx.fill(CGRect(x: bar.minX, y: side - bar.maxY, width: bar.width, height: bar.height))
                }
            }
        }
        func line(_ s: String, cap: CGFloat) -> CTLine {
            let one = CTFontCreateWithName("Geist-Regular" as CFString, 1000, nil)
            let font = CTFontCreateCopyWithAttributes(one, 1000 * cap / CTFontGetCapHeight(one), nil, nil)
            return CTLineCreateWithAttributedString(NSAttributedString(string: s, attributes: [
                .init(kCTFontAttributeName as String): font, .init(kCTForegroundColorAttributeName as String): bright]))
        }
        ctx.textPosition = CGPoint(x: 150, y: side - 640)
        CTLineDraw(line(letter, cap: 480), ctx)
        var top: CGFloat = 780, word = 0
        for deg in capsDeg {
            let cap = CGFloat(tan(deg * .pi / 180) * texelsPerTangent)
            // As many of the words as fit the card, each line going on where the last one ended.
            var text = words[word % words.count]
            while true {
                let longer = text + " " + words[(word + 1) % words.count]
                word += 1
                guard CTLineGetTypographicBounds(line(longer, cap: cap), nil, nil, nil) < Double(side) - 300 else { break }
                text = longer
            }
            ctx.textPosition = CGPoint(x: 150, y: side - top - cap)
            CTLineDraw(line(text, cap: cap), ctx)
            top += 1.75 * cap
        }
    }

    // MARK: The shaders

    static let shaderSource = """
    #include <metal_stdlib>
    using namespace metal;

    // `Uniform` in Swift.
    struct Still {
        float3x3 head;     // eye axes into tracking axes
        float4 flat;       // the eye's picture in tangents: left, top, width, height, y down
        float4 window;     // the same on the frame's curve (`VrShape.window`)
        float2 shape;
        float2 game;       // the game's pixels for this eye
        float2 stream;     // the frame's pixels for this eye
        float2 origin;     // where they begin in the frame
        float texels;      // of the card for one unit of tangent
        float side;        // of the card, in texels
    };

    // One triangle over the whole target.
    vertex float4 still_vs(uint vid [[vertex_id]]) {
        return float4(float2((vid << 1) & 2, vid & 2) * 2.0 - 1.0, 0.0, 1.0);
    }

    // Cards stand 12 degrees apart in rows 12 degrees apart, to 60 degrees up and down. The rows get
    // shorter towards the poles, so theirs hold fewer.
    constant float STEP = 12.0 * M_PI_F / 180.0;
    constant int CARDS[6] = { 30, 30, 27, 24, 19, 13 };

    // The wall as a game draws a textured one: a trilinear, anisotropic read of the nearest card, which
    // faces the viewer.
    fragment float4 still_wall_fs(float4 at [[position]], constant Still &s [[buffer(0)]],
                                  texture2d<float> card [[texture(0)]]) {
        float2 t = s.flat.xy + at.xy / s.game * s.flat.zw;
        float3 d = s.head * float3(t.x, -t.y, -1.0);
        float row = clamp(round(atan2(d.y, length(d.xz)) / STEP), -5.0, 5.0), pitch = row * STEP;
        float step = 2.0 * M_PI_F / CARDS[int(abs(row))], yaw = round(atan2(d.x, -d.z) / step) * step;
        float3 right = float3(cos(yaw), 0.0, sin(yaw));
        float3 to = float3(sin(yaw) * cos(pitch), sin(pitch), -cos(yaw) * cos(pitch));
        float3x3 onCard = transpose(float3x3(right, -cross(right, to), to));
        float3 p = onCard * d;
        // The next pixel's ray is one step along the eye's own axes, so the card's edges leave no seam.
        float3 px = onCard * s.head[0] * s.flat.z / s.game.x, py = onCard * -s.head[1] * s.flat.w / s.game.y;
        float2 uv = p.xy / p.z, dx = (px.xy - uv * px.z) / p.z, dy = (py.xy - uv * py.z) / p.z;
        float scale = s.texels / s.side;
        constexpr sampler read(filter::linear, mip_filter::linear, max_anisotropy(8), address::clamp_to_edge);
        return float4(card.sample(read, 0.5 + uv * scale, gradient2d(dx * scale, dy * scale)).rgb, 1.0);
    }

    // The game's pixel at a point of the frame's part of this eye: the way back through the curve.
    static float2 gamePoint(float2 uv, constant Still &s) {
        float2 p = s.window.xy + uv * s.window.zw;
        return (p / sqrt(1.0 - s.shape * s.shape * p * p) - s.flat.xy) / s.flat.zw * s.game;
    }

    // One bilinear read for the texels `first` and `first` + 1, each by its part inside `a` to `b`: the
    // point between the two that weighs them so, and both parts together.
    static float2 pair(float a, float b, float first) {
        float one = max(min(b, first + 1.0) - max(a, first), 0.0);
        float two = max(min(b, first + 2.0) - max(a, first + 1.0), 0.0);
        return float2(first + 0.5 + two / max(one + two, 1e-9), one + two);
    }

    // The mean light of the game's pixels under one pixel of the frame, each by the part that lies
    // inside. A flat frame gets one plain read.
    fragment float4 still_squeeze_fs(float4 at [[position]], constant Still &s [[buffer(0)]],
                                     texture2d<float> game [[texture(0)]]) {
        constexpr sampler read(filter::linear, address::clamp_to_edge);
        float2 px = at.xy - s.origin;
        float3 light;
        if (all(s.shape == 0.0)) {
            light = game.sample(read, px / s.stream).rgb;
        } else {
            float2 a = gamePoint((px - 0.5) / s.stream, s), b = gamePoint((px + 0.5) / s.stream, s), first = floor(a);
            float4 sum = 0.0;
            for (float y = first.y; y < b.y; y += 2.0) {
                float2 down = pair(a.y, b.y, y);
                for (float x = first.x; x < b.x; x += 2.0) {
                    float2 across = pair(a.x, b.x, x);
                    sum += float4(game.sample(read, float2(across.x, down.x) / s.game).rgb, 1.0) * across.y * down.y;
                }
            }
            light = sum.rgb / sum.a;
        }
        return float4(select(1.055 * pow(light, 1.0 / 2.4) - 0.055, 12.92 * light, light <= 0.0031308), 1.0);
    }
    """
}

private let stillLog = ClientLog(category: "vr")
#endif
