// The PS VR2's display, owned while the VR presenter runs: found among the Mac's displays by its
// EDID, set to 4000 × 2040 at the asked refresh, covered by a borderless window and drawn at
// every refresh on the headset's own display link, on a real-time thread.
//
// Each refresh asks the head tracker for the pose at the moment that refresh is seen and draws
// with it, so a refresh that comes late still shows the head where it is. The newest frame is
// turned to that pose over the waiting room, as `VrFrameRule` says. A card of text stands in the room
// or over the frame, as `VrCardRule` says, and a flat game's picture on the room screen, as
// `VrRoomScreenRule` says. The refresh path waits on nothing but the drawable: the tracker's
// `pose(at:)` takes no lock a USB thread holds for long, and the frame's, the card's, the light's and
// the counters' locks are held for a few stores. Nothing logs, and the only allocations per refresh
// are inside Metal's calls: the command buffer and its handlers.
//
// `start` and `stop` run on the main thread. `stop` restores the display's mode; the mode is set
// for this process only, so the system restores it too if the process dies. When the headset's
// display goes away, the presenter stops itself and says so through `onEnd`.

#if os(macOS)
import AppKit
import IOKit
import Metal
import QuartzCore
import os
import simd

private let presenterLog = ClientLog(category: "vr")

public final class VrPresenter: @unchecked Sendable {
    /// The middle panel row lights this many refreshes after the link's target time: the panel
    /// lights 2040 of its 2200 line times a refresh, top to bottom (Monado's timing, which GAV
    /// PSVR2 Player and Halliday predict to). Tune it here if photons arrive later.
    static let photonDelayRefreshes = 0.5 * 2040.0 / 2200.0
    /// The real-time thread's policy: up to 1 ms of work a refresh, done within 3 ms of its start.
    /// The first presenter prototype ran this policy on the headset at 90 and 120 Hz.
    static let computationNs = 1_000_000.0
    static let constraintNs = 3_000_000.0

    private let tracker: Psvr2Tracker
    let renderer: VrRenderer
    let layer = CAMetalLayer()
    let tally: VrTally
    var display: VrDisplay.Taken?
    /// Sets the display's mode again at the first picture (`firstShown`). A test puts its own here.
    var renew: (CGDirectDisplayID) throws -> Void = VrDisplay.renew
    private var window: NSWindow?
    /// The link thread's stop flag, and its signal once it has let go of the link.
    private var thread: (stop: OSAllocatedUnfairLock<Bool>, gone: DispatchSemaphore)?
    /// Holds the presenter weakly for the display reconfiguration callback.
    private let watch = DisplayWatch()
    private var onEnd: ((VrPresenterError) -> Void)?
    private var stopped = false
    /// Built once. Adding a handler still costs about two small heap blocks inside Metal's call,
    /// measured alike for a Swift closure and a block.
    private let presented: MTLDrawablePresentedHandler
    private let completed: MTLCommandBufferHandler
    private let blackPresented: MTLDrawablePresentedHandler
    /// The newest converted frame, swapped in by `submit`, and the room screen, nil before its first
    /// call. One lock, so that a stream with no room screen takes no other.
    private let newest = OSAllocatedUnfairLock<(frame: Frame?, screen: RoomScreen?)>(uncheckedState: (nil, nil))
    /// The card to show, number 0 for none, swapped in by `say`.
    private let newestCard = OSAllocatedUnfairLock<(number: UInt64, overGame: Bool)>(initialState: (0, false))
    /// The newest scene that showed in the headset, for the mirror; nil before the first. It stays while
    /// the panel is black.
    let lastScene = OSAllocatedUnfairLock<VrScene?>(uncheckedState: nil)
    private let hdr: VrHdr
    private let lights: OSAllocatedUnfairLock<VrLightSwitch>
    /// Has the headset set to a light and tells whether it took the level, without blocking.
    public typealias SetLight = (VrLight, @escaping @Sendable (Bool) -> Void) -> Void
    /// Set before the link thread starts.
    private var setLight: SetLight?
    /// The frames hold the display's own codes: its profile fits (`useColours`).
    private(set) var drawsPanelCodes = false

    struct Frame {
        let texture: MTLTexture
        /// The light its codes are made for.
        let light: VrLight
        let renderPose: VrRenderPose?
        let generation: UInt64?
        let arrival: CFTimeInterval
        /// Counts the submits, from 1: a refresh tells a frame's first drawing by it.
        let number: UInt64
        /// How its picture is squeezed.
        var shape = VrShape.flat
    }

    private struct RoomScreen {
        var state = VrRoomScreenState.hidden
        /// The newest picture and the light its codes are made for. It stays until the next one: one
        /// that was hidden still has to fade out.
        var picture: (drawn: VrRoomScreenPicture, light: VrLight)?
        /// The picture came since the screen was hidden last.
        var isNew = false
        /// When the picture came, or when the screen stopped being hidden, if that is later.
        var since: CFTimeInterval = 0
        /// Counts the wishes for a new place: each `placeRoomScreen` and each `hidden`.
        var places = 0
    }

    // The link thread's own state.
    var period: CFTimeInterval = 1.0 / 90
    private var view = VrView.origin
    private var room: (centre: SIMD3<Float>, generation: UInt64)?
    private var card = VrCardRule()
    private var screen = VrRoomScreenRule()
    private var onRefresh: ((Psvr2Pose?, Int64, VrRenderPose?) -> Void)?
    /// The number of the frame drawn last.
    private var lastDrawn: UInt64 = 0
    /// Counted under `newest`'s lock.
    private var submits: UInt64 = 0
    /// Draws the still wall in place of the host's frames; nil unless the diagnostic switch asks for it.
    private let still: VrStill?

    /// Nil without a Metal device.
    public convenience init?(tracker: Psvr2Tracker, optics: Psvr2Optics) {
        guard let renderer = VrRenderer(optics: optics) else { return nil }
        self.init(tracker: tracker, renderer: renderer, hdr: .psvr2,
                  still: VrStill.wanted(device: renderer.device, optics: optics))
    }

