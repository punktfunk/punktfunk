// VideoToolbox's low-latency super resolution for a small stream: an ML scaler that turns a
// decoded `420v` buffer into a larger one, ahead of the presenter's colour pass and in the same
// command buffer. The presenter then draws the result in place of the decoded buffer.
//
// Loading the model can outlast a frame, so sessions start on a utility queue and frames draw
// without the scaler until one is up.

import CoreMedia
import CoreVideo
import Foundation
import Metal
import QuartzCore
import VideoToolbox
import os

/// Whether passes that hold the scaler fit their frame's time. The scaler runs outside the
/// command buffer's `gpuStartTime…gpuEndTime`, so a pass counts from its issue, or from the end
/// of the pass before it when that is later.
struct ScalerBudget {
    /// The share `DeadlinePacer.cutoff` caps its margin at: a longer pass lands a refresh late.
    static let share = 0.75

    private var lastEnd: CFTimeInterval = 0
    private var heavyPasses = 0
    /// True once `DeadlinePacer.heavyRun` passes in a row ran over. Never clears: passes without
    /// the scaler cannot measure it.
    private(set) var isOver = false

    /// One pass issued at `issuedAt` and done at `end`, `CACurrentMediaTime` seconds, with
    /// `period` seconds to the next. A pass the GPU did not finish counts as over.
    mutating func note(
        issuedAt: CFTimeInterval, end: CFTimeInterval, period: CFTimeInterval, finished: Bool
    ) {
        let fits = finished && end - max(issuedAt, lastEnd) <= period * Self.share
        lastEnd = max(lastEnd, end)
        heavyPasses = fits ? 0 : heavyPasses + 1
        if heavyPasses >= DeadlinePacer.heavyRun { isOver = true }
    }
}

#if !targetEnvironment(simulator)
private let resolverLog = ClientLog(category: "presenter")

/// The scaler's session for the current frame size and factor. `session` and `encode` run on the
/// render thread; the utility queue and Metal's completion threads reach only the locked state.
@available(macOS 26, iOS 26, tvOS 26, visionOS 26, *)
final class SuperResolver {
    private typealias Configuration = VTLowLatencySuperResolutionScalerConfiguration

    /// A started session and the pool its results come from. Every command buffer that uses it
    /// holds it, so the session ends after the last of them.
    final class Session: @unchecked Sendable {
        fileprivate let processor = VTFrameProcessor()
        fileprivate let pool: CVPixelBufferPool

        /// nil when VideoToolbox refuses the size or the factor. Blocks while the model loads.
        fileprivate init?(size: CGSize, factor: Float) {
            let configuration = Configuration(
                frameWidth: Int(size.width), frameHeight: Int(size.height), scaleFactor: factor)
            var attributes = configuration.destinationPixelBufferAttributes
            attributes[kCVPixelBufferMetalCompatibilityKey as String] = true
            var pool: CVPixelBufferPool?
            CVPixelBufferPoolCreate(nil, nil, attributes as CFDictionary, &pool)
            guard let pool else { return nil }
            self.pool = pool
            do {
                try processor.startSession(configuration: configuration)
            } catch {
                let line = "stage2: no super resolution for this picture: \(error)"
                resolverLog.info("\(line, privacy: .public)")
                return nil
            }
            let line = "stage2: super resolution \(Int(size.width))x\(Int(size.height)) → "
                + "\(Int(size.width * CGFloat(factor)))x\(Int(size.height * CGFloat(factor)))"
            resolverLog.info("\(line, privacy: .public)")
        }

        deinit {
            nonisolated(unsafe) let processor = processor
            SuperResolver.queue.async { processor.endSession() }
        }
    }

    private struct State {
        var size = CGSize.zero
        /// Empty until the queue has asked VideoToolbox.
        var factors: [Float] = []
        var factor: Float?
        var session: Session?
    }

    private static let queue = DispatchQueue(label: "io.unom.punktfunk.superres", qos: .utility)
    private let state = OSAllocatedUnfairLock(initialState: State())
    private let budget = OSAllocatedUnfairLock(initialState: ScalerBudget())
    private var lastIssued: CFTimeInterval = 0

    /// The session that scales a frame of `size` whose visible `crop` a `target`-sized drawable
    /// shows. nil when no factor fits, while the session starts, and for good once the passes
    /// run over their budget. A new size or factor ends the session and starts the next.
    func session(size: CGSize, crop: CGSize, target: CGSize) -> Session? {
        let over = budget.withLock { $0.isOver }
        return state.withLock { now in
            if over {
                if now.session != nil {
                    resolverLog.info("stage2: super resolution runs over its frame budget — off")
                }
                now = State()
                return nil
            }
            if now.size != size {
                now = State(size: size)
                Self.queue.async { [state] in
                    let factors = Configuration.isSupported
                        ? Configuration.supportedScaleFactors(
                            frameWidth: Int(size.width), frameHeight: Int(size.height)) : []
                    state.withLock { if $0.size == size { $0.factors = factors } }
                }
            }
            guard let factor = MetalVideoPresenter.superResolutionFactor(
                crop: crop, target: target, supported: now.factors)
            else { return nil }
            if now.factor != factor {
                now.factor = factor
                now.session = nil
                Self.queue.async { [state] in
                    let started = Session(size: size, factor: factor)
                    state.withLock {
                        if $0.size == size, $0.factor == factor { $0.session = started }
                    }
                }
            }
            return now.session
        }
    }

    /// Encode the scaling of `source` into `commandBuffer` and return the buffer it fills, for
    /// passes encoded after it. nil when no buffer could be had. `period` is the refresh the
    /// pass has to fit, 0 for the time since the last one.
    func encode(
        _ source: CVPixelBuffer, with session: Session, commandBuffer: MTLCommandBuffer,
        period: CFTimeInterval
    ) -> CVPixelBuffer? {
        var result: CVPixelBuffer?
        CVPixelBufferPoolCreatePixelBuffer(nil, session.pool, &result)
        // The scaler reads one frame at a time, so any rising stamp serves.
        let stamp = CMClockGetTime(CMClockGetHostTimeClock())
        guard let result,
              let input = VTFrameProcessorFrame(buffer: source, presentationTimeStamp: stamp),
              let output = VTFrameProcessorFrame(buffer: result, presentationTimeStamp: stamp)
        else { return nil }
        session.processor.process(
            with: commandBuffer,
            parameters: VTLowLatencySuperResolutionScalerParameters(
                sourceFrame: input, destinationFrame: output))
        let issued = CACurrentMediaTime()
        let time = period > 0 ? period : issued - lastIssued
        lastIssued = issued
        commandBuffer.addCompletedHandler { [budget] cb in
            _ = (session, source, result)
            budget.withLock {
                $0.note(
                    issuedAt: issued, end: cb.gpuEndTime, period: time,
                    finished: cb.status == .completed)
            }
        }
        return result
    }
}
#endif
