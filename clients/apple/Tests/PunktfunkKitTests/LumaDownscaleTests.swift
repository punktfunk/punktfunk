import XCTest

#if canImport(Metal) && canImport(MetalPerformanceShaders)
import Metal
import MetalPerformanceShaders
@testable import PunktfunkKit

/// The luma plane `MetalVideoPresenter.lumaForTarget` binds when the drawable is smaller than the
/// picture. A PQ picture is filtered in light, an SDR one by the system's scaler on its codes.
final class LumaDownscaleTests: XCTestCase {
    private static let white = 203.0

    /// A PQ signal in 0…1 for `nits`, and back.
    private static func pq(_ nits: Double) -> Double {
        let p = pow(min(max(nits / 10_000, 0), 1), 0.1593017578125)
        return pow((0.8359375 + 18.8515625 * p) / (1 + 18.6875 * p), 78.84375)
    }

    private static func nits(_ signal: Double) -> Double {
        let p = pow(max(signal, 0), 1 / 78.84375)
        return 10_000 * pow(max(p - 0.8359375, 0) / (18.8515625 - 18.6875 * p), 1 / 0.1593017578125)
    }

    /// A 10-bit plane in the top bits of 16, from a signal in 0…1 per pixel.
    private struct Plane {
        let width: Int, height: Int
        let fullRange: Bool
        var codes: [UInt16] = []

        init(_ width: Int, _ height: Int, fullRange: Bool = false, _ signal: (Int, Int) -> Double) {
            (self.width, self.height, self.fullRange) = (width, height, fullRange)
            for y in 0..<height {
                for x in 0..<width {
                    let s = signal(x, y)
                    let code = fullRange ? s * 1023 : 64 + s * 876
                    codes.append(UInt16(code.rounded()) << 6)
                }
            }
        }

        /// A stored sample (0…1 of 16 bits) as the signal it stands for.
        func signal(_ sample: Double) -> Double {
            let code = sample * 65535 / 64
            return fullRange ? code / 1023 : (code - 64) / 876
        }

        func signal(x: Int, y: Int) -> Double { signal(Double(codes[y * width + x]) / 65535) }
    }

    private struct Rig {
        let presenter: MetalVideoPresenter
        let device: MTLDevice
        let queue: MTLCommandQueue

        init() throws {
            guard let presenter = MetalVideoPresenter.make(),
                  MPSSupportsMTLDevice(presenter.metalDevice)
            else { throw XCTSkip("no Metal device with the system's scalers") }
            (self.presenter, device, queue) = (
                presenter, presenter.metalDevice, presenter.metalQueue)
        }

        func texture(
            _ format: MTLPixelFormat, _ width: Int, _ height: Int, _ usage: MTLTextureUsage
        ) throws -> MTLTexture {
            let desc = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: format, width: width, height: height, mipmapped: false)
            desc.usage = usage
            return try XCTUnwrap(device.makeTexture(descriptor: desc))
        }

        func texture(_ plane: Plane) throws -> MTLTexture {
            let out = try texture(.r16Unorm, plane.width, plane.height, .shaderRead)
            plane.codes.withUnsafeBytes {
                out.replace(
                    region: MTLRegionMake2D(0, 0, plane.width, plane.height), mipmapLevel: 0,
                    withBytes: $0.baseAddress!, bytesPerRow: plane.width * 2)
            }
            return out
        }

        /// Runs `encode` and returns the r16Float texture it names, row by row.
        func read(
            _ width: Int, _ height: Int, _ encode: (MTLCommandBuffer) throws -> MTLTexture
        ) throws -> [Float16] {
            let commandBuffer = try XCTUnwrap(queue.makeCommandBuffer())
            let result = try encode(commandBuffer)
            XCTAssertEqual(result.pixelFormat, .r16Float)
            XCTAssertEqual([result.width, result.height], [width, height])
            let bytes = try XCTUnwrap(
                device.makeBuffer(length: width * height * 2, options: .storageModeShared))
            let blit = try XCTUnwrap(commandBuffer.makeBlitCommandEncoder())
            blit.copy(
                from: result, sourceSlice: 0, sourceLevel: 0, sourceOrigin: MTLOrigin(),
                sourceSize: MTLSize(width: width, height: height, depth: 1), to: bytes,
                destinationOffset: 0, destinationBytesPerRow: width * 2,
                destinationBytesPerImage: width * height * 2)
            blit.endEncoding()
            commandBuffer.commit()
            commandBuffer.waitUntilCompleted()
            XCTAssertEqual(commandBuffer.status, .completed)
            return Array(UnsafeBufferPointer(
                start: bytes.contents().assumingMemoryBound(to: Float16.self),
                count: width * height))
        }

