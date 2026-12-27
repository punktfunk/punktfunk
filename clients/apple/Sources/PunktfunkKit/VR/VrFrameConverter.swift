// Decoded frames and words as textures in the codes of one display's colours (`VrPanel`), for the
// renderers that draw them in a headset.

#if os(macOS) || os(visionOS)
import CoreVideo
import Metal
import simd

struct VrFrameConverter {
    /// Codes in 10 bits: a renderer resamples every pixel.
    static let pixelFormat: MTLPixelFormat = .bgr10a2Unorm

    let device: MTLDevice
    let queue: MTLCommandQueue
    /// The passes: a frame in two planes, and one in three, in SDR and in PQ.
    private let biplanar, planar, pqBiplanar, pqPlanar: MTLRenderPipelineState

    /// What one stream's pictures are converted with. Three textures, used in turn: a refresh that
    /// took the newest one just before the next one arrived still reads the one it took, unless two
    /// more arrive before it encodes.
    struct Ring {
        /// Its own: each stream converts on its decoder's thread.
        fileprivate let cache: CVMetalTextureCache
        fileprivate let mipmapped: Bool
        fileprivate var textures: [MTLTexture] = []
        fileprivate var next = 0

        init?(_ device: MTLDevice, mipmapped: Bool) {
            var cache: CVMetalTextureCache?
            CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache)
            guard let cache else { return nil }
            (self.cache, self.mipmapped) = (cache, mipmapped)
        }
    }

    /// Nil without a Metal device.
    init?() {
        guard let video = MetalVideoPresenter.pipelines, let queue = video.device.makeCommandQueue() else { return nil }
        func state(_ fragment: String) -> MTLRenderPipelineState? {
            Self.state(video.library, "pf_vtx", video.library.makeFunction(name: fragment))
        }
        guard let biplanar = state("pf_frag_panel"), let planar = state("pf_frag_planar_panel"),
              let pqBiplanar = state("pf_frag_pq_panel"), let pqPlanar = state("pf_frag_planar_pq_panel")
        else { return nil }
        (device, self.queue) = (video.device, queue)
        (self.biplanar, self.planar, self.pqBiplanar, self.pqPlanar) = (biplanar, planar, pqBiplanar, pqPlanar)
    }

    /// A pass that draws in `pixelFormat`.
    static func state(_ library: MTLLibrary, _ vertex: String, _ fragment: MTLFunction?) -> MTLRenderPipelineState? {
        let d = MTLRenderPipelineDescriptor()
        d.vertexFunction = library.makeFunction(name: vertex)
        d.fragmentFunction = fragment
        d.colorAttachments[0].pixelFormat = pixelFormat
        return try? library.device.makeRenderPipelineState(descriptor: d)
    }

    /// `image` in the codes of `panel`, with the video presenter's own sampling. SDR white gets the
    /// code `white`; `sdrNits` is how bright it is in a PQ picture. One thread at a time for a ring.
    /// The conversion runs on the GPU before anything encoded on `queue` after this returns.
    func convert(_ image: ReadyImage, to panel: VrPanel, white: Float, sdrNits: Float, into ring: inout Ring) -> MTLTexture? {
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
}

/// Three cards of text, used in turn, so a card that fades out is not drawn over while a refresh
/// still reads it. Made once: no refresh ever frees one.
final class VrCards {
    private let textures: [MTLTexture]
    /// How many cards were written. The main thread's.
    private var written: UInt64 = 0

    init?(_ device: MTLDevice) {
        let d = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: VrCardLayout.width, height: VrCardLayout.height, mipmapped: false)
        textures = (0..<3).compactMap { _ in device.makeTexture(descriptor: d) }
        guard textures.count == 3 else { return nil }
    }

    /// Draws `words` into the next card texture and returns the card's number, 1 for the first. A
    /// refresh encoded after this returns may show it. The main thread's.
    func write(_ words: VrWords) -> UInt64 {
        written += 1
        let texture = self[written]
        VrCardLayout(words).draw { bytes, bytesPerRow in
            texture.replace(region: MTLRegionMake2D(0, 0, VrCardLayout.width, VrCardLayout.height),
                            mipmapLevel: 0, withBytes: bytes, bytesPerRow: bytesPerRow)
        }
        return written
    }

    subscript(number: UInt64) -> MTLTexture { textures[Int(number % 3)] }
}
#endif
