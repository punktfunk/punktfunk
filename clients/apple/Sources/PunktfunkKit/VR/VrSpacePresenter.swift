// The render loop of a VR stream on a Vision Pro: each refresh takes the system's drawables, asks ARKit for
// the head at the moment that refresh is seen, and draws what `VrSpaceStage` says into every view.
//
// The caller owns the immersive space and the ARKit session. It makes the space's `CompositorLayer` with
// `VrSpaceConfiguration`, and hands the layer and a running `WorldTrackingProvider` to `init`.
//
// Views, projections and rate maps are read again for each frame, as the system may change them.

#if os(visionOS)
import ARKit
import CompositorServices
import Metal
import os
import QuartzCore
import SwiftUI

private let spaceLog = ClientLog(category: "vr")

/// The drawables `VrSpacePresenter` draws into.
public struct VrSpaceConfiguration: CompositorLayerConfiguration {
    public init() {}

    /// A texture for each view: a view in a slice would need the rate map's layer of that slice, which only
    /// a pass over all slices picks.
    ///
    /// Half floats hold linear light above 1, and the dark room does not band. A format with sRGB's curve
    /// is right too, as the GPU encodes the light on its way there. One without it bands in the dark.
    public func makeConfiguration(capabilities: LayerRenderer.Capabilities, configuration: inout LayerRenderer.Configuration) {
        configuration.layout = .dedicated
        configuration.isFoveationEnabled = capabilities.supportsFoveation
            && capabilities.supportedLayouts(options: .foveationEnabled).contains(.dedicated)
        configuration.colorFormat = Self.pick(.rgba16Float, of: capabilities.supportedColorFormats(options: []))
        configuration.depthFormat = Self.pick(.depth32Float, of: capabilities.supportedDepthFormats)
    }

    /// `wanted` if the layer offers it, else the first it offers.
    private static func pick(_ wanted: MTLPixelFormat, of offered: [MTLPixelFormat]) -> MTLPixelFormat {
        offered.contains(wanted) ? wanted : offered.first ?? wanted
    }
}

final class VrSpacePresenter: VrSpaceStage, VrSpacePresenting, @unchecked Sendable {
    private let layer: LayerRenderer
    private let tracking: WorldTrackingProvider
    private let stopped = OSAllocatedUnfairLock(initialState: false)

    // Only the render thread uses these.
    private var onHeadset: ((VrHeadset) -> Void)?
    private var onRefresh: ((VrHeadPose?, Int64, VrRenderPose?) -> Void)?
    private var rate = VrRefreshRate()
    /// What the host draws its eyes for: the views of the moment the rate was known. Nil before.
    private var headset: VrHeadset?
    /// The anchor of the stage's last pose.
    private var anchor: DeviceAnchor?
    private var refreshes = 0

    /// Nil without a Metal device.
    init?(layer: LayerRenderer, tracking: WorldTrackingProvider) {
        guard let renderer = VrSpaceRenderer(
            colour: layer.configuration.colorFormat, depth: layer.configuration.depthFormat) else { return nil }
        (self.layer, self.tracking) = (layer, tracking)
        super.init(renderer: renderer)
    }

    @MainActor func start(onHeadset: @escaping (VrHeadset) -> Void,
                          onRefresh: @escaping (VrHeadPose?, Int64, VrRenderPose?) -> Void,
                          onEnd: @escaping () -> Void) {
        (self.onHeadset, self.onRefresh) = (onHeadset, onRefresh)
        // Holds the presenter until the loop ends.
        let thread = Thread {
            self.run()
            if !self.stopped.withLock({ $0 }) { onEnd() }
            (self.onHeadset, self.onRefresh) = (nil, nil)
        }
        thread.name = "punktfunk-vr-present"
        thread.qualityOfService = .userInteractive
        thread.start()
    }

    @MainActor func stop() { stopped.withLock { $0 = true } }

    private func run() {
        while !stopped.withLock({ $0 }) {
            switch layer.state {
            case .paused: layer.waitUntilRunning()
            case .running: autoreleasepool { refresh() }
            case .invalidated: return
            @unknown default: return
            }
        }
    }

    private static func seconds(_ t: LayerRenderer.Clock.Instant) -> CFTimeInterval {
        let d = LayerRenderer.Clock.Instant.epoch.duration(to: t).components
        return Double(d.seconds) + Double(d.attoseconds) / 1e18
    }