        /// The presenter's luma for a `width`×`height` drawable showing `crop` (UV) of `plane`.
        func scaled(
            _ plane: Plane, to width: Int, _ height: Int,
            crop: CGRect = CGRect(x: 0, y: 0, width: 1, height: 1), hdr: Bool
        ) throws -> [Float16] {
            presenter.configure(hdr: hdr, tenBitSDR: !hdr)
            presenter.setSourceRect(crop)
            let csc = CscRows.rows(
                CscRows.Signal(matrix: hdr ? 9 : 1, fullRange: plane.fullRange), depth: 10,
                msbPacked: true)
            let source = try texture(plane)
            let target = try texture(.bgra8Unorm, width, height, .renderTarget)
            return try read(width, height) {
                let (luma, rects) = presenter.lumaForTarget(
                    source, csc: csc, target: target, commandBuffer: $0)
                XCTAssertEqual(rects.luma, SIMD4(0, 0, 1, 1))
                XCTAssertEqual(rects.mode.x, 0, "one tap")
                return luma
            }
        }
    }

    /// One axis of the wanted scale, on nits: Lanczos-3 widened by `step`, kept in its taps' range.
    private static func reference(_ row: [Double], step: Double) -> [Double] {
        func lanczos3(_ x: Double) -> Double {
            let a = Double.pi * abs(x)
            return a < 1e-5 ? 1 : a >= 3 * .pi ? 0 : 3 * sin(a) * sin(a / 3) / (a * a)
        }
        return (0..<Int(Double(row.count) / step)).map { o in
            let s = (Double(o) + 0.5) * step, reach = 3 * step
            var sum = 0.0, total = 0.0, low = Double.infinity, high = 0.0
            for i in Int((s - reach).rounded(.down))...Int((s + reach).rounded(.up)) {
                let x = Double(i) + 0.5 - s
                guard abs(x) < reach else { continue }
                let v = row[min(max(i, 0), row.count - 1)], w = lanczos3(x / step)
                (sum, total, low, high) = (sum + w * v, total + w, min(low, v), max(high, v))
            }
            return min(max(sum / total, low), high)
        }
    }

    /// Thin lines, strokes and an edge, on either axis, one range each: every pixel is
    /// the reference's, thin bright lines keep their light, and nothing passes the picture's white.
    func testAPQPictureIsScaledDownInLight() throws {
        let rig = try Rig()
        let size = 96
        let patterns: [(name: String, thinLight: Bool, nits: (Int) -> Double)] = [
            ("1 px white lines", true, { $0 % 4 == 0 ? Self.white : 0 }),
            ("1 px black lines", false, { $0 % 4 == 0 ? 0 : Self.white }),
            ("2 px black strokes", false, { $0 % 4 < 2 ? 0 : Self.white }),
            ("a black and white edge", false, { $0 < 48 ? 0 : Self.white }),
        ]
        for pattern in patterns {
            for step in [1.5, 2.0] {
                for vertical in [false, true] {
                    let plane = Plane(size, size, fullRange: vertical) { x, y in
                        Self.pq(pattern.nits(vertical ? y : x))
                    }
                    let out = Int(Double(size) / step)
                    let got = try rig.scaled(plane, to: out, out, hdr: true)
                    let source = (0..<size).map {
                        Self.nits(vertical ? plane.signal(x: 0, y: $0) : plane.signal(x: $0, y: 0))
                    }
                    let want = Self.reference(source, step: step)
                    let peak = Self.pq(source.max()!)
                    var light = 0.0
                    let what = "\(pattern.name), step \(step), \(vertical ? "y" : "x")"
                    for y in 0..<out {
                        for x in 0..<out {
                            let signal = plane.signal(Double(got[y * out + x]))
                            light += Self.nits(signal)
                            // Two 10-bit codes: the half floats of both passes.
                            let wanted = Self.pq(want[vertical ? y : x])
                            guard abs(signal - wanted) < 2.0 / 1023, signal < peak + 1.0 / 1023 else {
                                return XCTFail("\(what), at \(x),\(y): \(signal), want \(wanted)")
                            }
                        }
                    }
                    if pattern.thinLight {
                        let kept = light / Double(out * out)
                            / (source.reduce(0, +) / Double(size))
                        XCTAssertEqual(kept, 1, accuracy: 0.2, what)
                    }
                }
            }
        }
    }

    /// A soft picture, cropped off centre: filtering codes or light gives almost the same value, so
    /// what differs is where each scaler puts it. Half a pixel is over three codes here.
    func testAPQPictureLandsWhereTheSystemScalerPutsIt() throws {
        let rig = try Rig()
        let plane = Plane(240, 160) { x, y in
            0.5 + 0.1 * sin(Double(x) * 2 * .pi / 60) + 0.1 * cos(Double(y) * 2 * .pi / 48)
        }
        let crop = CGRect(x: 0.125, y: 0.1, width: 0.75, height: 0.75)
        let light = try rig.scaled(plane, to: 120, 75, crop: crop, hdr: true)
        let system = try rig.scaled(plane, to: 120, 75, crop: crop, hdr: false)
        let worst = zip(light, system).map { abs(Double($0) - Double($1)) }.max()!
        XCTAssertLessThan(worst * 1023, 1.5)
        let shifted = zip(system, system.dropFirst()).map { abs(Double($0) - Double($1)) / 2 }.max()!
        XCTAssertGreaterThan(shifted * 1023, 3)
    }

    /// An SDR picture, 10-bit here, is the system scaler's to the bit.
    func testAnSDRPictureStaysTheSystemScalers() throws {
        let rig = try Rig()
        let plane = Plane(96, 64) { x, y in x % 4 == 0 || y % 5 == 0 ? 1 : Double(x) / 200 }
        let crop = CGRect(x: 0.125, y: 0, width: 0.75, height: 1)
        let got = try rig.scaled(plane, to: 40, 32, crop: crop, hdr: false)
        let source = try rig.texture(plane)
        let want = try rig.read(40, 32) {
            let out = try rig.texture(.r16Float, 40, 32, [.shaderRead, .shaderWrite])
            let scaler = MPSImageLanczosScale(device: rig.device)
            scaler.edgeMode = .clamp
            var transform = MPSScaleTransform(
                scaleX: 40.0 / 72, scaleY: 0.5, translateX: -12 * 40.0 / 72, translateY: 0)
            withUnsafePointer(to: &transform) { scaler.scaleTransform = $0 }
            scaler.encode(commandBuffer: $0, sourceTexture: source, destinationTexture: out)
            return out
        }
        XCTAssertEqual(got.map(\.bitPattern), want.map(\.bitPattern))
    }
}
#endif
