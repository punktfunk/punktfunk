// The mirror (CONTEXT.md): what the headset's wearer sees, in the stream's window on the Mac.
//
// It draws the newest refresh's scene once more, for the left eye alone and without the lens
// (`VrPresenter.encodeMirror`), so the waiting room, the card of text and the room screen are in it as
// they are in the headset.
//
// The headset comes first. The mirror runs on the main thread, on the Mac screen's own display link, with
// a Metal queue of its own and one picture on the GPU at a time. The two share two locks. A refresh leaves
// its scene behind only when it finds that lock free. The one over the newest pictures it does wait for,
// while the mirror copies a few references. Decoded pictures are read where the refreshes read them; Metal
// orders those reads after the conversion, across queues too (checked on macOS 27.3).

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

/// Whether there is a mirror, when it draws and how large.
struct VrMirrorRule {
    /// Plenty for people who watch.
    static let maxHz = 60.0
    /// The picture's longest side in pixels; the layer scales it up from there. At `maxHz` that is 7% of
    /// the pixels the headset draws at 120 Hz, however large the window.
    static let maxSide: CGFloat = 1080
    /// The display link's times are not exactly a period apart.
    static let slackS = 0.001

    /// A synced present in a window waits for other changes on screen below macOS 27
    /// (`Stage2Pipeline.displaySync`), and the mirror presents on the thread that takes the game's mouse.
    /// `asked` is `PUNKTFUNK_VR_MIRROR`, a diagnostic switch: 0 for a stream without the mirror.
    static func allowed(asked: String?, osMajor: Int) -> Bool { osMajor >= 27 && asked != "0" }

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
    private var observers: [NSObjectProtocol] = []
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
        // Unsynced presents in a window have crashed a Mac's display driver.
        picture.displaySyncEnabled = true
        // The pictures hold the headset's panel codes. With their colour space macOS shows the same colours here.
        picture.colorspace = renderer.panel.space
        wantsLayer = true
        layer?.backgroundColor = .black
        layer?.addSublayer(picture)
    }

    required init?(coder: NSCoder) { nil }

    override func layout() {
        super.layout()
        let at = AVMakeRect(aspectRatio: mirror.shape, insideRect: bounds)
        let scale = min(window?.backingScaleFactor ?? 1, VrMirrorRule.maxSide / max(at.width, at.height, 1))
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        picture.frame = at
        picture.contentsScale = scale
        picture.drawableSize = CGSize(width: max((at.width * scale).rounded(), 1), height: max((at.height * scale).rounded(), 1))
        CATransaction.commit()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        needsLayout = true
    }

    /// Also called before the view goes, so nothing outlives it.
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
        relink()
        guard let window else {
            mirrorLog.info("vr mirror gpu_ms=\(onGpu.withLockUnchecked { $0.ms.spread }.logged)")
            return
        }
        func on(_ name: NSNotification.Name, _ then: @escaping @MainActor (VrMirrorView) -> Void) {
            observers.append(NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) {
                [weak self] _ in MainActor.assumeIsolated { if let self { then(self) } }
            })
        }
        on(NSWindow.didChangeOcclusionStateNotification) { $0.follow() }
        on(NSWindow.didChangeScreenNotification) { $0.relink() }
    }

    /// A display link for the screen the window is on; none without a window. One made on another screen
    /// can keep that screen's clock.
    private func relink() {
        link?.invalidate()
        link = nil
        guard window != nil else { return }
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