    init(tracker: Psvr2Tracker, renderer: VrRenderer, hdr: VrHdr, still: VrStill? = nil) {
        let tally = VrTally()
        let lights = OSAllocatedUnfairLock(initialState: VrLightSwitch(settleS: hdr.settleS, taken: nil))
        self.hdr = hdr
        self.lights = lights
        self.tracker = tracker
        self.renderer = renderer
        self.tally = tally
        self.still = still
        still?.missed = { tally.snapshot().missedRefreshes }
        presented = { [watch] in
            if tally.presented($0.drawableID, at: $0.presentedTime) { watch.shown() }
        }
        blackPresented = { [watch] in
            let time = $0.presentedTime
            if tally.presented($0.drawableID, at: time) { watch.shown() }
            lights.withLock { $0.blackShown(at: time) }
        }
        completed = { tally.gpu(ms: ($0.gpuEndTime - $0.gpuStartTime) * 1000) }
        layer.device = renderer.device
        layer.pixelFormat = VrRenderer.pixelFormat
        layer.framebufferOnly = true
        layer.isOpaque = true
        layer.displaySyncEnabled = true
        layer.maximumDrawableCount = 2
        layer.colorspace = renderer.panel.space
        watch.presenter = self
    }

    /// Frames are written in the codes of a display with this colour space, and the layer says so:
    /// macOS then changes nothing. With a profile that does not fit, or none, frames stay sRGB
    /// and macOS converts them.
    func useColours(of display: CGColorSpace) {
        let panel = VrPanel(display: display)
        if panel == nil { presenterLog.warning("vr display profile does not fit: macOS converts its colours") }
        renderer.panel = panel ?? .srgb
        drawsPanelCodes = panel != nil
        layer.colorspace = renderer.panel.space
    }

    /// Raises the stop flag; the window closes and the mode returns on the main queue.
    deinit {
        CGDisplayRemoveReconfigurationCallback(DisplayWatch.callback, Unmanaged.passUnretained(watch).toOpaque())
        thread?.stop.withLock { $0 = true }
        let window = window, display = display
        DispatchQueue.main.async {
            window?.orderOut(nil)
            window?.close()
            if let display { VrDisplay.give(display) }
        }
    }

    /// Seconds between two refreshes of the panel in its mode of `refreshHz`.
    static func period(refreshHz: Int) throws -> CFTimeInterval {
        guard let milliHz = VrDisplay.milliHz[refreshHz] else { throw VrPresenterError.badRate(refreshHz) }
        return 1000 / Double(milliHz)
    }

    /// Takes the headset's display at `refreshHz`, 90 or 120, and starts drawing. `onRefresh` is
    /// called on the link thread at every refresh with the pose it drew, nil while the headset has
    /// none, the moment it was predicted for (ns, `CLOCK_UPTIME_RAW`), and the render pose of a
    /// frame this refresh draws for the first time; it must not block.
    /// `setLight` is called there when pictures of the other light come; without it the panel
    /// stays as it is, and a PQ picture's highlights are cut at SDR white. `onEnd` is called on the
    /// main thread if the presenter stops itself, with why.
    ///
    /// Once in a presenter's life: after a stop, macOS 27.3 shows next to none of its pictures. Why
    /// is not known. The next stream makes a presenter of its own.
    @MainActor
    public func start(refreshHz: Int, setLight: SetLight? = nil,
                      onRefresh: ((Psvr2Pose?, Int64, VrRenderPose?) -> Void)? = nil,
                      onEnd: ((VrPresenterError) -> Void)? = nil) throws {
        let period = try Self.period(refreshHz: refreshHz)
        guard display == nil, !stopped else { throw VrPresenterError.startedBefore }
        let taken = try VrDisplay.take(refreshHz: refreshHz)
        display = taken
        self.onEnd = onEnd
        self.onRefresh = onRefresh
        follow(setLight)
        CGDisplayRegisterReconfigurationCallback(DisplayWatch.callback, Unmanaged.passUnretained(watch).toOpaque())
        useColours(of: CGDisplayCopyColorSpace(taken.id))
        let frame = VrDisplay.frame(of: taken.id)
        let window = ScreenWindows.coverWindow(frame)
        window.ignoresMouseEvents = true
        window.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle, .fullScreenAuxiliary]
        let view = NSView(frame: NSRect(origin: .zero, size: frame.size))
        layer.drawableSize = CGSize(width: VrDisplay.panelWidth, height: VrDisplay.panelHeight)
        layer.contentsScale = CGFloat(VrDisplay.panelWidth) / frame.width
        layer.frame = view.bounds
        view.layer = layer // layer-hosting: assign before wantsLayer
        view.wantsLayer = true
        window.contentView = view
        window.orderFrontRegardless()
        self.window = window

