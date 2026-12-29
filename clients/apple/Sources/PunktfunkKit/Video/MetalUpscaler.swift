// MetalFX's spatial scaler for a picture shown larger than its frame. The presenter's colour
// pass draws the visible region 1:1 into `colorTarget`'s texture, the scaler writes it at the
// drawable's size into a texture of its own, and a copy pass puts that into the drawable: a
// `framebufferOnly` drawable lacks the read usage a scaler wants of its output.
//
// Render-thread confined, like the presenter's other per-frame state.

#if canImport(MetalFX)
import Metal
import MetalFX

private let upscalerLog = ClientLog(category: "presenter")

final class MetalUpscaler {
    /// What one scaler is built for. A change rebuilds it and its two textures.
    private struct Shape: Equatable {
        var inputWidth, inputHeight, outputWidth, outputHeight: Int
        var format: MTLPixelFormat
        var linear: Bool
    }

    private let device: MTLDevice
    private let library: MTLLibrary
    private var shape: Shape?
    private var scaler: MTLFXSpatialScaler?
    private var color: MTLTexture?
    private var scaled: MTLTexture?
    private var copies: [MTLPixelFormat: MTLRenderPipelineState] = [:]

    /// `PUNKTFUNK_UPSCALE=metalfx` switches the upscaler on.
    static let enabled = ProcessInfo.processInfo.environment["PUNKTFUNK_UPSCALE"] == "metalfx"

    /// nil where `device` has no spatial scaler. `library` is the presenter's, for the copy.
    init?(device: MTLDevice, library: MTLLibrary) {
        guard MTLFXSpatialScalerDescriptor.supportsDevice(device) else { return nil }
        self.device = device
        self.library = library
    }

    /// The texture the colour pass draws an `input`-sized picture into, for a drawable of
    /// `output` pixels in `format`. `linear` is the extended-linear HDR drawable, whose values
    /// pass 1. nil when the device builds no scaler for that; the caller draws as without one.
    func colorTarget(
        input: (width: Int, height: Int), output: (width: Int, height: Int),
        format: MTLPixelFormat, linear: Bool
    ) -> MTLTexture? {
        let wanted = Shape(
            inputWidth: input.width, inputHeight: input.height,
            outputWidth: output.width, outputHeight: output.height,
            format: format, linear: linear)
        if wanted != shape {
            shape = wanted
            build(wanted)
        }
        return scaler == nil || scaled == nil || copyPipeline(format) == nil ? nil : color
    }

    private func build(_ shape: Shape) {
        (scaler, color, scaled) = (nil, nil, nil)
        let desc = MTLFXSpatialScalerDescriptor()
        desc.inputWidth = shape.inputWidth
        desc.inputHeight = shape.inputHeight
        desc.outputWidth = shape.outputWidth
        desc.outputHeight = shape.outputHeight
        desc.colorTextureFormat = shape.format
        desc.outputTextureFormat = shape.format
        // Gamma and PQ samples are perceptual codes in 0…1. The scaler tone-maps linear HDR
        // itself and undoes it on the way out.
        desc.colorProcessingMode = shape.linear ? .hdr : .perceptual
        guard let scaler = desc.makeSpatialScaler(device: device) else {
            upscalerLog.info("stage2: no MetalFX scaler for this picture")
            return
        }
        func texture(_ width: Int, _ height: Int, _ usage: MTLTextureUsage) -> MTLTexture? {
            let desc = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: shape.format, width: width, height: height, mipmapped: false)
            desc.usage = usage
            desc.storageMode = .private
            return device.makeTexture(descriptor: desc)
        }
        color = texture(
            shape.inputWidth, shape.inputHeight, scaler.colorTextureUsage.union(.renderTarget))
        scaled = texture(
            shape.outputWidth, shape.outputHeight, scaler.outputTextureUsage.union(.shaderRead))
        scaler.colorTexture = color
        scaler.outputTexture = scaled
        self.scaler = scaler
        let line = "stage2: MetalFX \(shape.inputWidth)x\(shape.inputHeight) → "
            + "\(shape.outputWidth)x\(shape.outputHeight)"
        upscalerLog.info("\(line, privacy: .public)")
    }

    private func copyPipeline(_ format: MTLPixelFormat) -> MTLRenderPipelineState? {
        if let pipeline = copies[format] { return pipeline }
        let desc = MTLRenderPipelineDescriptor()
        desc.vertexFunction = library.makeFunction(name: "pf_vtx")
        desc.fragmentFunction = library.makeFunction(name: "pf_frag_copy")
        desc.colorAttachments[0].pixelFormat = format
        let pipeline = try? device.makeRenderPipelineState(descriptor: desc)
        copies[format] = pipeline
        return pipeline
    }

    /// Scale what the colour pass drew and copy the result into `drawable`. After
    /// `colorTarget` returned a texture for this drawable's size and format.
    func encode(into drawable: MTLTexture, commandBuffer: MTLCommandBuffer) {
        guard let scaler, let scaled, let pipeline = copyPipeline(drawable.pixelFormat) else {
            return
        }
        scaler.encode(commandBuffer: commandBuffer)
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = drawable
        pass.colorAttachments[0].loadAction = .dontCare
        pass.colorAttachments[0].storeAction = .store
        guard let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: pass) else {
            return
        }
        // `pf_vtx` reads its rects whatever the fragment does with them.
        var rects = UvRects(
            frame: SIMD4<Float>(0, 0, 1, 1), luma: SIMD4<Float>(0, 0, 1, 1),
            mode: SIMD4<Float>(0, 0, 0, 0))
        encoder.setRenderPipelineState(pipeline)
        encoder.setVertexBytes(&rects, length: MemoryLayout<UvRects>.stride, index: 0)
        encoder.setFragmentTexture(scaled, index: 0)
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        encoder.endEncoding()
    }
}
#endif
