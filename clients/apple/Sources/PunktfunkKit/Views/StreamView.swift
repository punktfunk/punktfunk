// The macOS stream view: SwiftUI hosts an NSView that SessionPresenter draws the punktfunk/1
// stream into (stage-2 Metal, with the AVSampleBufferDisplayLayer as its fallback).
//
// The view also owns the input-capture state machine (Moonlight-style): capture is a
// deliberate, reversible state — engaged when the stream starts and when the user clicks
// into the video, released by ⌃⌥⇧Q (the cross-client Ctrl+Alt+Shift+Q), ⌘⎋, or focus
// loss, and NEVER engaged by mere app activation (the click that activates the window may
// be a title-bar drag or a resize — warping the cursor there is exactly the intrusiveness
// this design removes). While released, nothing is forwarded to the host and the local
// cursor is free. Captured in the capture model toward a touchpad host, the trackpad's fingers
// also reach the host's touchpad as contacts (TouchpadContacts.swift). Captured in either model
// toward a host that takes touch, a touchscreen's fingers are contacts there (HostFingers.swift).
//
// StreamViewIOS.swift is the twin for the touch platforms, a UIViewControllerRepresentable.

#if os(macOS)
import AppKit
import AVFoundation
import PunktfunkCore
import PunktfunkShared
import SwiftUI
import os

/// Same diagnostic switch as InputCapture: PUNKTFUNK_INPUT_DEBUG=1 logs when the macOS
/// NSEvent mouse monitor (relative motion + buttons) is installed/removed, so the user can
/// confirm the motion path is actually live for a session.
private let streamInputLog = ClientLog(category: "input")
private let streamInputDebug =
    ProcessInfo.processInfo.environment["PUNKTFUNK_INPUT_DEBUG"] == "1"

/// Hides the LOCAL cursor while captured. The host renders its own cursor, and the local
/// one both diverges from it (the host applies acceleration/clamping to our deltas) and
/// can wander out of the window — a click there would focus another app. So while captured
/// we do what Moonlight does: warp the cursor into the view, freeze it
/// (`CGAssociateMouseAndMouseCursorPosition(false)` — under which NSEvent mouseMoved/
/// dragged deltas become the relative motion StreamLayerView forwards), and hide it.
/// hide/unhide and associate are balanced via `captured`.
///
/// In the DESKTOP mouse model (absolute pointer, remote-desktop-sweep M1) this is a no-op:
/// the pointer stays free (entering and leaving the stream at will) and StreamLayerView
/// forwards ABSOLUTE positions instead; the local cursor is hidden only while over the view
/// (cursor rects). `disassociate` selects between the two; `release()` only undoes what
/// `capture` actually did.
private final class CursorCapture {
    private var captured = false
    /// Whether the engaged capture actually disassociated+hid (false in cursor-visible mode),
    /// so `release()` only restores when it must.
    private var disassociated = false

    /// Returns whether capture actually engaged. It can fail mid app-activation — the click
    /// that reactivates the app delivers `mouseDown` before the app is frontmost, and
    /// `CGAssociateMouseAndMouseCursorPosition` is refused then — so the caller must stay
    /// released and let the NEXT click retry, never latching a half-captured state. With
    /// `disassociate: false` (cursor-visible mode) it always engages — there is no grab to
    /// be refused, the cursor stays free and visible.
    func capture(in view: NSView, disassociate: Bool) -> Bool {
        guard !captured, view.window != nil, view.bounds.width > 0 else { return false }
        if disassociate {
            // Park the cursor mid-view so a click can't land in (and activate) another app.
            park(in: view)
            guard CGAssociateMouseAndMouseCursorPosition(0) == .success else { return false }
            NSCursor.hide()
            hideAgain()
        }
        captured = true
        disassociated = disassociate
        return true
    }

    /// Hides the cursor once more after a warp. A warp off the Dock hands the cursor to this app
    /// about 30 ms later, and macOS 27.3 can drop the hide on the way. A frozen cursor then stays
    /// on screen until the release. The `unhide` keeps the count at one for `release()`.
    private func hideAgain() {
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { [weak self] in
            guard self?.disassociated == true else { return }
            NSCursor.unhide()
            NSCursor.hide()
        }
    }

    /// The view moved under a frozen cursor (a resize, leaving fullscreen): park it mid-view
    /// again, or the next click lands on whatever window is under the old spot. Only on a
    /// real move: every warp suppresses local mouse events for a moment.
    func repark(in view: NSView) {
        guard disassociated, let window = view.window else { return }
        if window.convertToScreen(view.convert(view.bounds, to: nil)) != parkedRect {
            park(in: view)
            hideAgain()
        }
    }

    /// The view's screen rect at the last park.
    private var parkedRect: NSRect?

    private func park(in view: NSView) {
        guard let window = view.window, view.bounds.width > 0 else { return }
        let rectOnScreen = window.convertToScreen(view.convert(view.bounds, to: nil))
        let primaryHeight = NSScreen.screens.first?.frame.height ?? 0
        CGWarpMouseCursorPosition(
            CGPoint(x: rectOnScreen.midX, y: primaryHeight - rectOnScreen.midY))
        parkedRect = rectOnScreen
    }

    func release() {
        guard captured else { return }
        if disassociated {
            CGAssociateMouseAndMouseCursorPosition(1)
            NSCursor.unhide()
        }
        captured = false
        disassociated = false
    }
}

public struct StreamView: NSViewRepresentable {
    private let connection: PunktfunkConnection
    private let captureEnabled: Bool
    private let onCaptureChange: ((Bool) -> Void)?
    private let onShortcut: ((Shortcuts.Action, Shortcuts.Phase) -> Void)?
    private let onFrame: (@Sendable (AccessUnit) -> Void)?
    private let onSessionEnd: (@Sendable () -> Void)?
    private let onResizeTarget: ResizeTarget?
    private let onDecodedSize: (@Sendable (Int, Int) -> Void)?
    private let endToEndMeter: LatencyMeter?
    private var keyboardHere = true
    private var split = false

    /// `onShortcut` (main thread) is a keyboard shortcut that fired, in either capture state.
    /// `onFrame`/`onSessionEnd` fire on the pump thread — hop to the main actor for UI.
    /// `captureEnabled: false` disables input capture entirely while UI (e.g. a trust
    /// prompt) is layered over the stream; flipping it to true auto-engages capture
    /// once. `onCaptureChange` (main thread) reports engage/release — drive the HUD's
    /// "click to capture" / "⌃⌥⇧Q releases" hint with it.
    /// `endToEndMeter` records capture→on-glass for the A/V sync loop.
    public init(
        connection: PunktfunkConnection,
        captureEnabled: Bool = true,
        onCaptureChange: ((Bool) -> Void)? = nil,
        onShortcut: ((Shortcuts.Action, Shortcuts.Phase) -> Void)? = nil,
        // Call-site parity with the touch platforms: macOS has no twist (⌃⌥⇧O opens the ring),
        // so the parameter is accepted and unused.
        onDial: ((DialEvent) -> Void)? = nil,
        onFrame: (@Sendable (AccessUnit) -> Void)? = nil,
        onSessionEnd: (@Sendable () -> Void)? = nil,
        onResizeTarget: ResizeTarget? = nil,
        onDecodedSize: (@Sendable (Int, Int) -> Void)? = nil,
        endToEndMeter: LatencyMeter? = nil
    ) {
        self.connection = connection
        self.captureEnabled = captureEnabled
        self.onCaptureChange = onCaptureChange
        self.onShortcut = onShortcut
        self.onFrame = onFrame
        self.onSessionEnd = onSessionEnd
        self.onResizeTarget = onResizeTarget
        self.onDecodedSize = onDecodedSize
        self.endToEndMeter = endToEndMeter
    }

    /// This stream's side of a split window (CONTEXT.md, *Side*): whether it has the window's
    /// keyboard, and whether the window shows more than this side. One side has, and is not split.
    public func side(keyboard: Bool, split: Bool) -> StreamView {
        var view = self
        (view.keyboardHere, view.split) = (keyboard, split)
        return view
    }

    public func makeNSView(context: Context) -> StreamLayerView {
        let view = StreamLayerView()
        view.keyboardHere = keyboardHere
        view.split = split
        view.onCaptureChange = onCaptureChange
        view.onShortcut = onShortcut
        view.captureEnabled = captureEnabled
        view.endToEndMeter = endToEndMeter
        view.onResizeTarget = onResizeTarget
        view.onDecodedSize = onDecodedSize
        view.start(connection: connection, onFrame: onFrame, onSessionEnd: onSessionEnd)
        return view
    }

    public func updateNSView(_ view: StreamLayerView, context: Context) {
        view.keyboardHere = keyboardHere
        view.split = split
        view.onCaptureChange = onCaptureChange
        view.onShortcut = onShortcut
        view.captureEnabled = captureEnabled
        view.endToEndMeter = endToEndMeter
        view.onResizeTarget = onResizeTarget
        view.onDecodedSize = onDecodedSize
        // SwiftUI reuses the NSView across state changes — repoint the pump only when the
        // connection identity actually changed.
        if view.connection !== connection {
            view.start(connection: connection, onFrame: onFrame, onSessionEnd: onSessionEnd)
        }
    }

    public static func dismantleNSView(_ view: StreamLayerView, coordinator: ()) {
        view.stop()
    }
}

/// A screen as a session's mode follows it: its display, its panel and top rate, and its
/// Native. The panel tells two screens apart, since a shown or hidden menu bar moves Native.
private struct FollowedScreen {
    let display: CGDirectDisplayID?
    let panel: (width: Int, height: Int, hz: Int)
    let native: (width: Int, height: Int, hz: Int)

    @MainActor
    init(_ screen: NSScreen) {
        display = screen.displayID
        let size = screen.panelPixelSize
        panel = (size.width, size.height, screen.maximumFramesPerSecond)
        native = NativeDisplay.mode(on: screen)
    }
}