        let hz = Float(refreshHz)
        self.period = period
        tally.reset(period: period)
        let stop = OSAllocatedUnfairLock(initialState: false), gone = DispatchSemaphore(value: 0)
        thread = (stop, gone)
        let delegate = LinkDelegate(self)
        let t = Thread { [layer] in
            Self.makeRealtime(period: period)
            let link = CAMetalDisplayLink(metalLayer: layer)
            link.preferredFrameLatency = 1
            link.preferredFrameRateRange = CAFrameRateRange(minimum: hz, maximum: hz, preferred: hz)
            link.delegate = delegate // held weakly by the link
            link.add(to: .current, forMode: .default)
            withExtendedLifetime(delegate) {
                while !stop.withLock({ $0 }) {
                    _ = CFRunLoopRunInMode(.defaultMode, 0.1, false)
                }
            }
            link.invalidate()
            gone.signal()
        }
        t.name = "punktfunk-vr-present"
        t.qualityOfService = .userInteractive
        t.start()
    }

    /// Starts in SDR light, whose level the headset has just taken, and changes it through
    /// `setLight` from here on.
    func follow(_ setLight: SetLight?) {
        self.setLight = setLight
        let taken = setLight == nil ? nil : CACurrentMediaTime()
        lights.withLock { $0 = VrLightSwitch(settleS: hdr.settleS, taken: taken) }
    }

    /// Stops drawing for good, closes the window and restores the display's mode. Safe when not
    /// started.
    @MainActor
    public func stop() {
        stopped = true
        CGDisplayRemoveReconfigurationCallback(DisplayWatch.callback, Unmanaged.passUnretained(watch).toOpaque())
        if let thread {
            thread.stop.withLock { $0 = true }
            if thread.gone.wait(timeout: .now() + 2) == .success { self.thread = nil }
        }
        window?.orderOut(nil)
        window?.close()
        window = nil
        if let display { VrDisplay.give(display) }
        display = nil
        onEnd = nil
    }

    /// The headset's display went away: off the screen at once, then stop and say why.
    @MainActor
    fileprivate func displayRemoved(_ id: CGDirectDisplayID) {
        guard id == display?.id else { return }
        window?.orderOut(nil)
        let onEnd = onEnd
        stop()
        onEnd?(.displayGone)
    }

    /// The first drawable of this start is on the panel. A start that changed the mode needs no
    /// renewal: the change itself has the link timed by the headset.
    @MainActor
    fileprivate func firstShown() {
        guard let display, display.restore == nil else { return }
        do {
            try renew(display.id)
            presenterLog.info("vr display mode renewed at the first picture")
        } catch {
            presenterLog.warning("vr display mode not renewed, refreshes may be left out: \(error)")
        }
    }

    /// Hands the presenter a decoded frame, both eyes side by side, with the head pose it was drawn
    /// for and that pose's tracking generation. Without both, the frame is shown fixed to the
    /// head, and only briefly. Call from one thread at a time; returns once the frame is queued on the GPU.
    ///
    /// With the still wall, the wall for the frame's render pose takes the frame's place once the GPU has
    /// drawn it, and a frame without one is left out.
    public func submit(_ image: ReadyImage, renderPose: VrRenderPose?, trackingGeneration: UInt64?) {
        if let still {
            guard let renderPose else { return }
            return still.draw(for: renderPose.orientation) { [weak self] in
                self?.submit($0, light: .sdr, shape: $1, renderPose: renderPose, trackingGeneration: trackingGeneration)
            }
        }
        let light = lights.withLock { $0.light(pq: image.isHDR) }
        guard let texture = renderer.convert(image, white: hdr.white(light)) else { return }
        submit(texture, light: light, shape: VrShape.flat, renderPose: renderPose, trackingGeneration: trackingGeneration)
    }

    /// `submit` for a frame that is a texture already, in the codes of `light` and squeezed by `shape`.
    private func submit(_ texture: MTLTexture, light: VrLight, shape: SIMD2<Float>, renderPose: VrRenderPose?,
                        trackingGeneration: UInt64?) {
        newest.withLockUnchecked {
            submits += 1
            $0.frame = Frame(
                texture: texture, light: light, renderPose: renderPose,
                generation: trackingGeneration, arrival: CACurrentMediaTime(), number: submits, shape: shape)
        }
        tally.submitted()
    }

    /// Shows `words` on a card, nil for no card, from the next refresh on. A frame covers the card
    /// with the room, unless the words belong over the game. Before `start` too.
    @MainActor
    public func say(_ words: VrWords?) {
        let card = (number: words.map(renderer.write) ?? 0, overGame: words?.overGame ?? false)
        newestCard.withLock { $0 = card }
    }

    /// Hands the presenter a decoded picture for the room screen, of any size, SDR or HDR. It is
    /// drawn once the screen is `shown`, and stays until the next one, however long that takes. Call from
    /// one thread at a time, which need not be `submit`'s; returns once the picture is queued on the GPU.
    public func submitRoomScreen(_ image: ReadyImage) {
        let light = lights.withLock { $0.light(pq: image.isHDR) }
        guard let drawn = renderer.convertRoomScreen(image, white: hdr.white(light)) else { return }
        change { ($0.picture, $0.isNew, $0.since) = ((drawn, light), true, CACurrentMediaTime()) }
    }

    /// Fades the room screen in or out from the next refresh on. Any thread. Stop its pictures before
    /// it is `hidden`: one that comes later is taken for the next game's. What a wearer has to read
    /// while it shows must be `overGame`: the screen hides other words. It never covers the still wall.
    public func setRoomScreen(_ state: VrRoomScreenState) {
        guard still == nil else { return }
        change {
            if state == .hidden {
                ($0.isNew, $0.places) = (false, $0.places + 1)
            } else if $0.state == .hidden {
                $0.since = CACurrentMediaTime()
            }
            $0.state = state
        }
    }

    /// Fades the room screen out where it is and in again where the head looks then; a faded one stands
    /// there when it is next `shown`. For a player who recentres in SteamVR, which nothing on this Mac hears
    /// of, so nothing calls it. By itself the screen goes along when the floor moves, and is placed
    /// again when a new tracking generation finds the head more than 0.2 m or 15° from where it was: the
    /// axes are new, or tracking was lost for over 100 ms. Any thread.
    public func placeRoomScreen() { change { $0.places += 1 } }

    private func change(_ body: (inout RoomScreen) -> Void) {
        // Freeing a texture takes long, and the link thread waits for this lock.
        let old = newest.withLockUnchecked { newest in
            let old = newest.screen
            var screen = old ?? RoomScreen()
            body(&screen)
            newest.screen = screen
            return old
        }
        withExtendedLifetime(old) {}
    }

    /// What the presenter has counted since `start`.
    public func stats() -> VrPresentStats {
        var stats = tally.snapshot()
        if let screen = newest.withLockUnchecked({ $0.screen }), screen.state != .hidden {
            stats.roomScreenWaitS = CACurrentMediaTime() - screen.since
        }
        return stats
    }

    /// One refresh, on the link thread.
    fileprivate func refresh(_ update: CAMetalDisplayLink.Update) {
        let now = CACurrentMediaTime()
        let target = update.targetPresentationTimestamp
        guard let cb = renderer.queue.makeCommandBuffer() else { return }
        let drawable = update.drawable
        let drawn = draw(cb, into: drawable.texture, now: now, target: target)
        drawable.addPresentedHandler(drawn.shown)
        cb.addCompletedHandler(completed)
        cb.present(drawable)
        cb.commit()
        let (pose, poseNs) = drawn.head
        let nowNs = Int64(now * 1e9)
        tally.refreshed(
            at: now, deadline: update.targetTimestamp, target: target, drawable: drawable.drawableID, use: drawn.use,
            poseAgeMs: pose.map { Double($0.poseAgeNs) / 1e6 },
            predictionMs: Double(poseNs - nowNs) / 1e6, cpuMs: (CACurrentMediaTime() - now) * 1000)
        onRefresh?(pose, poseNs, Self.firstDrawing(drawn.frame, use: drawn.use, last: &lastDrawn))
    }

    /// The floor point the waiting room is centred on for a head at `head`: height 0, the floor
    /// that the poses sent to the host stand on.
    static func roomCentre(under head: SIMD3<Float>) -> SIMD3<Float> { SIMD3(head.x, 0, head.z) }

    /// The render pose of frame `f` if this refresh, drawing as `use` says, shows it turned for
    /// the first time. Nil for a repeated drawing, and for a frame held or not shown: a held
    /// frame's render pose may be of another tracking generation than the head's. `last` is the
    /// number of the frame drawn last.
    static func firstDrawing(_ f: Frame?, use: VrFrameRule.Use, last: inout UInt64) -> VrRenderPose? {
        guard let f, use != .room, f.number != last else { return nil }
        last = f.number
        guard case .turned = use else { return nil }
        return f.renderPose
    }

    /// The tracker's head at the moment a refresh shown at `target` is seen, and that moment in ns. The
    /// refresh is drawn for it; without a pose, for the last one there was.
    private func head(at target: CFTimeInterval) -> (pose: Psvr2Pose?, ns: Int64) {
        let ns = Int64((target + Self.photonDelayRefreshes * period) * 1e9)
        let pose = tracker.pose(at: ns)
        if let pose {
            view = VrView(position: pose.position, orientation: pose.orientation)
            if room?.generation != pose.trackingGeneration {
                room = (Self.roomCentre(under: pose.position), pose.trackingGeneration)
            }
        }
        return (pose, ns)
    }

    /// Encodes the refresh shown at `target` for `head`: the newest frame over the room, with the card and
    /// the room screen, all in the codes of the light the panel is in, or black while the light changes.
    /// `shown` hears of its present; `frame` is the newest frame, drawn unless `use` is the room alone.
    func draw(_ cb: MTLCommandBuffer, into texture: MTLTexture, now: CFTimeInterval, target: CFTimeInterval)
        -> (use: VrFrameRule.Use, shown: MTLDrawablePresentedHandler, frame: Frame?, head: (pose: Psvr2Pose?, ns: Int64)) {
        let head = head(at: target)
        let (newest, asked) = newest.withLockUnchecked { $0 }
        let draw = Self.frameDraw(newest, seenAt: target, head: view.orientation, generation: room?.generation)
        let said = newestCard.withLock { $0 }
        let card = card.refresh(
            said.number, overGame: said.overGame, view: view, generation: room?.generation, at: target)
        let screen = asked.flatMap { asked -> (VrRoomScreenDraw, VrLight)? in
            let at = screen.refresh(
                asked.state, hasPicture: asked.isNew, places: asked.places, view: view, generation: room?.generation,
                at: target)
            guard let at, let (drawn, light) = asked.picture else { return nil }
            return (VrRoomScreenDraw(picture: drawn, place: at.place, weight: at.weight), light)
        }
        let step = lights.withLock {
            var light = draw.frame == nil ? nil : newest?.light
            // HDR light shows SDR codes right too, so it stays while either stream's last picture needs
            // it, even one no longer drawn: each change is a moment of black in the middle of a game.
            if let screen { light = $0.light(pq: screen.1 == .hdr || newest?.light == .hdr) }
            return $0.refresh(light, now: now, target: target, period: period)
        }
        switch step {
        case .show(let light):
            let white = hdr.white(light)
            let shown = screen.map { shown, own in
                var shown = shown
                shown.scale = white / hdr.white(own)
                shown.frameScale = white / hdr.white(newest?.light ?? light)
                return shown
            }
            renderer.encode(cb, into: texture, view: view, room: room?.centre ?? .zero,
                            white: white, frame: draw.frame, card: card, screen: shown)
            // Never waits: a refresh that finds the mirror reading is one the mirror goes without.
            lastScene.withLockIfAvailableUnchecked {
                $0 = VrScene(target: target, view: view, room: room, card: card,
                             screen: screen.map { ($0.0.place, $0.0.weight) })
            }
            return (draw.use, presented, newest, head)
        case .black(let ask):
            renderer.encodeBlack(cb, into: texture)
            if let ask {
                setLight?(ask) { [lights] taken in
                    let now = CACurrentMediaTime()
                    lights.withLock { $0.answered(taken, at: now) }
                }
            }
            return (.room, blackPresented, newest, head)
        }
    }

    /// Encodes `scene` as the left eye sees it, over all of `target`, with the newest pictures. SDR white
    /// gets the top code whatever light each picture was made for, and the highlights above it are cut.
    /// It takes `newest` as `stats` does, and nothing else that a refresh takes.
    func encodeMirror(_ cb: MTLCommandBuffer, into target: MTLTexture, scene: VrScene, with mirror: VrRenderer.Mirror) {
        let (frame, asked) = newest.withLockUnchecked { $0 }
        let generation = scene.room?.generation
        var view = scene.view
        let use = Self.frameDraw(frame, seenAt: scene.target, head: view.orientation, generation: generation).use
        // The frame stands still and all else turns to it. A frame turned to the head uncovers the room
        // along its edges, in plain view on a flat screen.
        if case .turned = use, let pose = frame?.renderPose {
            view = VrView(position: pose.position, orientation: pose.orientation)
        }
        let draw = Self.frameDraw(frame, seenAt: scene.target, head: view.orientation, generation: generation)
        var screen = VrRoomScreenDraw(picture: mirror.noScreen, place: VrRoomScreenPlace(for: .origin, last: nil), weight: 0)
        if let at = scene.screen, let (drawn, light) = asked?.picture {
            screen = VrRoomScreenDraw(picture: drawn, place: at.place, weight: at.weight, scale: 1 / hdr.white(light))
        }
        screen.frameScale = 1 / hdr.white(frame?.light ?? .sdr)
        renderer.encode(cb, into: target, view: view, room: scene.room?.centre ?? .zero, frame: draw.frame,
                        card: scene.card, screen: screen, mirror: mirror)
    }

    /// Frame `f` as a refresh seen at `time` draws it, turned to `head`, the head's orientation,
    /// whose tracking generation is `generation`.
    static func frameDraw(_ f: Frame?, seenAt time: CFTimeInterval, head: simd_quatf,
                          generation: UInt64?) -> (frame: VrFrameDraw?, use: VrFrameRule.Use) {
        guard let f else { return (nil, .room) }
        let use = VrFrameRule.use(
            ageS: time - f.arrival, hasRenderPose: f.renderPose != nil,
            frameGeneration: f.generation, poseGeneration: generation)
        switch use {
        case .turned(let w):
            let m = VrReprojection.toFrame(render: f.renderPose!.orientation, now: head)
            return (VrFrameDraw(texture: f.texture, toFrame: m, weight: w, shape: f.shape), use)
        case .held(let w):
            return (VrFrameDraw(texture: f.texture, toFrame: matrix_identity_float3x3, weight: w, shape: f.shape), use)
        case .room:
            return (nil, use)
        }
    }

    /// Asks for a time-constraint policy for the calling thread: a refresh every `period`.
    private static func makeRealtime(period: Double) {
        var tb = mach_timebase_info_data_t()
        mach_timebase_info(&tb)
        let ticks = { (ns: Double) in UInt32(ns * Double(tb.denom) / Double(tb.numer)) }
        var policy = thread_time_constraint_policy_data_t(
            period: ticks(period * 1e9), computation: ticks(computationNs),
            constraint: ticks(constraintNs), preemptible: 1)
        let count = mach_msg_type_number_t(
            MemoryLayout<thread_time_constraint_policy_data_t>.size / MemoryLayout<integer_t>.size)
        _ = withUnsafeMutablePointer(to: &policy) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                thread_policy_set(
                    pthread_mach_thread_np(pthread_self()),
                    thread_policy_flavor_t(THREAD_TIME_CONSTRAINT_POLICY), $0, count)
            }
        }
    }

    /// Weak: a presenter released without `stop` leaves the link thread nothing to call.
    private final class LinkDelegate: NSObject, CAMetalDisplayLinkDelegate, @unchecked Sendable {
        weak var presenter: VrPresenter?
        init(_ presenter: VrPresenter) { self.presenter = presenter }

        func metalDisplayLink(_ link: CAMetalDisplayLink, needsUpdate update: CAMetalDisplayLink.Update) {
            guard let presenter else { return }
            autoreleasepool { presenter.refresh(update) }
        }
    }

    /// Reaches the presenter from the display reconfiguration callback and from Metal's threads.
    /// The presenter's `deinit` and `stop` unregister the callback. Metal's handlers and a block on
    /// the main queue hold this object too, so it can outlive the presenter, which is then nil.
    private final class DisplayWatch: @unchecked Sendable {
        weak var presenter: VrPresenter?

        func shown() {
            DispatchQueue.main.async { MainActor.assumeIsolated { self.presenter?.firstShown() } }
        }

        static let callback: CGDisplayReconfigurationCallBack = { id, flags, info in
            guard let info, flags.contains(.removeFlag) || flags.contains(.disabledFlag) else { return }
            let watch = Unmanaged<DisplayWatch>.fromOpaque(info).takeUnretainedValue()
            DispatchQueue.main.async { MainActor.assumeIsolated { watch.presenter?.displayRemoved(id) } }
        }
    }
}