    private func refresh() {
        guard let frame = layer.queryNextFrame() else {
            // No frame is free yet. Asking again at once would keep a core busy.
            usleep(1000)
            return
        }
        frame.startUpdate()
        frame.endUpdate()
        guard let timing = frame.predictTiming() else { return }
        // As late as the system allows: the head and the frame are then the newest.
        LayerRenderer.Clock().wait(until: timing.optimalInputTime)
        // Before the drawables: once they are taken they have to be presented.
        guard let cb = renderer.queue.makeCommandBuffer() else { return }
        let now = CACurrentMediaTime()
        let drawables = frame.queryDrawables()
        guard let own = drawables.first(where: { $0.target == .builtIn }) ?? drawables.first else { return }
        frame.startSubmission()

        // One head for all targets: a recording shows what the wearer sees.
        let due = Self.seconds(own.frameTiming.presentationTime), dueNs = Int64((due * 1e9).rounded())
        let newest = tracking.queryDeviceAnchor(atTimestamp: due)
        let pose = pose(newest?.originFromAnchorTransform, tracking: Self.tracking(newest), uptimeNs: dueNs)
        anchor = newest ?? anchor
        let views = Self.views(own)
        let headset = headset ?? VrHeadset(views: views, milliHz: 0)
        let shown = scene(at: due)
        for drawable in drawables {
            drawable.deviceAnchor = anchor
            if let headset { encode(cb, drawable, shown.scene, headset) }
            drawable.encodePresent(commandBuffer: cb)
        }
        refreshes += 1
        let number = refreshes, deadline = Self.seconds(own.frameTiming.renderingDeadline)
        let predictionMs = (due - now) * 1000, isSeen = isSeen
        // The system does not tell when a drawable lights. One finished in time is taken to light when due,
        // if it has an anchor.
        cb.addCompletedHandler { [tally] cb in
            tally.presented(number, at: isSeen && cb.gpuEndTime <= deadline ? due : 0)
            tally.gpu(ms: (cb.gpuEndTime - cb.gpuStartTime) * 1000)
        }
        // ARKit does not tell when it last measured. The pose is at least as old as it is predicted ahead.
        tally.refreshed(at: now, deadline: deadline, target: due, drawable: number, use: shown.use,
                        poseAgeMs: pose == nil ? nil : predictionMs, predictionMs: predictionMs,
                        cpuMs: (CACurrentMediaTime() - now) * 1000)
        cb.commit()
        frame.endSubmission()

        if self.headset == nil, let milliHz = rate.due(at: due, frame: own.presentationFrameIndex), let headset = VrHeadset(views: views, milliHz: milliHz) {
            self.headset = headset
            tally.reset(period: 1000 / Double(milliHz))
            spaceLog.info("vr headset \(milliHz) mHz left \(headset.leftProjection) right \(headset.rightProjection)")
            onHeadset?(headset)
        }
        onRefresh?(pose, dueNs, shown.first)
    }

    private func encode(_ cb: MTLCommandBuffer, _ drawable: LayerRenderer.Drawable, _ scene: VrSpaceRenderer.Scene,
                        _ headset: VrHeadset) {
        var drawn: [(texture: Int, slice: Int)] = []
        for (view, place) in zip(Self.views(drawable), drawable.views.map(\.textureMap)) {
            let into = (texture: place.textureIndex, slice: place.sliceIndex)
            let maps = drawable.rasterizationRateMaps
            renderer.encode(cb, into: .init(
                colour: drawable.colorTextures[into.texture], depth: drawable.depthTextures[into.texture],
                slice: into.slice, viewport: place.viewport,
                rateMap: maps.indices.contains(into.texture) ? maps[into.texture] : nil,
                clears: !drawn.contains { $0 == into }), view: view, tangents: headset.projection(side: view.side), scene: scene)
            drawn.append(into)
        }
    }

    private static func views(_ drawable: LayerRenderer.Drawable) -> [VrEyeView] {
        drawable.views.enumerated().map {
            VrEyeView(projection: drawable.computeProjection(viewIndex: $0.offset), toHead: $0.element.transform)
        }
    }

    private static func tracking(_ anchor: DeviceAnchor?) -> VrBody.Tracking {
        switch anchor?.trackingState {
        case .tracked: .tracked
        case .orientationTracked: .rotationOnly
        default: .lost
        }
    }
}
#endif