public final class StreamLayerView: NSView {
    /// Capture alone, for a stream shown elsewhere: no picture, always the capture mouse model, and
    /// clicks reach what lies below while released. Capture starts disabled, comes back in a window
    /// as in fullscreen, and a next connection has it only if the last one had.
    private let inputOnly: Bool
    private let displayLayer = AVSampleBufferDisplayLayer()
    /// Capture→on-glass for the A/V sync loop while the stage-2 presenter runs. Read at start().
    var endToEndMeter: LatencyMeter?
    /// The shared presenter stack: stage-2 (CAMetalLayer sublayer + display link) with the
    /// stage-1 StreamPump → displayLayer path as the Metal-unavailable fallback (or
    /// `PUNKTFUNK_PRESENTER=stage1`).
    private let presenter = SessionPresenter()
    public private(set) var connection: PunktfunkConnection?
    /// The session's further screens, while its connection shows them.
    private var screenWindows: ScreenWindows?
    /// Match-window resize follower — non-nil while a session is active; it acts only while the
    /// `matchWindow` setting is on (`SettingDefault.matchWindow`). Fed the view's physical-pixel
    /// size on every relayout so the host mode tracks the window (1:1, no presenter resample).
    private var matchFollower: MatchWindowFollower?
    /// A size this side asked because the window split or became whole again is on its way:
    /// until a frame at it arrives, or the indicator's timeout, the picture shows whole (`fit`).
    private var contain = ResizeIndicator()
    private var containTimeout: DispatchWorkItem?
    /// Last decoded frame size fed into the presenter's aspect-fit. A new-mode IDR after a resize
    /// re-fits the metal sublayer to the REAL content aspect here — `layout()` only re-runs on a
    /// bounds change and a resize-END has none, so without this the layer keeps its pre-resize aspect
    /// and the shader stretches the new frame into it (black bars + squish). Main-thread only.
    private var lastDecodedContentSize: CGSize?
    /// The screen, its parameters or the backing scale changed since the screen's values were
    /// read. Main-thread only.
    private var screenValuesStale = true
    /// The view's screen in panel pixels per point (`NSScreen.panelScale`). Main-thread only.
    private var panelScale: Double = 1
    /// The screen the session's mode was last taken from, when its display was first seen gone
    /// (`systemUptime`), and the ask a screen change queued. Main-thread only.
    private var followed: FollowedScreen?
    private var screenLostAt: TimeInterval?
    private var screenModeWork: DispatchWorkItem?
    /// Whether the window is fullscreen, as last told to the presenter. Main-thread only.
    private var directPossible: Bool?
    private let cursorCapture = CursorCapture()
    private var inputCapture: InputCapture?
    private var appObservers: [NSObjectProtocol] = []
    private var windowObservers: [NSObjectProtocol] = []
    /// Local NSEvent monitor carrying relative mouse MOTION + BUTTONS to the host while
    /// captured (GCMouse can stay silent on macOS — see InputCapture).
    /// Installed on engage, removed on release; nil while not captured.
    private var mouseEventMonitor: Any?
    /// The window's `acceptsMouseMovedEvents` value before client-side-cursor capture raised
    /// it (nil = not raised by us); restored on release so we leave the window as we found it.
    private var savedAcceptsMouseMoved: Bool?

    /// Whether input capture is currently engaged (cursor hidden+frozen, mouse/keyboard
    /// forwarded). Main-thread only.
    public private(set) var captured = false
    /// The ring released a captured mouse (see the `.punktfunkRingOpen` observer) and owes it back
    /// when the ring closes. False whenever capture was already released before it opened.
    private var ringHeldCapture = false
    /// The quick-action ring is up, however it opened. A return never grabs the pointer under it.
    private var ringOpen = false

    /// The player's mouse model and whether Game Mode holds the capture one: the `mouseMode`
    /// setting at session start, then ⌃⌥⇧M and each compositor the stream moves to. Main-thread
    /// only.
    private var mouseModel = MouseModel(choice: .capture, on: .auto)
    /// `mouseModel`'s effective model as the view runs it (`setDesktopMouse`). True: the pointer
    /// is never disassociated, so it enters and leaves the stream freely, the mouse monitor
    /// forwards ABSOLUTE positions through the letterbox, and the local cursor is hidden only
    /// while over this view (cursor rects). False: the captured, disassociated, relative path.
    /// Main-thread only.
    private(set) var desktopMouse = false
    /// Wire buttons whose press reached the host; only their releases follow. Main-thread only.
    private var pressedButtons = Set<UInt32>()
    /// Drags files out of the host onto the Mac, in the desktop mouse model. Main-thread only.
    private var dragOut: DragOutSource?
    /// The view's touch types before the trackpad's fingers became the host touchpad's contacts
    /// (captured, capture model, touchpad host); nil while they are not. Main-thread only.
    private var touchTypesBeforeContacts: NSTouch.TouchTypeMask?
    /// A wire id per finger down (`NSTouch.identity`), the last id given, the pad in tenths of a
    /// millimetre, and what the trackpad sends beside its contacts. Main-thread only.
    private var trackpadIDs: [NSObject: UInt64] = [:]
    private var lastTrackpadID: UInt64 = 0
    private var trackpadDmm: (width: UInt16, height: UInt16) = (0, 0)
    private var trackpadGate = TrackpadContactGate()
    /// The touchscreen's fingers on this session's pictures, and the window whose gestures of
    /// three and more fingers the host gets meanwhile. Main-thread only.
    private var fingers = HostFingers()
    private weak var fingerWindow: NSWindow?
    /// The host's forwarded pointer, on while the host offers `HOST_CAP_CURSOR` (only a session
    /// that advertised the client cap gets it). Main-thread only.
    private var cursorChannel = CursorChannel<HostCursorShape>()
    /// The connection the cursor pump runs on. The pump lives until that connection closes, so
    /// one that is set starts no second pump. Main-thread only.
    private weak var cursorPumped: PunktfunkConnection?
    /// The compositor `followCaps` last saw. Main-thread only.
    private var seenCompositor = PunktfunkConnection.Compositor.auto
    /// A forwarded host cursor shape, cached RAW (not as a finished `NSCursor`) so the pointer can be
    /// (re)built at the CURRENT video-fit scale — see `scaledCursor`. The host forwards the bitmap in
    /// host FRAMEBUFFER pixels, whose size tracks the host's display scaling (32 px at 100%, 96 px at
    /// 300% DPI); scaling by the video fit keeps the pointer sized to the streamed desktop at any host
    /// scaling instead of ballooning on a high-DPI host.
    private struct HostCursorShape {
        let cg: CGImage
        let width: Int
        let height: Int
        let hotX: Int
        let hotY: Int
    }
    /// One-shot auto-engage request (stream start, trust confirmed) — attempted as soon
    /// as the view is in a window with real bounds, then dropped, so it can never fire
    /// surprisingly later (e.g. on a resize).
    private var pendingAutoCapture = false
    /// The window lost focus or its Space while captured, or was away when `captureEnabled` came
    /// on, and takes capture when it is in front again. A manual release, a click into the video
    /// and a windowed return clear it.
    private var captureOwedOnReturn = false
    private var returnCaptureWork: DispatchWorkItem?
    private var returnCaptureDeadline: TimeInterval = 0
    private var spaceObserver: NSObjectProtocol?

    /// Reports engage/release on the main thread.
    public var onCaptureChange: ((Bool) -> Void)?

    /// A keyboard shortcut fired; the session runs it. Main thread.
    public var onShortcut: ((Shortcuts.Action, Shortcuts.Phase) -> Void)?

    /// Resize overlay signals: `onResizeTarget`
    /// (main thread, via the follower) fires the instant the window starts steering toward a new
    /// size; `onDecodedSize` (PUMP thread) fires when a new-mode IDR's dims land. The owner drives
    /// the blur+spinner from these — set before `start()`.
    public var onResizeTarget: ResizeTarget?
    public var onDecodedSize: (@Sendable (Int, Int) -> Void)?

    /// This view's side has its window's keyboard: only then it captures, runs the keyboard's
    /// shortcuts and answers Release Mouse. Losing it releases what is held. A window with one
    /// side always has it. Main-thread only.
    public var keyboardHere = true {
        didSet {
            guard keyboardHere != oldValue else { return }
            if keyboardHere {
                attemptPendingCapture()
            } else {
                dropReturnCapture()
                releaseCapture()
            }
        }
    }

    /// The window shows more than this view's side, which then asks for its own size.
    public var split = false {
        didSet {
            guard split != oldValue else { return }
            matchFollower?.split = split
            layoutPresenter()
        }
    }

    /// Main-thread only. False = input capture disabled outright (UI layered over the
    /// stream); flipping to true auto-engages once, on return if the window is not in front.
    public var captureEnabled = true {
        didSet {
            guard captureEnabled != oldValue else { return }
            if captureEnabled { captureOnceInFront() } else { releaseCapture() }
        }
    }

    public override convenience init(frame: NSRect) { self.init(frame: frame, inputOnly: false) }