public enum VrPresenterError: Error, Equatable, CustomStringConvertible {
    case noDisplay, mirrored, noMode(hz: Int)
    case modeRefused(Int32)
    case badRate(Int), startedBefore, displayGone

    public var description: String {
        switch self {
        case .noDisplay: "find psvr2 display: not among the online displays"
        case .mirrored: "use psvr2 display: it is in a mirror set"
        case .noMode(let hz): "pick psvr2 display mode: no 4000x2040 mode at \(hz) hz"
        case .modeRefused(let e): "set psvr2 display mode: refused (CGError \(e))"
        case .badRate(let hz): "start vr presenter: \(hz) hz is neither 90 nor 120"
        case .startedBefore: "start vr presenter: started before"
        case .displayGone: "present on psvr2: its display went away"
        }
    }
}

/// The headset's display: which one it is, and the mode it runs in while presenting.
enum VrDisplay {
    /// The headset's EDID: manufacturer `SNY`, product 0xC207.
    static let vendor: UInt32 = 0x4DD9
    static let model: UInt32 = 0xC207
    static let panelWidth = 4000
    static let panelHeight = 2040
    /// The panel's true rate in each of its modes, by the mode's whole hertz: the whole one over
    /// 1.001, measured on the headset. A stream at the whole rate has one picture in a thousand
    /// too many, a hitch every 8 s at 120 and every 11 s at 90.
    static let milliHz: [Int: UInt32] = [90: 89_910, 120: 119_880]

