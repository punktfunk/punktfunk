// The mirror (CONTEXT.md): what the headset's wearer sees, in the stream's window on the Mac.
//
// It draws the newest refresh's scene once more, for the left eye alone and without the lens
// (`VrPresenter.encodeMirror`), so the waiting room, the card of text and the room screen are in it as
// they are in the headset.
//
// The headset comes first. The mirror runs on the main thread, on the Mac screen's own display link, with
// a Metal queue of its own and one picture on the GPU at a time. A refresh never waits for it: it leaves
// its scene behind only when it finds the lock free. Decoded pictures are read where the refreshes read
// them; Metal orders those reads after the conversion, across queues too (checked on macOS 27.3).

#if os(macOS)
import AVFoundation
import AppKit
import Metal
import QuartzCore
import os
import simd

/// How one refresh drew everything but its pictures. Numbers alone, so storing one frees nothing.
struct VrScene {
    /// The moment the refresh was shown. Tells one scene from the next.
    let target: CFTimeInterval
    let view: VrView
    let room: (centre: SIMD3<Float>, generation: UInt64)?
    let card: VrCardDraw?
    let screen: (place: VrRoomScreenPlace, weight: Float)?
}

/// When the mirror draws.
struct VrMirrorRule {
    /// Plenty for people who watch.
    static let maxHz = 60.0
    /// The display link's times are not exactly a period apart.
    static let slackS = 0.001

    private var drawnAt = -TimeInterval.infinity
    private var drawn: CFTimeInterval?

    /// Whether to draw the picture shown at `time`. `visible`: some of the window shows; `busy`: the last
    /// picture is still on the GPU; `scene`: the newest one's `target`, nil before the first.
    mutating func draws(_ scene: CFTimeInterval?, visible: Bool, busy: Bool, at time: CFTimeInterval) -> Bool {
        guard visible, !busy, let scene, scene != drawn, time - drawnAt > 1 / Self.maxHz - Self.slackS else { return false }
        (drawnAt, drawn) = (time, scene)
        return true
    }
}

/// The mirror's picture, in the middle of black. It keeps the last one when the presenter stops.
@MainActor
final class VrMirrorView: NSView, CAMetalDisplayLinkDelegate {
    private weak var presenter: VrPresenter?
    private let mirror: VrRenderer.Mirror
    private let queue: MTLCommandQueue
    let picture = CAMetalLayer()
    private(set) var link: CAMetalDisplayLink?
    private var occlusion: NSObjectProtocol?
    private var rule = VrMirrorRule()
    private let onGpu = OSAllocatedUnfairLock(uncheckedState: (busy: false, ms: VrTally.Histogram()))

    /// Of a presenter that has started: its colours are known then. Nil when Metal refuses.
    init?(presenter: VrPresenter) {
        let renderer = presenter.renderer
        guard let mirror = renderer.makeMirror(), let queue = renderer.device.makeCommandQueue() else {
            mirrorLog.warning("vr mirror not made: Metal refused its pipeline or queue")
            return nil
        }
        (self.presenter, self.mirror, self.queue) = (presenter, mirror, queue)
        super.init(frame: .zero)
        picture.device = renderer.device
        picture.pixelFormat = VrRenderer.pixelFormat
        picture.isOpaque = true
        // The pictures hold the headset's panel codes. With their colour space macOS shows the same colours here.
        picture.colorspace = renderer.panel.space
        wantsLayer = true
        layer?.backgroundColor = .black
        layer?.addSublayer(picture)
    }

    required init?(coder: NSCoder) { nil }

    override func layout() {
        super.layout()
        let scale = window?.backingScaleFactor ?? 1
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        picture.frame = AVMakeRect(aspectRatio: mirror.shape, insideRect: bounds)
        picture.contentsScale = scale
        picture.drawableSize = CGSize(
            width: max((picture.frame.width * scale).rounded(), 1), height: max((picture.frame.height * scale).rounded(), 1))
        CATransaction.commit()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        needsLayout = true
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let occlusion { NotificationCenter.default.removeObserver(occlusion) }
        link?.invalidate()
        (occlusion, link) = (nil, nil)
        guard let window else {
            mirrorLog.info("vr mirror gpu_ms=\(onGpu.withLockUnchecked { $0.ms.spread }.logged)")
            return
        }
        occlusion = NotificationCenter.default.addObserver(
            forName: NSWindow.didChangeOcclusionStateNotification, object: window, queue: .main
        ) { [weak self] _ in MainActor.assumeIsolated { self?.follow() } }
        let link = CAMetalDisplayLink(metalLayer: picture)
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 24, maximum: Float(VrMirrorRule.maxHz), preferred: Float(VrMirrorRule.maxHz))
        link.delegate = self // held weakly
        link.add(to: .main, forMode: .common)
        self.link = link
        follow()
    }

    /// False for a window that is covered, minimised, closed or in another Space.
    private var visible: Bool { window?.occlusionState.contains(.visible) ?? false }

    private func follow() { link?.isPaused = !visible }

    nonisolated func metalDisplayLink(_ link: CAMetalDisplayLink, needsUpdate update: CAMetalDisplayLink.Update) {
        MainActor.assumeIsolated {
            guard let cb = draw(into: update.drawable.texture, visible: visible, at: update.targetPresentationTimestamp)
            else { return }
            cb.present(update.drawable)
            cb.commit()
        }
    }

    /// The commands that draw the picture shown at `time`; nil when `rule` or Metal has none.
    func draw(into target: MTLTexture, visible: Bool, at time: CFTimeInterval) -> MTLCommandBuffer? {
        guard let presenter, let scene = presenter.lastScene.withLockUnchecked({ $0 }),
              rule.draws(scene.target, visible: visible, busy: onGpu.withLockUnchecked { $0.busy }, at: time),
              let cb = queue.makeCommandBuffer()
        else { return nil }
        presenter.encodeMirror(cb, into: target, scene: scene, with: mirror)
        onGpu.withLockUnchecked { $0.busy = true }
        cb.addCompletedHandler { [onGpu] cb in
            onGpu.withLockUnchecked {
                $0.busy = false
                $0.ms.add((cb.gpuEndTime - cb.gpuStartTime) * 1000)
            }
        }
        return cb
    }
}

private let mirrorLog = ClientLog(category: "vr")
#endif