    init(frame: NSRect = .zero, inputOnly: Bool) {
        self.inputOnly = inputOnly
        super.init(frame: frame)
        captureEnabled = !inputOnly
        if !inputOnly {
            displayLayer.videoGravity = .resizeAspect
            layer = displayLayer // layer-hosting: assign before wantsLayer
            wantsLayer = true
            addGestureRecognizer(fingerRecognizer { [weak self] inView in
                self?.hostPoint(at: inView).map { (0, $0.x, $0.y, $0.w, $0.h) }
            })
        }
        // Focus loss releases capture. A fullscreen window takes it back on return
        // (`resumeCaptureOnReturn`), and so does an input-only view. A windowed one waits for a
        // click into the video or ⌘⎋: the click that activates it may be a title-bar drag or a resize.
        appObservers.append(NotificationCenter.default.addObserver(
            forName: NSApplication.didResignActiveNotification, object: nil, queue: .main
        ) { [weak self] _ in
            self?.logReturn("app resigned active")
            self?.releaseCaptureForFocusLoss()
        })
        // A Space switch can leave the app active and the window key. Leaving the window's
        // Space releases capture like focus loss does, and arriving back on it is a return.
        spaceObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.activeSpaceDidChangeNotification, object: nil, queue: .main
        ) { [weak self] _ in
            guard let self, let window = self.window else { return }
            self.logReturn("space changed")
            if window.isOnActiveSpace {
                self.resumeCaptureOnReturn()
            } else {
                self.releaseCaptureForFocusLoss()
            }
        }
        // The Stream menu's Release Mouse posts this, and so does the session once the grants
        // lose both pointer and keyboard (`AccessWarning.releasesCapture`). With no object only
        // the key window's keyboard side acts, the ownership rule of the ⌘⎋ toggle. A split
        // window names the connection whose side lost the keyboard.
        appObservers.append(NotificationCenter.default.addObserver(
            forName: .punktfunkReleaseCapture, object: nil, queue: .main
        ) { [weak self] note in
            guard let self else { return }
            if let named = note.object {
                guard named as AnyObject === self.connection else { return }
            } else {
                guard self.window?.isKeyWindow == true, self.keyboardHere else { return }
            }
            self.dropReturnCapture()
            self.releaseCapture()
        })
        // The quick actions only this view runs, from the dial or a shortcut, for its session.
        appObservers.append(NotificationCenter.default.addObserver(
            forName: .punktfunkStreamSlot, object: nil, queue: .main
        ) { [weak self] note in
            guard let self, let conn = self.connection, note.object as AnyObject === conn else { return }
            switch note.userInfo?["slot"] as? String {
            case SlotId.releaseInput.id:
                self.dropReturnCapture()
                // With the ring up, input is already released: it stays so when the ring closes.
                if self.ringHeldCapture {
                    self.ringHeldCapture = false
                } else if self.captured {
                    self.releaseCapture()
                } else {
                    self.engageCapture(fromClick: false)
                }
            case SlotId.mouseMode.id: self.toggleMouseMode()
            case SlotId.minimize.id: self.window?.miniaturize(nil)
            default: break
            }
        })
        // The session's scroll inversion changed, and with it whether core takes trackpad contacts.
        appObservers.append(NotificationCenter.default.addObserver(
            forName: .punktfunkTouchpadChanged, object: nil, queue: .main
        ) { [weak self] note in
            guard let self, self.captured, let conn = self.connection,
                  note.object as AnyObject === conn else { return }
            self.setTrackpadContacts(TrackpadContactGate.engages(
                hostPresentsTouchpad: conn.hostPresentsTouchpad, desktopMouse: self.desktopMouse))
        })
        // The host changed what the session may do, as when the box switched between Game Mode
        // and a desktop.
        appObservers.append(NotificationCenter.default.addObserver(
            forName: .punktfunkCapsChanged, object: nil, queue: .main
        ) { [weak self] note in
            guard let self, let conn = self.connection, note.object as AnyObject === conn else { return }
            self.followCaps(conn)
        })
        // The quick-action ring is SwiftUI ABOVE this layer, so a grabbed pointer can never click
        // one of its buttons — release for as long as it is up, and take capture back when it
        // closes. Without the second half a glance at the ring would cost the game its pointer
        // lock and a click to get it back, which is the cost the ring exists to avoid.
        appObservers.append(NotificationCenter.default.addObserver(
            forName: .punktfunkRingOpen, object: nil, queue: .main
        ) { [weak self] note in
            // A ring names its side's connection: another side's ring leaves this pointer alone.
            guard let self, note.object == nil || note.object as AnyObject === self.connection
            else { return }
            let open = note.userInfo?["open"] as? Bool == true
            self.ringOpen = open
            guard self.window?.isKeyWindow == true else { return }
            if open {
                guard self.captured else { return }
                self.ringHeldCapture = true
                self.releaseCapture()
            } else if self.ringHeldCapture {
                self.ringHeldCapture = false
                // Guarded inside: a ring closed BY "End stream" has no session to capture for,
                // and engageCapture's own `connection != nil` gate declines it.
                self.engageCapture(fromClick: false)
            }
        }
        )
    }

    public required init?(coder: NSCoder) { fatalError("not used") }

    public override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        windowObservers.forEach(NotificationCenter.default.removeObserver(_:))
        windowObservers.removeAll()
        screenValuesStale = true
        guard let window else {
            dropReturnCapture()
            releaseCapture()
            return
        }
        // ⌘-key-equivalents stay live while captured, so Settings (⌘,), a new window
        // (⌘N), or Minimize (⌘M) can take key status without the APP resigning active —
        // capture must release then too, or the new window inherits a hidden, frozen
        // cursor and its local typing is double-delivered to the host.
        for name in [NSWindow.didResignKeyNotification, NSWindow.didMiniaturizeNotification] {
            windowObservers.append(NotificationCenter.default.addObserver(
                forName: name, object: window, queue: .main
            ) { [weak self] _ in
                self?.releaseCaptureForFocusLoss()
            })
        }
        // Becoming key RETRIES a still-pending session-start auto-capture — the case where a
        // session began (reconnect) while this window wasn't key yet, so engageCapture(fromClick:
        // false) was refused by its key-window guard. It is a no-op once capture engaged.
        // A fullscreen window that lost focus also takes capture back here.
        windowObservers.append(NotificationCenter.default.addObserver(
            forName: NSWindow.didBecomeKeyNotification, object: window, queue: .main
        ) { [weak self] _ in
            self?.logReturn("window became key")
            self?.attemptPendingCapture()
            self?.resumeCaptureOnReturn()
        })
        // A move between screens can change the link's refresh range: re-layout re-applies the
        // stream-rate hint to the display link, and a Native session takes the new screen's mode.
        windowObservers.append(NotificationCenter.default.addObserver(
            forName: NSWindow.didChangeScreenNotification, object: window, queue: .main
        ) { [weak self] _ in
            self?.screenValuesStale = true
            self?.layoutPresenter()
            MainActor.assumeIsolated { self?.presenter.screenChanged() }
            self?.noteScreen()
        })
        // The same screen with a new mode, or a housing that came or went with it.
        windowObservers.append(NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil,
            queue: .main
        ) { [weak self] _ in
            self?.screenValuesStale = true
            self?.layoutPresenter()
            self?.noteScreen()
        })
        // Another Space, a window on top, the display asleep: the picture is not showing.
        windowObservers.append(NotificationCenter.default.addObserver(
            forName: NSWindow.didChangeOcclusionStateNotification, object: window, queue: .main
        ) { [weak self] _ in
            self?.pushWindowVisible()
        })
        // The app hears it is losing focus before a switch to another Space starts, and that
        // the window is covered only after it ended. A synced present issued in between
        // waits a second for a display that no longer shows it.
        windowObservers.append(NotificationCenter.default.addObserver(
            forName: NSApplication.willResignActiveNotification, object: nil, queue: .main
        ) { [weak self] _ in
            self?.pushWindowVisible(appActive: false)
        })
        windowObservers.append(NotificationCenter.default.addObserver(
            forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main
        ) { [weak self] _ in
            self?.pushWindowVisible(appActive: true)
            self?.logReturn("app became active")
            self?.resumeCaptureOnReturn()
        })
        pushWindowVisible()
        attemptPendingCapture()
    }

    public override func layout() {
        super.layout()
        attemptPendingCapture() // bounds become real here on first presentation
        layoutPresenter() // keep the stage-2 sublayer aspect-fit to the view
        cursorCapture.repark(in: self) // a frozen cursor must stay over the moved view
    }

    public override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        // `layout()` isn't guaranteed on a manual-frame (no-Auto-Layout) live resize, so the
        // stage-2 metal sublayer's frame could stay at the old size while the view grows —
        // the compositor then upscales a too-small layer and the video turns blocky. Re-fit
        // here too so it always tracks the window's size (no stale upscale).
        layoutPresenter()
    }

    // MARK: - Capture state machine

    /// Captured, scroll and trackpad touches land here. Released, an input-only view is not there.
    public override func hitTest(_ point: NSPoint) -> NSView? {
        inputOnly && !captured ? nil : super.hitTest(point)
    }

    /// Clicking into the video engages capture; that click is local (engagement), so
    /// InputCapture suppresses its press/release toward the host. A free press in the hidden
    /// title bar's band drags the window instead. Clicks while captured are the host's (GC
    /// forwards them) — nothing to do here.
    public override func mouseDown(with event: NSEvent) {
        if streamInputDebug {
            streamInputLog.debug(
                "mouseDown: captureEnabled=\(self.captureEnabled, privacy: .public) captured=\(self.captured, privacy: .public)")
        }
        if mouseDownCanMoveWindow, let window,
           event.locationInWindow.y >= window.contentLayoutRect.maxY {
            window.performDrag(with: event)
            return
        }
        if captureEnabled, !captured {
            // The window's sides moved the keyboard here before this click arrived.
            keyboardHere = true
            engageCapture(fromClick: true)
            // A grab refused mid-activation leaves the owed capture to the return poll.
            if captured { dropReturnCapture() }
            return
        }
        super.mouseDown(with: event)
    }

    /// A click from another app counts (one click into the video captures, not two).
    public override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    /// The video runs under the hidden title bar. A key window delivers that band's press here
    /// rather than dragging, so `mouseDown` drags while the pointer is free. Captured, the press is
    /// the host's.
    public override var mouseDownCanMoveWindow: Bool { !captured && window?.isMovable == true }

    /// The engage click is complete — drop its suppression latch (see InputCapture;
    /// guards against GC delivering both halves of the click before our mouseDown).
    public override func mouseUp(with event: NSEvent) {
        inputCapture?.endClickSuppression()
        super.mouseUp(with: event)
    }

    /// Scroll is forwarded from here, not from GCMouse: trackpad/Magic Mouse gestures
    /// never reach GameController's scroll dpad. While captured the cursor is parked
    /// mid-view, so this view receives every scroll event. A notched wheel counts detents
    /// (±1 per notch → ×120, v120); a precise surface reports distance in points — DIP on
    /// the wire — and keeps its own `phase`/`momentumPhase` lifecycle. Signs pass through
    /// as-is, preserving the user's local natural-scrolling preference; the connection's
    /// outbound seam applies the Punktfunk inversion setting on top. While the trackpad's
    /// contacts reach the host's touchpad, the host makes their scroll (`TrackpadContactGate`).
    public override func scrollWheel(with event: NSEvent) {
        guard captured, let inputCapture else {
            super.scrollWheel(with: event)
            return
        }
        if touchTypesBeforeContacts != nil, trackpadGate.dropsScroll(
            precise: event.hasPreciseScrollingDeltas,
            phase: event.phase, momentumPhase: event.momentumPhase) { return }
        guard let (source, phase) = Self.scrollWireShape(
            precise: event.hasPreciseScrollingDeltas,
            phase: event.phase, momentumPhase: event.momentumPhase) else { return }
        let scale: Float = source == PUNKTFUNK_SCROLL_SOURCE_WHEEL ? 120 : 1
        inputCapture.sendScroll(
            dx: Float(event.scrollingDeltaX) * scale,
            dy: Float(event.scrollingDeltaY) * scale,
            source: source, phase: phase)
    }

    /// The wire source+phase an NSEvent scroll describes. A precise delta whose `phase` or
    /// `momentumPhase` is set is a tracked surface — Finger, with the boundary translated
    /// (momentum wins: its events arrive while `phase` still reads `.ended`). A precise
    /// delta with neither is a continuous surface that can't claim finger tracking —
    /// Continuous, no phase. A non-precise delta is a counted wheel. nil = `.mayBegin`,
    /// the zero-length herald there is nothing to send for.
    nonisolated static func scrollWireShape(
        precise: Bool, phase: NSEvent.Phase, momentumPhase: NSEvent.Phase
    ) -> (PunktfunkScrollSource, PunktfunkScrollPhase)? {
        guard precise else {
            return (PUNKTFUNK_SCROLL_SOURCE_WHEEL, PUNKTFUNK_SCROLL_PHASE_NONE)
        }
        let finger = PUNKTFUNK_SCROLL_SOURCE_FINGER
        if momentumPhase.contains(.began) { return (finger, PUNKTFUNK_SCROLL_PHASE_MOMENTUM_BEGIN) }
        if momentumPhase.contains(.changed) { return (finger, PUNKTFUNK_SCROLL_PHASE_MOMENTUM) }
        if momentumPhase.contains(.ended) || momentumPhase.contains(.cancelled) {
            return (finger, PUNKTFUNK_SCROLL_PHASE_MOMENTUM_END)
        }
        if phase.contains(.began) { return (finger, PUNKTFUNK_SCROLL_PHASE_BEGIN) }
        if phase.contains(.cancelled) { return (finger, PUNKTFUNK_SCROLL_PHASE_CANCEL) }
        if phase.contains(.ended) { return (finger, PUNKTFUNK_SCROLL_PHASE_END) }
        if phase.contains(.changed) || phase.contains(.stationary) {
            return (finger, PUNKTFUNK_SCROLL_PHASE_UPDATE)
        }
        if phase.contains(.mayBegin) { return nil }
        return (PUNKTFUNK_SCROLL_SOURCE_CONTINUOUS, PUNKTFUNK_SCROLL_PHASE_NONE)
    }

    // Captured, the view is first responder and sends keys from NSEvent, the only key source on
    // macOS: keyCode → Windows VK through InputCapture.sendKey. Every key is consumed while
    // captured, mapped or not, so none beeps. InputCapture's monitor takes ⌘⎋ and ⌘ chords
    // first (`forwardsCommandChord`); modifiers arrive through flagsChanged.
    public override var acceptsFirstResponder: Bool { true }
    // A click after the app was inactive (⌘Tab away and back) must reach mouseDown: a windowed
    // stream captures again only by that click. Default NSViews aren't key-view candidates,
    // which can drop that first click.
    public override var canBecomeKeyView: Bool { true }
    public override func keyDown(with event: NSEvent) {
        if captured {
            if let ic = inputCapture, let vk = InputCapture.vk(keyCode: event.keyCode) {
                ic.sendKey(vk, down: true) // autorepeat (event.isARepeat) passes through — fine for VK
            }
            return // consume even unmapped keys while captured (no beep)
        }
        // AppKit leaves fullscreen on Esc, so a key stays here while the return poll runs.
        if returnCaptureWork != nil { return }
        super.keyDown(with: event)
    }
    public override func keyUp(with event: NSEvent) {
        if captured {
            if let ic = inputCapture, let vk = InputCapture.vk(keyCode: event.keyCode) {
                ic.sendKey(vk, down: false)
            }
            return
        }
        super.keyUp(with: event)
    }
    /// Modifier keys (shift/control/option/command) arrive ONLY as flagsChanged on macOS,
    /// never keyDown/keyUp — the changed key is `event.keyCode`; InputCapture resolves the
    /// down-vs-up direction from the flags (diffing the device-dependent flag bits alone is
    /// unreliable — some keyboards omit them, which would drop Control).
    public override func flagsChanged(with event: NSEvent) {
        if captured, let inputCapture {
            inputCapture.handleFlagsChanged(
                keyCode: event.keyCode, rawFlags: UInt(event.modifierFlags.rawValue))
            return
        }
        super.flagsChanged(with: event)
    }

    // Forward captured Control shortcuts before AppKit can consume them ahead of keyDown
    public override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if captured, window?.firstResponder === self,
           let inputCapture, inputCapture.forwarding, event.type == .keyDown,
           InputCapture.chordFlags(event) == .control,
           let vk = InputCapture.vk(keyCode: event.keyCode) {
            inputCapture.sendKey(vk, down: true)
            return true // Own this press once; its release follows the ordinary keyUp path
        }
        return super.performKeyEquivalent(with: event)
    }

    /// Captures now, or on return. The launch cover can lift, or a VR headset go on, while the
    /// player is in another app or Space: capture is then owed as after a focus loss.
    private func captureOnceInFront() {
        if keyboardHere, let window, !Self.inFront(window) {
            pendingAutoCapture = false
            captureOwedOnReturn = true
        } else {
            requestAutoCapture()
        }
    }

    private func requestAutoCapture() {
        pendingAutoCapture = true
        attemptPendingCapture()
    }

    private func attemptPendingCapture() {
        guard pendingAutoCapture, window != nil, bounds.width > 0 else { return }
        engageCapture(fromClick: false)
        // Clear the one-shot only once it ACTUALLY engaged. If the engage was refused — the
        // app/window isn't key yet (common right after a reconnect), or the cursor grab raced
        // app activation — leave it armed so didBecomeKey (or the next layout pass) retries.
        // This stays scoped to session start: a later release (⌘⎋, focus loss) doesn't re-arm
        // it. A fullscreen return takes capture back through `resumeCaptureOnReturn`.
        if captured { pendingAutoCapture = false }
    }

    /// Captured, or due to be once the window is in front.
    var wantsCapture: Bool { captured || captureOwedOnReturn || pendingAutoCapture }

    /// What a window back in front does about the capture it is owed.
    enum ReturnCaptureStep: Equatable { case engage, wait, drop }

    /// `drop` leaves capture to the user: a windowed stream, or the dial holding the pointer
    /// free. An input-only view has no video to click, so its window counts as fullscreen. `wait`
    /// covers a window not yet in front, and a modifier or mouse button still down, whose release
    /// would reach the host without its press. A click into the video captures through
    /// `mouseDown`; the poll takes over only if that grab was refused.
    nonisolated static func returnCaptureStep(
        inputOnly: Bool = false, fullscreen: Bool, buttonDown: Bool, dialOpen: Bool, inFront: Bool,
        modifierDown: Bool
    ) -> ReturnCaptureStep {
        if !(fullscreen || inputOnly) || dialOpen { return .drop }
        return inFront && !modifierDown && !buttonDown ? .engage : .wait
    }

    /// A Space switch can leave the app active and the window key.
    private static func inFront(_ window: NSWindow) -> Bool {
        NSApp.isActive && window.isKeyWindow && window.isOnActiveSpace
    }

    /// Native fullscreen, or the client's panel fullscreen on a notched Mac: a window that can't
    /// move and covers its screen's whole frame. A titled window is kept below the housing.
    private static func isFullscreen(_ window: NSWindow) -> Bool {
        window.styleMask.contains(.fullScreen)
            || (!window.isMovable && window.frame == window.screen?.frame)
    }

    /// Only a capture that focus loss took is owed back. One the user released stays released.
    private func releaseCaptureForFocusLoss() {
        if captured { captureOwedOnReturn = true }
        releaseCapture()
    }

    /// Nothing is owed any more. A video view keeps the capture its start asked for.
    private func dropReturnCapture() {
        captureOwedOnReturn = false
        if inputOnly { pendingAutoCapture = false }
        returnCaptureWork?.cancel()
        returnCaptureWork = nil
    }

    /// PUNKTFUNK_INPUT_DEBUG=1: which notification reports a return, and the state it found.
    private func logReturn(_ what: String) {
        guard streamInputDebug else { return }
        let state = "active=\(NSApp.isActive) key=\(window?.isKeyWindow == true)"
            + " onSpace=\(window?.isOnActiveSpace == true) owed=\(captureOwedOnReturn)"
            + " captured=\(captured)"
        streamInputLog.debug("return: \(what, privacy: .public) \(state, privacy: .public)")
    }

    /// The window is back in front (key, active, or on its Space again): take the owed
    /// capture. Polls for 5 s, because the notifications arrive while the Space still slides,
    /// when the cursor grab is refused, and while the switch's own ⌘ or ⌃ is still down.
    /// 150 ms first, so a click that brought the window back reaches `mouseDown` before this.
    private func resumeCaptureOnReturn() {
        guard captureOwedOnReturn, !captured, canTakeCapture else { return }
        returnCaptureDeadline = ProcessInfo.processInfo.systemUptime + 5
        guard returnCaptureWork == nil else { return }
        scheduleReturnCapture(after: 0.15)
    }

    /// Whether `engageCapture` could take capture at all. A poll that never can would only hold
    /// back the keys, Esc included.
    private var canTakeCapture: Bool {
        guard captureEnabled else { return false }
        return connection.map { $0.canSendPointer || $0.canSendKeyboard } ?? true
    }

    private func scheduleReturnCapture(after delay: TimeInterval) {
        let work = DispatchWorkItem { [weak self] in self?.stepReturnCapture() }
        returnCaptureWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: work)
    }

    private func stepReturnCapture() {
        returnCaptureWork = nil
        guard captureOwedOnReturn, !captured, let window, connection != nil else {
            if captured { captureOwedOnReturn = false }
            return
        }
        let modifiers: NSEvent.ModifierFlags = [.command, .control, .option, .shift]
        let step = Self.returnCaptureStep(
            inputOnly: inputOnly,
            fullscreen: Self.isFullscreen(window),
            buttonDown: NSEvent.pressedMouseButtons != 0,
            dialOpen: ringOpen,
            inFront: Self.inFront(window) && captureEnabled,
            modifierDown: !NSEvent.modifierFlags.isDisjoint(with: modifiers))
        if step == .drop {
            logReturn("capture left to the user")
            dropReturnCapture()
            return
        }
        if step == .engage { engageCapture(fromClick: false) }
        if captured {
            logReturn("capture taken back")
            captureOwedOnReturn = false
        } else if ProcessInfo.processInfo.systemUptime < returnCaptureDeadline {
            scheduleReturnCapture(after: 0.05)
        }
        // Past the deadline the capture stays owed: the next return starts a new poll.
    }

    private func engageCapture(fromClick: Bool) {
        // A click is explicit intent AND may arrive mid-activation (acceptsFirstMouse:
        // NSApp.isActive / isKeyWindow are still false for the click coming in from
        // another app) — only the auto-engage paths require already-held key status.
        // `connection != nil` is the session-active gate (presenter internals are opaque here).
        guard captureEnabled, keyboardHere, !captured, let connection, window != nil,
              fromClick || (NSApp.isActive && window?.isKeyWindow == true)
        else { return }
        // Per-client access §7 — never capture what can't land: a Controller-only or
        // View-only session gets NO mouse/keyboard grab (its clicks stay local UI clicks),
        // instead of a frozen cursor over input the host silently drops. Live grants, so a
        // mid-session re-grant makes the next click work; the revoke direction is released
        // by the session model's access tick.
        guard connection.canSendPointer || connection.canSendKeyboard else { return }
        // A refused grab (the reactivating click can arrive before the app is frontmost) leaves
        // the view released, so the next click retries. The desktop model grabs nothing, and
        // neither does a session without the pointer grant: a frozen pointer whose motion cannot
        // land would trap the user's mouse.
        guard cursorCapture.capture(
            in: self, disassociate: !desktopMouse && connection.canSendPointer)
        else { return }
        pendingAutoCapture = false // a click that captured first leaves no start capture owed
        inputCapture?.setForwarding(true, suppressClick: fromClick)
        // Install AFTER the warp + setForwarding: the engage warp generates no forwarded
        // delta (the monitor isn't up yet), and the engage click's suppression latch is
        // already armed, so the monitor only ever sees genuine post-engage input.
        installMouseMonitor()
        captured = true
        setTrackpadContacts(TrackpadContactGate.engages(
            hostPresentsTouchpad: connection.hostPresentsTouchpad, desktopMouse: desktopMouse))
        followFingers()
        window?.makeFirstResponder(self)
        window?.invalidateCursorRects(for: self) // desktop model: hide-over-view engages
        notifyCaptureChange(true)
        reconcileCursorRender()
    }

    private func releaseCapture() {
        guard captured else { return }
        setTrackpadContacts(false)
        removeMouseMonitor()
        cursorCapture.release()
        inputCapture?.setForwarding(false)
        captured = false
        followFingers()
        window?.invalidateCursorRects(for: self)
        notifyCaptureChange(false)
        reconcileCursorRender() // released ⇒ the host composites the pointer again
    }

    /// A fully transparent cursor for the desktop mouse model's hide-over-view rect —
    /// an empty 1×1 image draws nothing.
    private static let invisibleCursor = NSCursor(
        image: NSImage(size: NSSize(width: 1, height: 1)), hotSpot: .zero)

    /// Desktop mouse model: the local cursor is hidden while over the stream (the host's
    /// composited cursor, tracking our absolute sends, is the one you see) and reappears
    /// the moment it leaves the view — AppKit applies/removes the rect's cursor for us,
    /// so there is no hide/unhide balancing to get wrong. Capture model instead hides
    /// globally via `CursorCapture` (the pointer can't leave the view there).
    override public func resetCursorRects() {
        if captured && desktopMouse {
            // Cursor channel on: wear the HOST's pointer shape; a hidden host pointer or none
            // seen yet is invisible. Off: invisible local cursor, the composited host cursor is
            // the visible one.
            if let shape = cursorChannel.shape() {
                addCursorRect(bounds, cursor: scaledCursor(shape))
            } else {
                addCursorRect(bounds, cursor: Self.invisibleCursor)
            }
        } else {
            super.resetCursorRects()
        }
    }

    /// Tell the host who renders the pointer (the §8 mid-stream render flip). The host may
    /// composite one into the video ONLY while we are holding a grabbed, hidden pointer — the
    /// capture model, engaged. That is the one state with no local cursor on screen.
    ///
    /// Every other state leaves a normal OS cursor visible over the video: the desktop model
    /// draws it wearing the host's shape, and a RELEASED view shows the plain arrow. A
    /// host-composited pointer then appears *underneath* it as a second cursor — and, because a
    /// released view forwards no motion, one that never moves. On glass that reads as a frozen
    /// duplicate stuck wherever the host pointer was last left.
    ///
    /// So "released" counts as WE draw it: the host stops compositing, the client keeps
    /// receiving shape/state over the channel (the forwarder only ticks on this side of the
    /// flip), and re-engaging is seamless. One edge-detected reconciler, called from every
    /// transition (chord, engage/release, session start, a change of the host's capabilities).
    private func reconcileCursorRender() {
        guard let connection else { return }
        let clientDraws = !captured || desktopMouse
        guard cursorChannel.tells(clientDraws: clientDraws) else { return }
        connection.setCursorRender(clientDraws: clientDraws)
    }

    /// The player's flip of the mouse model (capture ⇄ desktop), for the rest of the session.
    /// Only the key window acts. In Game Mode the mouse stays in the capture model, so a flip is
    /// ignored and the player's choice stands.
    private func toggleMouseMode() {
        guard window?.isKeyWindow == true, connection != nil else { return }
        guard mouseModel.toggle() else {
            streamInputLog.info("mouse mode kept: Game Mode uses the capture model")
            return
        }
        setDesktopMouse(mouseModel.effective == .desktop)
        streamInputLog.info("mouse mode \(self.desktopMouse ? "desktop" : "capture", privacy: .public)")
    }

    /// Takes the host's compositor and capabilities as they are now, at session start and after
    /// each change. The cursor channel goes first, so the mouse model's flip tells a host that
    /// forwards again who draws. The window's size is asked again of a desktop.
    private func followCaps(_ connection: PunktfunkConnection) {
        cursorChannel.follow(granted: connection.hostSupportsCursor)
        if cursorChannel.on, cursorPumped !== connection {
            cursorPumped = connection
            startCursorPump(connection)
        }
        let compositor = connection.resolvedCompositor
        mouseModel.follow(compositor)
        if mouseModel.pinned, mouseModel.choice == .desktop {
            streamInputLog.info("Game Mode: the mouse uses the capture model, not the chosen desktop one")
        }
        setDesktopMouse(mouseModel.effective == .desktop)
        if captured {
            setTrackpadContacts(TrackpadContactGate.engages(
                hostPresentsTouchpad: connection.hostPresentsTouchpad, desktopMouse: desktopMouse))
        }
        followFingers()
        reconcileCursorRender()
        window?.invalidateCursorRects(for: self)
        if compositor != seenCompositor {
            seenCompositor = compositor
            matchFollower?.follow(compositor)
        }
    }

    /// Run the desktop mouse model or the capture one. A captured view releases and engages again
    /// in the new model, so disassociation and the absolute/relative forwarding swap atomically
    /// and nothing stays held on the host.
    private func setDesktopMouse(_ on: Bool) {
        guard desktopMouse != on else { return }
        let wasCaptured = captured
        if wasCaptured { releaseCapture() }
        desktopMouse = on
        if wasCaptured { engageCapture(fromClick: false) }
        window?.invalidateCursorRects(for: self)
        reconcileCursorRender()
    }

    /// The single cursor pull thread (both planes share the connection's cursor lock):
    /// latest-wins state at a short timeout + a non-blocking shape poll per iteration.
    /// Exits when the connection closes, which can be after `stop()`, and runs on while the host
    /// forwards nothing. Events hop to main, where all cursor state lives, and land only while
    /// `connection` is still this view's.
    private func startCursorPump(_ connection: PunktfunkConnection) {
        let thread = Thread { [weak self] in
            while true {
                do {
                    var newest: PunktfunkConnection.CursorStateEvent?
                    if let st = try connection.nextCursorState(timeoutMs: 100) {
                        newest = st
                        while let more = try connection.nextCursorState(timeoutMs: 0) {
                            newest = more // drain — latest wins
                        }
                    }
                    while let shape = try connection.nextCursorShape(timeoutMs: 0) {
                        DispatchQueue.main.async {
                            guard let self, self.connection === connection else { return }
                            self.applyCursorShape(shape)
                        }
                    }
                    if let st = newest {
                        DispatchQueue.main.async {
                            guard let self, self.connection === connection else { return }
                            self.applyCursorState(st)
                        }
                    }
                } catch {
                    return // connection closed — the session is over
                }
                if self == nil { return }
            }
        }
        thread.name = "pf-cursor-pump"
        thread.start()
    }

    private func applyCursorShape(_ ev: PunktfunkConnection.CursorShapeEvent) {
        guard let shape = Self.makeShape(ev) else {
            // The previous cursor stays: `CursorChannel.shape` falls back to the one worn.
            streamInputLog.warning("cursor shape rejected (\(ev.width)x\(ev.height)) — keeping the previous cursor")
            return
        }
        if cursorChannel.store(shape, serial: ev.serial) {
            window?.invalidateCursorRects(for: self)
        }
    }

    private func applyCursorState(_ ev: PunktfunkConnection.CursorStateEvent) {
        if cursorChannel.note(ev) { window?.invalidateCursorRects(for: self) }
        // No host-driven mouse-model flip (M3): `relative_hint` comes from host cursor
        // VISIBILITY, which Windows drops for ordinary typing and clicking, and a flip re-engages
        // capture, releasing held buttons. Until the host exposes a pointer-LOCK signal, only
        // ⌃⌥⇧M flips the model; the hint still rides the wire, unused.
    }

    /// Decode a forwarded straight-alpha RGBA shape into a CGImage + hotspot. The on-screen SIZE is
    /// NOT baked in here — it is applied per-use in `scaledCursor` from the live video-fit scale, so
    /// the same shape re-fits across window resizes / retina moves without a re-forward.
    private static func makeShape(_ ev: PunktfunkConnection.CursorShapeEvent) -> HostCursorShape? {
        let (w, h) = (ev.width, ev.height)
        guard w > 0, h > 0, ev.rgba.count >= w * h * 4,
              let provider = CGDataProvider(data: ev.rgba as CFData),
              let cg = CGImage(
                  width: w, height: h, bitsPerComponent: 8, bitsPerPixel: 32,
                  bytesPerRow: w * 4,
                  space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
                  bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue),
                  provider: provider, decode: nil, shouldInterpolate: false,
                  intent: .defaultIntent)
        else { return nil }
        return HostCursorShape(
            cg: cg, width: w, height: h,
            hotX: min(ev.hotX, w - 1), hotY: min(ev.hotY, h - 1))
    }

    /// The size the picture is actually being drawn at, in host pixels: the DECODED frame's, not
    /// the negotiated mode's. The two disagree whenever a host correctively acks a different mode
    /// (Windows falls back to an advertised one), and the presenter aspect-fits to the decoded
    /// size — so mapping input through the mode would letterbox against a different rectangle and
    /// offset every click for the whole session. Falls back to the mode before the first frame.
    private func hostContentSize() -> (width: UInt32, height: UInt32) {
        if let decoded = lastDecodedContentSize, decoded.width > 0, decoded.height > 0 {
            return (UInt32(decoded.width), UInt32(decoded.height))
        }
        let mode = connection?.currentMode() ?? (width: 0, height: 0, refreshHz: 0)
        return (mode.width, mode.height)
    }

    /// Where the picture sits in `bounds`: the presenter's placement in backing pixels, and the
    /// points→pixels scale. nil before a size is known.
    private func videoPlacement() -> (placement: VideoPlacement, scale: CGFloat)? {
        guard connection != nil else { return nil }
        let content = hostContentSize()
        let box = bounds
        let scale = window?.backingScaleFactor ?? 1
        guard content.width > 0, content.height > 0, box.width > 0, box.height > 0 else { return nil }
        let p = fit.place(
            view: (Int((box.width * scale).rounded()), Int((box.height * scale).rounded())),
            frame: (Int(content.width), Int(content.height)))
        return p.isEmpty ? nil : (p, scale)
    }

    /// Points per host pixel at the placement's scale. Stretch keeps the cursor's own shape.
    private func cursorFitScale() -> CGFloat {
        guard let v = videoPlacement() else { return 1 }
        return CGFloat(min(v.placement.scaleX, v.placement.scaleY)) / v.scale
    }

    /// Build the `NSCursor` for a cached shape at the CURRENT video-fit scale (see `cursorFitScale`).
    /// Both the image size and the hotspot scale together so the click point stays true.
    private func scaledCursor(_ shape: HostCursorShape) -> NSCursor {
        let scale = cursorFitScale()
        let sw = max(1, (CGFloat(shape.width) * scale).rounded())
        let sh = max(1, (CGFloat(shape.height) * scale).rounded())
        let image = NSImage(cgImage: shape.cg, size: NSSize(width: sw, height: sh))
        let hot = NSPoint(
            x: min(CGFloat(shape.hotX) * scale, sw - 1),
            y: min(CGFloat(shape.hotY) * scale, sh - 1))
        return NSCursor(image: image, hotSpot: hot)
    }

    /// One local monitor for motion + buttons, installed only while captured. A monitor needs
    /// no `acceptsMouseMovedEvents`, tracking area or responder chain, and with the cursor
    /// frozen mid-view every such event belongs here. All four motion types are covered, so
    /// motion keeps flowing through a button-held drag. Relative motion is the mouse's own
    /// counts, see `rawMotion(of:)`, held back while the trackpad's contacts reach the host's
    /// touchpad. Events are returned: the cursor is frozen, so they are inert locally. An
    /// input-only view lies over other controls, so it keeps the clicks it sent from them.
    ///
    /// Coalescing is off while installed. AppKit otherwise merges the moves that queue behind
    /// a busy main thread, and the host gets fewer, larger steps than the mouse reported.
    ///
    /// In the desktop mouse model the cursor is free, so bare `.mouseMoved` events exist only
    /// while `window.acceptsMouseMovedEvents` is true: raised here, restored on removal. A
    /// press there reaches the host only on the video. AppKit keeps a drag on the window it
    /// began in, so every drag lands here and goes to the screen whose window is under it.
    private func installMouseMonitor() {
        guard mouseEventMonitor == nil else { return }
        if desktopMouse {
            savedAcceptsMouseMoved = window?.acceptsMouseMovedEvents
            window?.acceptsMouseMovedEvents = true
        }
        NSEvent.isMouseCoalescingEnabled = false
        mouseEventMonitor = NSEvent.addLocalMonitorForEvents(matching: [
            .mouseMoved, .leftMouseDragged, .rightMouseDragged, .otherMouseDragged,
            .leftMouseDown, .leftMouseUp, .rightMouseDown, .rightMouseUp,
            .otherMouseDown, .otherMouseUp,
        ]) { [weak self] event in
            guard let self, self.captured, let ic = self.inputCapture else { return event }
            switch event.type {
            case .mouseMoved, .leftMouseDragged, .rightMouseDragged, .otherMouseDragged:
                if self.desktopMouse {
                    // Desktop mouse model: forward the ABSOLUTE position (mapped through the
                    // aspect-fit letterbox into host pixels), the same path the iPad pointer
                    // fallback uses. Events in the letterbox bars are dropped (nil host point).
                    var at: DragOutSource.Point?
                    if event.type != .mouseMoved, let s = self.furtherPoint(of: event) {
                        at = .init(screen: s.screen, x: s.x, y: s.y, width: s.width, height: s.height)
                    } else if let p = self.hostPoint(from: event) {
                        at = .init(x: p.x, y: p.y, width: p.w, height: p.h)
                    }
                    if let at { self.sendMouseAbs(at) }
                    // Off the picture with the left button held, a drag may be leaving the host.
                    if event.type == .leftMouseDragged, self.pressedButtons.contains(1) {
                        self.dragOut?.held(event, at: at)
                    }
                } else if !self.trackpadGate.forwarding {
                    let counts = Self.rawMotion(of: event)
                    ic.sendMotion(dx: counts.dx, dy: counts.dy)
                }
            case .leftMouseDown, .rightMouseDown, .otherMouseDown:
                if self.desktopMouse {
                    // The pointer is free: a press on the title bar, a bar or a HUD button is
                    // the local UI's. One on the video lands where it was pressed.
                    guard let p = self.hostPoint(from: event) else { break }
                    ic.sendMouseAbs(x: p.x, y: p.y, surfaceWidth: p.w, surfaceHeight: p.h)
                    if event.type == .leftMouseDown {
                        self.dragOut?.held(event, at: .init(x: p.x, y: p.y, width: p.w, height: p.h))
                    }
                }
                let button = Self.wireButton(for: event)
                self.pressedButtons.insert(button)
                ic.sendMouseButton(button, pressed: true)
                if self.inputOnly { return nil }
            case .leftMouseUp, .rightMouseUp, .otherMouseUp:
                // Only the release of a press the host saw.
                let button = Self.wireButton(for: event)
                if button == 1, let dragOut = self.dragOut {
                    // The Mac's drag of the host's files sends this release itself, at its end.
                    if dragOut.dragging { break }
                    dragOut.released()
                }
                if self.pressedButtons.remove(button) != nil {
                    ic.sendMouseButton(button, pressed: false)
                    if self.inputOnly { return nil }
                }
            default: break
            }
            return event
        }
        if streamInputDebug { streamInputLog.debug("mouse NSEvent monitor installed (capture engaged)") }
    }

    private func removeMouseMonitor() {
        pressedButtons.removeAll() // the release flushes them host-side
        if let monitor = mouseEventMonitor {
            NSEvent.removeMonitor(monitor)
            mouseEventMonitor = nil
            NSEvent.isMouseCoalescingEnabled = true // AppKit's default
            if streamInputDebug { streamInputLog.debug("mouse NSEvent monitor removed (capture released)") }
        }
        // Restore the window's prior mouse-moved-events setting if we raised it (cursor mode).
        if let saved = savedAcceptsMouseMoved {
            window?.acceptsMouseMovedEvents = saved
            savedAcceptsMouseMoved = nil
        }
    }

    /// Opts the view into the trackpad's touches (`allowedTouchTypes` gains `.indirect`), or back
    /// out. Out lifts every finger still on the host's pad, unless the pad is gone (core lifted
    /// it). AppKit latches a touch sequence to the view under the pointer, parked mid-view.
    private func setTrackpadContacts(_ on: Bool) {
        if on, touchTypesBeforeContacts == nil {
            touchTypesBeforeContacts = allowedTouchTypes
            allowedTouchTypes.insert(.indirect)
        } else if !on, let before = touchTypesBeforeContacts {
            allowedTouchTypes = before
            touchTypesBeforeContacts = nil
            if !trackpadIDs.isEmpty, connection?.hostPresentsTouchpad == true {
                sendTrackpad([], at: ProcessInfo.processInfo.systemUptime)
            }
            trackpadIDs.removeAll()
            trackpadGate = TrackpadContactGate()
        }
    }

    public override func touchesBegan(with event: NSEvent) { forwardTrackpad(event) }
    public override func touchesMoved(with event: NSEvent) { forwardTrackpad(event) }
    public override func touchesEnded(with event: NSEvent) { forwardTrackpad(event) }
    public override func touchesCancelled(with event: NSEvent) { forwardTrackpad(event) }

    /// Every finger on a trackpad now → the host touchpad's contacts. A resting thumb is not one,
    /// nor a touch from a device not shaped like a trackpad; an event with neither, after none,
    /// sends nothing. Past two fingers core hands the gesture back, and macOS's gestures and the
    /// motion and scroll paths carry it until every finger lifts. Clicks stay mouse buttons.
    private func forwardTrackpad(_ event: NSEvent) {
        guard touchTypesBeforeContacts != nil else { return }
        let hadFingers = !trackpadIDs.isEmpty
        var ids: [NSObject: UInt64] = [:]
        var contacts: [PunktfunkSurfaceTouch] = []
        for touch in event.touches(matching: .touching, in: self)
        where TouchpadContacts.isTrackpad(touch.deviceSize) {
            guard let key = touch.identity as? NSObject else { continue }
            let id: UInt64
            if let known = trackpadIDs[key] {
                id = known
            } else {
                lastTrackpadID &+= 1
                id = lastTrackpadID
            }
            ids[key] = id
            contacts.append(TouchpadContacts.touch(id: id, normalized: touch.normalizedPosition))
            let ppi = TouchpadContacts.trackpadPointsPerInch
            trackpadDmm = (
                TouchpadContacts.dmm(touch.deviceSize.width, pointsPerInch: ppi),
                TouchpadContacts.dmm(touch.deviceSize.height, pointsPerInch: ppi))
        }
        trackpadIDs = ids
        guard hadFingers || !contacts.isEmpty else { return }
        sendTrackpad(contacts, at: event.timestamp)
    }

    /// The Mac clicks on its own taps, so core takes every tap back from the host. A refused call
    /// opts the view out: the motion and scroll paths carry the trackpad until capture or the
    /// inversion decides.
    private func sendTrackpad(_ contacts: [PunktfunkSurfaceTouch], at time: TimeInterval) {
        let answer = connection?.touchpadSurface(
            contacts, maxContacts: 2, keep: false, retractTaps: true,
            widthDmm: trackpadDmm.width, heightDmm: trackpadDmm.height,
            timeUs: TouchpadContacts.micros(time))
        trackpadGate.noteSurface(answer, fingers: contacts.count)
        if trackpadGate.refused {
            trackpadIDs.removeAll() // core takes nothing now, a lift included
            setTrackpadContacts(false)
        }
    }

    /// A touchscreen's fingers are the host's as the mouse is: only while captured. Released, or
    /// toward a host that takes no touch, macOS makes clicks and scroll of them, so a tap on the
    /// picture captures.
    private var takesFingers: Bool {
        guard captured, let connection else { return false }
        return connection.hostSupportsTouch && connection.canSendPointer
    }

    /// The recognizer for one view of this session, whose picture `point` finds from a point in
    /// that view.
    private func fingerRecognizer(
        _ point: @escaping (_ inView: NSPoint) -> HostFingers.Point?
    ) -> FingerRecognizer {
        FingerRecognizer(
            takes: { [weak self] in self?.takesFingers == true },
            report: { [weak self] finger, phase, inView in
                guard let self,
                      let event = self.fingers.event(finger, phase, at: point(inView))
                else { return }
                self.connection?.send(event)
            })
    }

    /// Capture or the host's capabilities changed. No contact stays down on a host that takes no
    /// more fingers, and macOS has its gestures back.
    private func followFingers() {
        let takes = takesFingers
        if !takes { fingers.liftAll().forEach { connection?.send($0) } }
        fingerWindow?.setTouchSystemGestures(true)
        fingerWindow = takes ? window : nil
        fingerWindow?.setTouchSystemGestures(false)
    }

    /// `event` over one of the further screens' windows, as a pixel of that screen's picture.
    /// nil over any other window, and with no further screens.
    private func furtherPoint(of event: NSEvent)
        -> (screen: UInt8, x: Int32, y: Int32, width: UInt32, height: UInt32)?
    {
        guard let screenWindows else { return nil }
        let onScreen = event.window.map { $0.convertPoint(toScreen: event.locationInWindow) }
            ?? event.locationInWindow
        return screenWindows.picturePoint(atScreen: onScreen)
    }

    /// One host-pixel point on the negotiated output, with the surface dimensions the host
    /// rescales against (surface == host mode, so the host applies no extra scaling).
    private struct HostPoint { let x: Int32; let y: Int32; let w: UInt32; let h: UInt32 }

    private func sendMouseAbs(_ at: DragOutSource.Point) {
        inputCapture?.sendMouseAbs(
            x: at.x, y: at.y, surfaceWidth: at.width, surfaceHeight: at.height, screen: at.screen)
    }

    /// The picture pixel under `onScreen`, a point of the Mac's screens: a further screen's,
    /// or this view's. nil off every picture.
    private func picturePoint(atScreen onScreen: NSPoint) -> DragOutSource.Point? {
        if let s = screenWindows?.picturePoint(atScreen: onScreen) {
            return .init(screen: s.screen, x: s.x, y: s.y, width: s.width, height: s.height)
        }
        guard let window else { return nil }
        let p = hostPoint(at: convert(window.convertPoint(fromScreen: onScreen), from: nil))
        return p.map { .init(x: $0.x, y: $0.y, width: $0.w, height: $0.h) }
    }

    /// The source of drags out of the host for `connection`, on a view that shows its picture.
    private func dragOutSource(_ connection: PunktfunkConnection) -> DragOutSource? {
        guard !inputOnly else { return nil }
        return DragOutSource(
            connection: connection, view: self,
            pictureAt: { [weak self] in self?.picturePoint(atScreen: $0) },
            move: { [weak self] in self?.sendMouseAbs($0) },
            release: { [weak self] in
                guard let self, self.pressedButtons.remove(1) != nil else { return }
                self.inputCapture?.sendMouseButton(1, pressed: false)
            })
    }

    /// Map an NSEvent's cursor location into host-mode pixels for the client-side-cursor
    /// (absolute) path. The location (window space, origin BOTTOM-left, +y up) is converted to
    /// this view's space, y FLIPPED to the host's top-left (+y down) convention, then
    /// aspect-fit-letterboxed into the host mode exactly like the iOS touch/pointer path.
    /// Returns nil for an event that is not this window's (`location(in:of:)`), for events in
    /// the letterbox bars (outside the video rect) so the host's cursor isn't dragged onto a
    /// black edge, and until a mode is negotiated.
    private func hostPoint(from event: NSEvent) -> HostPoint? {
        guard let window, let inWindow = Self.location(in: window, of: event) else { return nil }
        return hostPoint(at: convert(inWindow, from: nil))
    }

    /// `inView`, a point in this view, as a pixel of the host's picture. nil in the bars, with no
    /// session and until a mode is negotiated.
    private func hostPoint(at inView: NSPoint) -> HostPoint? {
        guard let window, connection != nil else { return nil }
        let content = hostContentSize()
        guard let p = Self.picturePoint(
            inView, bounds: bounds, scale: window.backingScaleFactor, content: content, fit: fit)
        else { return nil }
        return HostPoint(x: p.x, y: p.y, w: content.width, h: content.height)
    }

    /// `inView` (view points, origin bottom-left) as a pixel of a `content`-sized picture that
    /// `fit` places in `bounds` at `scale` backing pixels per point, clamped to the picture. nil
    /// in the bars and before a size is known.
    static func picturePoint(
        _ inView: CGPoint, bounds: CGRect, scale: CGFloat,
        content: (width: UInt32, height: UInt32), fit: VideoFit
    ) -> (x: Int32, y: Int32)? {
        guard content.width > 0, content.height > 0, bounds.width > 0, bounds.height > 0
        else { return nil }
        let p = fit.place(
            view: (Int((bounds.width * scale).rounded()), Int((bounds.height * scale).rounded())),
            frame: (Int(content.width), Int(content.height)))
        guard !p.isEmpty else { return nil }
        // The placement counts rows from the top; AppKit's view origin is its bottom.
        let px = CGPoint(x: (inView.x - bounds.minX) * scale, y: (bounds.maxY - inView.y) * scale)
        guard p.contains(view: px) else { return nil }
        let f = p.frame(fromView: px)
        return (
            Int32(f.x.rounded().clamped(to: 0...CGFloat(content.width - 1))),
            Int32(f.y.rounded().clamped(to: 0...CGFloat(content.height - 1))))
    }

    /// `event`'s location in `window`'s coordinates, or nil when it isn't that window's. An event
    /// with no window has its location in screen space and the pointer outside the app: nil, or
    /// the host cursor would follow a pointer that has left. In native fullscreen AppKit keeps the
    /// title bar in a transparent window of its own over the top of the screen. A click there
    /// lands in `window`, but the moves are the title bar's. So an event of another window counts
    /// when a click at its point would land in `window`.
    private static func location(in window: NSWindow, of event: NSEvent) -> NSPoint? {
        if event.window === window { return event.locationInWindow }
        guard let other = event.window else { return nil }
        let onScreen = other.convertPoint(toScreen: event.locationInWindow)
        guard NSWindow.windowNumber(at: onScreen, belowWindowWithWindowNumber: 0)
            == window.windowNumber else { return nil }
        return window.convertPoint(fromScreen: onScreen)
    }

    /// A motion event's travel in the mouse's own counts, before macOS acceleration and
    /// tracking speed, +y down. The host's OS applies its pointer curve once, as for a mouse
    /// plugged into it, and games reading raw input get linear counts. Read these only with
    /// the cursor disassociated: associated, an idle trackpad leaks sensor noise into them.
    /// An event without a CGEvent falls back to the accelerated delta.
    static func rawMotion(of event: NSEvent) -> (dx: Float, dy: Float) {
        guard let cg = event.cgEvent else { return (Float(event.deltaX), Float(event.deltaY)) }
        return (
            Float(cg.getIntegerValueField(.eventUnacceleratedPointerMovementX)),
            Float(cg.getIntegerValueField(.eventUnacceleratedPointerMovementY)))
    }

    /// NSEvent `buttonNumber` → GameStream wire id: 1 = left, 3 = right, 2 = middle,
    /// 4 = first side (X1), 5 = second side (X2). Unknown extras fall back to middle.
    static func wireButton(for event: NSEvent) -> UInt32 {
        switch event.buttonNumber {
        case 0: return 1 // left
        case 1: return 3 // right
        case 2: return 2 // middle
        case 3: return 4 // X1
        case 4: return 5 // X2
        default: return 2
        }
    }

    /// Engage/release can run inside a SwiftUI update pass (captureEnabled flips in
    /// updateNSView; release in dismantleNSView) — publishing model state synchronously
    /// there is undefined behavior, so the callback is deferred a runloop turn.
    private func notifyCaptureChange(_ captured: Bool) {
        guard let onCaptureChange else { return }
        DispatchQueue.main.async { onCaptureChange(captured) }
    }

    // MARK: - Session start/stop

    /// Wire up input capture and start the presenter (see SessionPresenter for the
    /// stage-2/stage-1 choice). `onFrame` fires per AU at receipt; `onSessionEnd` on close. An
    /// input-only view starts no presenter and calls neither.
    public func start(
        connection: PunktfunkConnection,
        onFrame: (@Sendable (AccessUnit) -> Void)? = nil,
        onSessionEnd: (@Sendable () -> Void)? = nil
    ) {
        stop()
        self.connection = connection

        // The view owns the session's input capture: handlers attach now, but nothing is
        // forwarded until capture engages (captureEnabled + auto-engage or a click).
        let capture = InputCapture(connection: connection)
        capture.ownsEvent = { [weak self] event in
            event.window === self?.window && self?.keyboardHere == true
        }
        capture.onToggleCapture = { [weak self] in
            // The ⌘⎋ monitor is app-wide — only the key window's stream owns the toggle
            // (two stream windows would otherwise flip each other's capture).
            guard let self, self.window?.isKeyWindow == true else { return }
            self.dropReturnCapture()
            if self.captured {
                self.releaseCapture()
            } else {
                self.engageCapture(fromClick: false)
            }
        }
        // The keyboard shortcuts go to the session, which runs them as the dial does. The
        // monitor only hands this window's own key events over.
        capture.onShortcut = { [weak self] action, phase in self?.onShortcut?(action, phase) }
        capture.onToggleFullscreen = { [weak self] in
            // App-level window action: post to the key window's FullscreenController (same routing as
            // the Stream menu's ⌃⌘F item, so captured and released states hit one code path).
            guard self?.window?.isKeyWindow == true else { return }
            NotificationCenter.default.post(name: .punktfunkToggleFullscreen, object: nil)
        }
        capture.start()
        inputCapture = capture
        dragOut = dragOutSource(connection)

        // The mouse model and who draws the pointer, from the saved setting and the host's
        // compositor and capabilities. `.punktfunkCapsChanged` runs the same step again.
        seenCompositor = connection.resolvedCompositor
        mouseModel = MouseModel(
            choice: inputOnly
                ? .capture : MouseInputMode(rawValue: connection.settings.mouseMode) ?? .capture,
            on: seenCompositor)
        followCaps(connection)
        if inputOnly {
            if pendingAutoCapture { captureOnceInFront() }
            return
        }

        // Presenter choice + lifecycle live in SessionPresenter (shared with iOS/tvOS); its link
        // comes from NSView.displayLink, so it tracks this view's display. The coded-dims callback
        // re-fits the metal sublayer to the real content aspect (main thread) BEFORE forwarding to
        // the owner's overlay END-signal; it fires only on a size CHANGE, not per frame.
        let overlayDecodedSize = onDecodedSize
        presenter.start(
            connection: connection,
            baseLayer: displayLayer,
            endToEndMeter: endToEndMeter,
            makeDisplayLink: { [unowned self] in self.displayLink(target: $0, selector: $1) },
            onFrame: onFrame,
            onSessionEnd: onSessionEnd,
            onDecodedSize: { [weak self] w, h in // resize overlay END signal (new-mode IDR dims)
                DispatchQueue.main.async { self?.noteDecodedContentSize(width: w, height: h) }
                overlayDecodedSize?(w, h)
            },
            adaptiveSync: { [weak self] in Self.isAdaptiveSync(self?.window?.screen ?? NSScreen.main) })
        // Match window, opt-in: the host mode follows the window's pixel size, so a windowed
        // session streams 1:1 instead of resampling a fixed mode. The first `layout()` feeds the
        // initial size; fullscreen reports the full display. Off, the explicit mode holds.
        let follower = MatchWindowFollower(
            connection: connection,
            enabled: connection.settings.matchWindow,
            renderScale: connection.settings.renderScale,
            maxDimension: RenderScale.maxDimension(codec: connection.settings.codec))
        // The resize overlay's START signal, instant on the follower. A split's ask also keeps
        // the picture whole until its size arrives.
        let owner = onResizeTarget
        follower.onResizeTarget = { [weak self, weak follower] w, h, view in
            if let self, let follower, follower.split || follower.splitSized {
                self.containUntil(w, h, view)
            }
            owner?(w, h, view)
        }
        follower.split = split
        follower.sizeMM = { [weak self] w, h in self?.pictureSizeMM(mode: (w, h)) ?? PictureMM() }
        matchFollower = follower
        followed = NSScreen.main.map { FollowedScreen($0) } // where the connect read Native
        layoutPresenter()
        if connection.showsScreens { startScreenWindows(connection) }
        requestAutoCapture() // entering a session is the deliberate "capture me" moment
    }

    /// A window on each further display. Their pointer, buttons and scroll reach the host only
    /// as this view's do: captured, in the desktop model, where the pointer is absolute. A
    /// touchscreen's fingers do in either model.
    private func startScreenWindows(_ connection: PunktfunkConnection) {
        let screens = ScreenWindows(connection: connection)
        screens.onPointer = { [weak self] screen, x, y, w, h in
            guard let self, self.captured, self.desktopMouse, let ic = self.inputCapture else { return }
            ic.sendMouseAbs(x: x, y: y, surfaceWidth: w, surfaceHeight: h, screen: screen)
        }
        screens.onButton = { [weak self] button, down in
            guard let self, self.captured, self.desktopMouse, let ic = self.inputCapture else { return }
            ic.sendMouseButton(button, pressed: down)
        }
        screens.onScroll = { [weak self] event in
            guard let self, self.captured, self.desktopMouse else { return }
            self.scrollWheel(with: event)
        }
        screens.fingers = { [weak self] view in
            self?.fingerRecognizer { [weak view] inView in
                guard let view, let p = view.picturePoint(view.convert(inView, to: nil))
                else { return nil }
                return (view.screen, p.x, p.y, p.width, p.height)
            }
        }
        screens.start { [weak self] in self?.window?.screen ?? NSScreen.main }
        screenWindows = screens
    }

    /// Tell the presenter, on a change, whether the window can scan out Direct: while it is real
    /// fullscreen (the notch panel window is titled, so never). The stats HUD does not matter.
    private func pushDirectPossible() {
        let possible = window?.styleMask.contains(.fullScreen) ?? false
        guard possible != directPossible else { return }
        directPossible = possible
        presenter.setDirectPossible(possible)
    }

    /// Tell the presenter whether the window is in front: it shows on a screen and its app is
    /// the active one. With no window it is not.
    private func pushWindowVisible(appActive: Bool = NSApp.isActive) {
        let shows = window?.occlusionState.contains(.visible) ?? false
        presenter.setWindowVisible(shows && appActive)
    }

    /// Aspect-fit the stage-2 metal sublayer to the view; refresh contentsScale on a
    /// retina↔non-retina move (see SessionPresenter.layout). Also feeds the Match-window follower
    /// the view's size in panel pixels, so a resize / retina move follows, and the presenter
    /// whether the window can scan out Direct. A screen-change observer re-runs this so the
    /// display-link range follows the view.
    private func layoutPresenter() {
        // Only when the screen can have changed: a live resize lays out twice per step.
        if screenValuesStale {
            screenValuesStale = window == nil // a view with no window has no screen to keep
            let screen = window?.screen ?? NSScreen.main
            presenter.setPanel(Self.panelInfo(screen))
            panelScale = screen?.panelScale ?? window?.backingScaleFactor ?? 1
        }
        // Feed the follower only once in a window (the screen is real then) and with real bounds.
        // Panel pixels, not backing: a scaled mode's framebuffer outsizes the panel. First, so a
        // split's ask holds the picture whole in this same layout.
        if window != nil, bounds.width > 0, bounds.height > 0 {
            matchFollower?.noteSize(
                widthPx: Int((bounds.width * panelScale).rounded()),
                heightPx: Int((bounds.height * panelScale).rounded()))
        }
        presenter.fit = contain.active ? .fit : nil
        presenter.layout(in: bounds, contentsScale: window?.backingScaleFactor ?? 1)
        pushDirectPossible()
        displayLayer.videoGravity = SessionPresenter.gravity(fit)
        // The video-fit scale just changed (resize / retina move); rebuild the worn host pointer at
        // the new scale so it tracks the video instead of freezing at its build-time size.
        if captured, desktopMouse, cursorChannel.on {
            window?.invalidateCursorRects(for: self)
        }
    }

    /// The window's screen or its mode changed: queue `followScreen`, or drop a queued one when
    /// the window is back on what the session follows. A display that went away may only be
    /// changing its mode, so nothing is asked until `NativeDisplay.lossHold` after it left.
    /// Otherwise 1 s, which also keeps two asks past the 500 ms the host refuses a second in.
    private func noteScreen() {
        screenModeWork?.cancel()
        screenModeWork = nil
        guard let followed, let screen = window?.screen else { return }
        let now = ProcessInfo.processInfo.systemUptime
        if NSScreen.screens.contains(where: { $0.displayID == followed.display }) {
            screenLostAt = nil
        } else if screenLostAt == nil {
            screenLostAt = now
        }
        guard FollowedScreen(screen).panel != followed.panel else { return }
        let held = screenLostAt.map { $0 + NativeDisplay.lossHold - now } ?? 0
        let work = DispatchWorkItem { [weak self] in self?.followScreen() }
        screenModeWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + max(1, held), execute: work)
    }

    /// The size a picture of `mode` has on this window's screen, over the window as it is now,
    /// with that screen as its monitor. `(0, 0)` is unknown.
    private func pictureSizeMM(mode: (width: UInt32, height: UInt32)) -> PictureMM {
        guard let window, let screen = window.screen, let connection else { return PictureMM() }
        return screen.pictureSizeMM(
            mode: mode, fit: VideoFit(name: connection.settings.videoFit),
            fullscreen: window.styleMask.contains(.fullScreen), window: window)
    }

    /// A session that runs its old screen's Native takes the new screen's, at that screen's
    /// exact rate (`EffectiveSettings.followedMode`), with the size its picture has there.
    /// Match window follows the window itself, and an All monitors session lays its other
    /// screens out from this mode: neither follows.
    private func followScreen() {
        guard let connection, let from = followed, let screen = window?.screen,
              !connection.settings.matchWindow, !connection.showsScreens else { return }
        let to = FollowedScreen(screen)
        followed = to
        screenLostAt = nil
        // A side of a split window asks its own part, and its follower hears the new screen.
        guard !split, matchFollower?.splitSized != true else { return }
        let settings = connection.settings
        let live = connection.currentMode()
        guard let mode = settings.followedMode(
            from: from.native, to: to.native, live: (live.width, live.height, live.refreshHz))
        else { return }
        connection.requestMode(
            width: mode.width, height: mode.height, refreshHz: mode.hz,
            view: settings.streamView(native: to.native, mode: mode),
            exactMilliHz: settings.streamRefreshMilliHz(nativeMilliHz: screen.refreshMilliHz),
            sizeMM: pictureSizeMM(mode: (mode.width, mode.height)))
    }

    /// A variable-refresh screen reports a range of valid frame intervals; a fixed screen's
    /// minimum and maximum are equal. nil is not adaptive.
    public static func isAdaptiveSync(_ screen: NSScreen?) -> Bool {
        guard let screen else { return false }
        return screen.maximumRefreshInterval - screen.minimumRefreshInterval > 0.001
    }

    /// macOS 26 stutters when a stream presents on an adaptive-sync panel (ProMotion included);
    /// macOS 27 does not. The stream-start notice fires only there, and never once muted.
    public static func warnsAboutVrr(osMajor: Int, adaptive: Bool, muted: Bool) -> Bool {
        osMajor == 26 && adaptive && !muted
    }

    /// The screen's refresh range and the step its interval moves in (0 = any interval).
    static func panelInfo(_ screen: NSScreen?) -> PanelInfo {
        guard let screen, screen.minimumRefreshInterval > 0, screen.maximumRefreshInterval > 0
        else { return PanelInfo(minHz: 0, maxHz: 0) }
        return PanelInfo(
            minHz: 1 / screen.maximumRefreshInterval, maxHz: 1 / screen.minimumRefreshInterval,
            granularity: screen.displayUpdateGranularity)
    }

    public override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        screenValuesStale = true
        layoutPresenter() // backing scale changed (e.g. moved to a non-retina display)
    }

    /// A new decoded size landed (a new-mode IDR after a resize, or the session's first frame): push
    /// it to the presenter's aspect-fit and re-layout NOW. A resize-END triggers no `layout()`, so
    /// this is what makes the metal sublayer track the new content aspect instead of stretching the
    /// new frame into the pre-resize box. A same-size repeat only ends a split's whole picture.
    /// Main thread.
    private func noteDecodedContentSize(width: Int, height: Int) {
        let contained = contain.active
        contain.decoded(width: UInt32(clamping: width), height: UInt32(clamping: height))
        let size = CGSize(width: width, height: height)
        guard size.width > 0, size.height > 0, size != lastDecodedContentSize else {
            if contained, !contain.active { layoutPresenter() }
            return
        }
        lastDecodedContentSize = size
        presenter.setContentSize(size)
        layoutPresenter()
    }

    /// How a frame fills this view: whole while a split's size is on its way, else the session's
    /// `videoFit`.
    private var fit: VideoFit {
        contain.active ? .fit : VideoFit(name: connection?.settings.videoFit)
    }

    /// The side asked for `width`×`height`, shown at `view`, because the window split or became
    /// whole: the picture shows whole until a frame at that size arrives or the ask times out.
    private func containUntil(
        _ width: UInt32, _ height: UInt32, _ view: (width: UInt32, height: UInt32)?
    ) {
        contain.steering(
            width: width, height: height, view: view, now: ProcessInfo.processInfo.systemUptime)
        containTimeout?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self, self.contain.active else { return }
            self.contain.tick(now: ProcessInfo.processInfo.systemUptime)
            if !self.contain.active { self.layoutPresenter() }
        }
        containTimeout = work
        // Just past `ResizeIndicator`'s 2.5 s timeout, counted from this steer.
        DispatchQueue.main.asyncAfter(deadline: .now() + 2.6, execute: work)
    }

    /// Stop pumping (≤ one poll timeout). Does not close the connection — that stays with
    /// whoever owns it (PunktfunkConnection.close() is safe alongside a draining pump). An
    /// input-only view keeps for its next connection whether this one had capture.
    public func stop() {
        let again = inputOnly && wantsCapture
        dropReturnCapture()
        if again { pendingAutoCapture = true }
        releaseCapture()
        removeMouseMonitor() // belt-and-suspenders: releaseCapture no-ops if not captured
        inputCapture?.stop()
        inputCapture = nil
        dragOut = nil
        screenWindows?.stop()
        screenWindows = nil
        presenter.stop()
        matchFollower = nil
        screenModeWork?.cancel()
        (screenModeWork, followed, screenLostAt) = (nil, nil, nil)
        lastDecodedContentSize = nil // the next session re-derives it from its first frame
        contain = ResizeIndicator()
        containTimeout?.cancel()
        presenter.fit = nil
        connection = nil
        // Per session: the next one must not wear this one's shapes.
        cursorChannel = CursorChannel()
        window?.invalidateCursorRects(for: self)
    }

    isolated deinit {
        removeMouseMonitor()
        appObservers.forEach(NotificationCenter.default.removeObserver(_:))
        windowObservers.forEach(NotificationCenter.default.removeObserver(_:))
        if let spaceObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(spaceObserver)
        }
        returnCaptureWork?.cancel()
        screenWindows?.stop()
        presenter.stop() // invalidate the display link + stop the pipeline if stop() was missed
    }
}
#endif