    /// A display taken for presenting, with the mode to restore; nil when the mode was right.
    struct Taken {
        let id: CGDirectDisplayID
        let restore: CGDisplayMode?
    }

    /// What `pick` needs of one display mode.
    struct ModeFacts: Equatable {
        var pixelWidth: Int
        var pixelHeight: Int
        /// Points across; equal to `pixelWidth` in a mode drawn one pixel a point.
        var width: Int
        var hz: Double
        var current: Bool
    }

    /// The panel's own size at `hz`: the current mode if it is one, else one drawn a pixel a
    /// point, else the first.
    static func pick(_ modes: [ModeFacts], hz: Int) -> Int? {
        let fits = modes.indices.filter {
            modes[$0].pixelWidth == panelWidth && modes[$0].pixelHeight == panelHeight
                && abs(modes[$0].hz - Double(hz)) < 0.5
        }
        return fits.first { modes[$0].current }
            ?? fits.first { modes[$0].width == modes[$0].pixelWidth }
            ?? fits.first
    }

    /// The mode a session starts in, by its whole hertz: 120 where the display offers it, else 90.
    /// Only a host's lower rate moves it, as a change turns the panel black for a moment. `asked` is
    /// `PUNKTFUNK_VR_HZ`, a diagnostic switch to compare the two; it picks an offered mode only.
    static func rate(_ modes: [ModeFacts], asked: String? = nil) -> Int {
        let offered = { (hz: Int) in milliHz[hz] != nil && pick(modes, hz: hz) != nil }
        if let asked {
            if let hz = Int(asked), offered(hz) { return hz }
            presenterLog.warning("PUNKTFUNK_VR_HZ=\(asked) names no rate the headset's display offers")
        }
        return offered(120) ? 120 : 90
    }

    /// `rate` for the headset's display as it is now. Without one it is 90, and `take` refuses.
    static func refreshHz() -> Int {
        rate(find().map { modes(of: $0).facts } ?? [],
             asked: ProcessInfo.processInfo.environment["PUNKTFUNK_VR_HZ"])
    }

    /// The headset's display among the online ones, by its EDID.
    static func find() -> CGDirectDisplayID? {
        var ids = [CGDirectDisplayID](repeating: 0, count: 16)
        var n: UInt32 = 0
        CGGetOnlineDisplayList(UInt32(ids.count), &ids, &n)
        return headset(among: rows(ids.prefix(Int(n))))
    }

    /// A display's number, and the maker and model its EDID names.
    typealias Row = (id: CGDirectDisplayID, maker: UInt32, model: UInt32)

    /// The headset among `displays`; never another display, not even another of its maker's.
    static func headset(among displays: [Row]) -> CGDirectDisplayID? {
        displays.first { $0.maker == vendor && $0.model == model }?.id
    }

    private static func rows(_ ids: ArraySlice<CGDirectDisplayID>) -> [Row] {
        ids.map { ($0, CGDisplayVendorNumber($0), CGDisplayModelNumber($0)) }
    }

    /// Where macOS has the headset's display.
    enum Place: Equatable {
        case nowhere
        /// Connected, but kept off the desktop: macOS 27.3 does this to a display set to show a
        /// window or app, and to one it takes for a TV until the player picks what it shows.
        case offDesktop
        case desktop
    }

    static func place() -> Place {
        if find() != nil { return .desktop }
        // The IO registry lists the display on each DisplayPort link, whatever the desktop
        // shows. `Active` goes with the link. Checked on macOS 27.3.
        let link = IOServiceMatching("IOPortTransportStateDisplayPort") as NSMutableDictionary
        link[kIOPropertyMatchKey] = ["ManufacturerName": "SNY", "ProductID": Int(model), "Active": true]
        let service = IOServiceGetMatchingService(kIOMainPortDefault, link)
        guard service != 0 else { return .nowhere }
        IOObjectRelease(service)
        return .offDesktop
    }

    /// What `askForDesktop` came to.
    enum Asked: Equatable {
        /// macOS took the change. It can still take the display off the desktop again.
        case taken
        case refused
        /// This macOS or this build has no such call.
        case unavailable
    }

    /// Asks macOS to put the headset's display on the desktop, until `takeOffDesktop` or this
    /// process exits.
    static func askForDesktop() -> Asked { order(onto: true) }

    /// Takes the display off the desktop again. Only for a display that `askForDesktop` put there.
    static func takeOffDesktop() { _ = order(onto: false) }

    /// Orders the headset's display onto the desktop or off it, for this process only. Control
    /// Center sends the same: one order for Stop Extending, and for Extended Display a second one
    /// that ends mirroring. The first is private, so it is looked up by name, and the App Store
    /// build leaves this code out.
    private static func order(onto: Bool) -> Asked {
        #if PUNKTFUNK_APP_STORE
        return .unavailable
        #else
        typealias List = @convention(c) (UInt32, UnsafeMutablePointer<UInt32>?, UnsafeMutablePointer<UInt32>) -> Int32
        typealias SetIndependent = @convention(c) (CGDisplayConfigRef, UInt32, Bool) -> Int32
        let way = onto ? "onto" : "off"
        guard let skyLight = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW),
              let list = dlsym(skyLight, "SLSGetDisplayList"),
              let setIndependent = dlsym(skyLight, "SLSConfigureDisplayIndependentOutput")
        else {
            presenterLog.warning("vr display not asked \(way) the desktop: this macOS has no such call")
            return .unavailable
        }
        func refused(_ step: String, _ code: Int32) -> Asked {
            presenterLog.warning("vr display not brought \(way) the desktop: \(step) refused (CGError \(code))")
            return .refused
        }
        // The public list leaves out a display that is off the desktop.
        var ids = [UInt32](repeating: 0, count: 32), n: UInt32 = 0
        let listed = unsafeBitCast(list, to: List.self)(UInt32(ids.count), &ids, &n)
        guard listed == 0 else { return refused("display list", listed) }
        guard (find() == nil) == onto, let id = headset(among: rows(ids.prefix(Int(n)))) else {
            presenterLog.warning("vr display not asked \(way) the desktop: none is \(onto ? "kept off" : "on") it")
            return .refused
        }
        var config: CGDisplayConfigRef?
        let begun = CGBeginDisplayConfiguration(&config)
        guard begun == .success, let config else { return refused("display change", begun.rawValue) }
        var set = unsafeBitCast(setIndependent, to: SetIndependent.self)(config, id, !onto)
        if set == 0, onto { set = CGConfigureDisplayMirrorOfDisplay(config, id, kCGNullDirectDisplay).rawValue }
        guard set == 0 else {
            CGCancelDisplayConfiguration(config)
            return refused("desktop order", set)
        }
        let done = CGCompleteDisplayConfiguration(config, .forAppOnly)
        guard done == .success else { return refused("display change", done.rawValue) }
        presenterLog.info("vr display asked \(way) the desktop")
        return .taken
        #endif
    }

    static func take(refreshHz hz: Int) throws -> Taken {
        guard let id = find() else { throw VrPresenterError.noDisplay }
        guard CGDisplayIsInMirrorSet(id) == 0 else {
            throw VrPresenterError.mirrored
        }
        let (modes, facts, current) = modes(of: id)
        guard let i = pick(facts, hz: hz) else { throw VrPresenterError.noMode(hz: hz) }
        if facts[i].current { return Taken(id: id, restore: nil) }
        try configure(id, modes[i])
        return Taken(id: id, restore: current)
    }

    /// Every mode macOS has for the display, what `pick` needs of each, and the one it runs in.
    private static func modes(
        of id: CGDirectDisplayID
    ) -> (all: [CGDisplayMode], facts: [ModeFacts], current: CGDisplayMode?) {
        let options = [kCGDisplayShowDuplicateLowResolutionModes: true] as CFDictionary
        let all = CGDisplayCopyAllDisplayModes(id, options) as? [CGDisplayMode] ?? []
        let current = CGDisplayCopyDisplayMode(id)
        return (all, all.map {
            ModeFacts(pixelWidth: $0.pixelWidth, pixelHeight: $0.pixelHeight, width: $0.width,
                      hz: $0.refreshRate, current: $0.ioDisplayModeID == current?.ioDisplayModeID)
        }, current)
    }

    static func give(_ taken: Taken) {
        if let mode = taken.restore { try? configure(taken.id, mode) }
    }

    /// Sets the mode the display already runs in. After a start that changed no mode, the display
    /// link is not timed by the headset: it wakes up to 4 ms late and leaves refreshes out. While
    /// the window server is busy, the link follows the clock of a 240 Hz main display. This call
    /// cured the link once a picture of ours had been shown, and did nothing before our first
    /// window. What it needs exactly is not known. All of this is measured, on macOS 27.3.
    static func renew(_ id: CGDirectDisplayID) throws {
        guard let mode = CGDisplayCopyDisplayMode(id) else { throw VrPresenterError.noDisplay }
        try configure(id, mode)
    }

    /// The display's frame in AppKit's coordinates, from CoreGraphics, which knows a new mode's
    /// size at once.
    static func frame(of id: CGDirectDisplayID) -> NSRect {
        let b = CGDisplayBounds(id), main = CGDisplayBounds(CGMainDisplayID())
        return NSRect(x: b.minX, y: main.height - b.maxY, width: b.width, height: b.height)
    }

    /// For this process only: the system puts the mode back when it exits.
    private static func configure(_ id: CGDirectDisplayID, _ mode: CGDisplayMode) throws {
        var config: CGDisplayConfigRef?
        guard CGBeginDisplayConfiguration(&config) == .success, let config else {
            throw VrPresenterError.modeRefused(CGError.failure.rawValue)
        }
        let set = CGConfigureDisplayWithDisplayMode(config, id, mode, nil)
        guard set == .success else {
            CGCancelDisplayConfiguration(config)
            throw VrPresenterError.modeRefused(set.rawValue)
        }
        let done = CGCompleteDisplayConfiguration(config, .forAppOnly)
        guard done == .success else { throw VrPresenterError.modeRefused(done.rawValue) }
    }
}

/// What the presenter counted since `start`. A gap of n refreshes between two presents missed
/// n - 1, measured from the drawables' presented times.
public struct VrPresentStats: Sendable, Equatable {
    /// Display link callbacks, and those over 1.5 refreshes after the one before.
    public var refreshes = 0
    public var lateCallbacks = 0
    /// Drawables shown on the panel, and drawables the system never showed.
    public var presented = 0
    public var dropped = 0
    public var missedRefreshes = 0
    /// Refreshes drawn with the last pose because the tracker had none.
    public var noPose = 0
    /// Frames handed to `submit`, and refreshes by what they showed over the waiting room.
    public var frames = 0
    public var turned = 0
    public var held = 0
    public var roomOnly = 0
    /// The pose's age past its pose report, at the moment it was predicted for.
    public var poseAgeMs = VrSpread()
    /// From the refresh's start to the moment its pose was predicted for.
    public var predictionMs = VrSpread()
    /// From the link's target time to the moment the drawable was shown.
    public var presentLagMs = VrSpread()
    public var cpuMs = VrSpread()
    public var gpuMs = VrSpread()
    /// Seconds from the first present to each gap that missed refreshes; the first 4096.
    public var missedAt: [Double] = []
    /// How long the room screen has waited for its next picture, or for its first since it stopped
    /// being hidden; nil while it is hidden.
    public var roomScreenWaitS: Double?
    /// The room screen's picture is late: the caller says so on the card. The screen never tells by
    /// itself.
    public var roomScreenIsStale: Bool { (roomScreenWaitS ?? 0) > VrRoomScreen.staleS }
}

/// A distribution's count, least, median and most. The median is good to 0.05 ms.
public struct VrSpread: Sendable, Equatable {
    public var count = 0
    public var min = 0.0
    public var median = 0.0
    public var max = 0.0

    func scaled(by k: Double) -> VrSpread {
        VrSpread(count: count, min: min * k, median: median * k, max: max * k)
    }

    /// "count least/median/most", for a log line.
    var logged: String { "\(count) " + [min, median, max].map { String(format: "%.2f", $0) }.joined(separator: "/") }
}

/// One line a refresh, for the hardware test, in storage allocated once.
final class VrTrace {
    struct Row: Equatable {
        /// The callback's time, the link's own deadline for it, and the time its picture is due.
        var at: CFTimeInterval
        var deadline: CFTimeInterval
        var target: CFTimeInterval
        /// When the picture was on the panel; 0 if it never was.
        var shown: CFTimeInterval = 0
    }

    private let rows: UnsafeMutableBufferPointer<Row>
    fileprivate(set) var count = 0

    init(capacity: Int) {
        rows = .allocate(capacity: capacity)
        rows.initialize(repeating: Row(at: 0, deadline: 0, target: 0))
    }

    deinit { rows.deallocate() }

    /// The new row's index; past the end it is dropped.
    func add(_ row: Row) -> Int {
        if count < rows.count { rows[count] = row }
        count += 1
        return count - 1
    }

    func shown(_ row: Int, at time: CFTimeInterval) {
        if row < rows.count { rows[row].shown = time }
    }

    /// `VrTally.traced` reads it under the lock its writers hold.
    var all: [Row] { Array(rows.prefix(count)) }
}

/// The presenter's counters, written from the link thread and Metal's callback threads. Its
/// storage is allocated once, so a write never allocates.
final class VrTally: @unchecked Sendable {
    private let lock = OSAllocatedUnfairLock()
    private var s = VrPresentStats()
    private var period: CFTimeInterval = 1.0 / 90
    private var lastCallback: CFTimeInterval = 0
    private var firstPresent: CFTimeInterval = 0
    private var lastPresent: CFTimeInterval = 0
    /// The last few drawables' target times, by drawable id.
    private var targets = [(id: Int, target: CFTimeInterval, row: Int)](repeating: (-1, 0, 0), count: 8)
    private var nextTarget = 0
    private let misses = UnsafeMutableBufferPointer<Double>.allocate(capacity: 4096)
    private var missCount = 0
    /// Every refresh, for the hardware test. Set before `start`.
    var trace: VrTrace?
    private let poseAge = Histogram(), prediction = Histogram(), presentLag = Histogram()
    private let cpu = Histogram(), gpuTime = Histogram()

    deinit { misses.deallocate() }

    func reset(period: CFTimeInterval) {
        lock.withLockUnchecked {
            s = VrPresentStats()
            self.period = period
            lastCallback = 0
            firstPresent = 0
            lastPresent = 0
            missCount = 0
            targets = targets.map { _ in (-1, 0, 0) }
            trace?.count = 0
            [poseAge, prediction, presentLag, cpu, gpuTime].forEach { $0.reset() }
        }
    }

    func refreshed(at now: CFTimeInterval, deadline: CFTimeInterval = 0, target: CFTimeInterval, drawable: Int,
                   use: VrFrameRule.Use = .room, poseAgeMs: Double?, predictionMs: Double, cpuMs: Double) {
        lock.withLockUnchecked {
            s.refreshes += 1
            switch use {
            case .turned: s.turned += 1
            case .held: s.held += 1
            case .room: s.roomOnly += 1
            }
            if lastCallback > 0, now - lastCallback > period * 1.5 { s.lateCallbacks += 1 }
            lastCallback = now
            let row = trace?.add(.init(at: now, deadline: deadline, target: target)) ?? 0
            targets[nextTarget] = (drawable, target, row)
            nextTarget = (nextTarget + 1) % targets.count
            if let poseAgeMs { poseAge.add(poseAgeMs) } else { s.noPose += 1 }
            prediction.add(predictionMs)
            cpu.add(cpuMs)
        }
    }

    /// True for the first drawable shown since `reset`. A drawable that is not among the last
    /// eight refreshed since then is not counted: a handler can come after the next start.
    @discardableResult
    func presented(_ drawable: Int, at time: CFTimeInterval) -> Bool {
        lock.withLockUnchecked {
            guard let t = targets.first(where: { $0.id == drawable }) else { return false }
            guard time > 0 else {
                s.dropped += 1
                return false
            }
            s.presented += 1
            presentLag.add((time - t.target) * 1000)
            trace?.shown(t.row, at: time)
            if lastPresent > 0 {
                let missed = Int(((time - lastPresent) / period).rounded()) - 1
                if missed > 0 {
                    s.missedRefreshes += missed
                    if missCount < misses.count {
                        misses[missCount] = time - firstPresent
                        missCount += 1
                    }
                }
            } else {
                firstPresent = time
            }
            lastPresent = time
            return s.presented == 1
        }
    }

    /// The refreshes traced so far. Metal's handlers may still write after `stop`.
    func traced() -> [VrTrace.Row] { lock.withLockUnchecked { trace?.all ?? [] } }

    func submitted() { lock.withLockUnchecked { s.frames += 1 } }

    func gpu(ms: Double) { lock.withLockUnchecked { gpuTime.add(ms) } }

    /// Copies the counters under the lock and summarises them outside it, so a reader never holds
    /// up a refresh.
    func snapshot() -> VrPresentStats {
        let copies = [poseAge, prediction, presentLag, cpu, gpuTime].map { _ in Histogram() }
        var missed = [Double](repeating: 0, count: misses.count), n = 0
        var out = lock.withLockUnchecked { () -> VrPresentStats in
            for (copy, h) in zip(copies, [poseAge, prediction, presentLag, cpu, gpuTime]) { copy.copy(h) }
            missed.withUnsafeMutableBufferPointer { _ = $0.update(fromContentsOf: misses) }
            n = missCount
            return s
        }
        out.missedAt = Array(missed.prefix(n))
        out.poseAgeMs = copies[0].spread
        out.predictionMs = copies[1].spread
        out.presentLagMs = copies[2].spread
        out.cpuMs = copies[3].spread
        out.gpuMs = copies[4].spread
        return out
    }

    /// Bins of 0.05 ms from -10 to 100 ms; the ends take what lies past them.
    final class Histogram {
        static let low = -10.0, width = 0.05
        private let bins = UnsafeMutableBufferPointer<UInt32>.allocate(capacity: 2200)
        private var count = 0, least = Double.infinity, most = -Double.infinity

        init() { reset() }
        deinit { bins.deallocate() }

        func reset() {
            bins.initialize(repeating: 0)
            (count, least, most) = (0, .infinity, -.infinity)
        }

        func copy(_ other: Histogram) {
            _ = bins.update(fromContentsOf: other.bins)
            (count, least, most) = (other.count, other.least, other.most)
        }

        func add(_ ms: Double) {
            guard ms.isFinite else { return }
            let i = Int(((ms - Self.low) / Self.width).rounded(.down))
            bins[min(max(i, 0), bins.count - 1)] += 1
            count += 1
            least = Swift.min(least, ms)
            most = Swift.max(most, ms)
        }

        var spread: VrSpread {
            guard count > 0 else { return VrSpread() }
            var seen = 0, median = 0.0
            for i in 0..<bins.count {
                seen += Int(bins[i])
                if seen * 2 >= count {
                    median = Self.low + (Double(i) + 0.5) * Self.width
                    break
                }
            }
            return VrSpread(count: count, min: least, median: Swift.min(Swift.max(median, least), most), max: most)
        }
    }
}
#endif
