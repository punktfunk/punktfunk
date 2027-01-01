// Match-window resize follower: the client half of a mid-stream mode switch.
//
// The presenting view feeds this its PHYSICAL-PIXEL size on every layout; it debounces to
// resize-end, spaces requests ≥ 1 s apart, and asks the connection to switch the host's virtual
// display + encoder to match (`PunktfunkConnection.requestMode`) — so a windowed macOS session or
// an iPad Stage Manager / Split View scene streams native-resolution pixels instead of scaling.
// Above 1x render scale the window's own pixels ride along as the view. The decode/present side
// needs nothing: VideoToolbox recreates its session on the keyframe-derived format-description
// change (the first new-mode AU is an IDR with fresh parameter sets).
//
// The trigger discipline is the shared cross-client one (mirrors pf-presenter's
// `resize_decision`): debounce to resize-end; ≥ 1 s between requests; skip a size and view equal to
// the live ones; and skip an ask equal to the last one sent — which both stops re-asking a rejected
// size and keeps a host-side rollback (accepted, rebuild failed, corrective ack restored the old
// mode) from looping request → rollback → request. A layout at the window size already fed asks
// nothing, so a mode picked by hand stays until the window changes. A stream that moved to a
// desktop asks once more (`follow`). The size is `RenderScale.apply`'s: rounded DOWN to even (the
// host rejects odd dimensions), ≥ 320×200, within the codec ceiling. A clamped mode still moves its
// view.
//
// A side of a split Mac window (CONTEXT.md, *Side*) asks for its own pixels whatever the setting
// says, and for the size it streams at alone once the window is whole again. Which size a side
// asks is pf-client-core's `side_ask`, over `punktfunk_sides_ask`.

import Foundation
import PunktfunkCore
import PunktfunkShared

/// The pure, side-effect-free core of the Match-window trigger — so the skip discipline is
/// unit-tested without a live connection or a UI (`MatchWindowTests`).
public enum MatchWindow {
    /// Whether to request `target` now (the debounce has already settled; spacing is the caller's
    /// timer): `nil` to skip — equal to the live mode and view, or to the last ask sent (a
    /// rejected size / a host rollback must not loop). `target` is expected host-valid already
    /// (`RenderScale.apply`).
    public static func request(
        target: Ask, current: Ask, lastRequested: Ask?
    ) -> Ask? {
        if target == current || target == lastRequested { return nil }
        return target
    }

    /// The size a stream shown at `px` physical pixels asks for (`side_ask`): `px` at
    /// `renderScale` while the window is `split` or `matchWindow` follows it, `alone` once a
    /// split sized it (`splitSized`) and the window is whole again, else nil.
    public static func sideAsk(
        split: Bool, matchWindow: Bool, splitSized: Bool,
        px: (width: Int, height: Int), alone: (width: UInt32, height: UInt32),
        renderScale: Double, maxDimension: Int
    ) -> Ask? {
        let a = punktfunk_sides_ask(
            split, matchWindow, splitSized, UInt32(clamping: px.width), UInt32(clamping: px.height),
            alone.width, alone.height, renderScale, UInt32(clamping: maxDimension))
        guard a.asks else { return nil }
        let view = a.view_width == 0 ? nil : (width: a.view_width, height: a.view_height)
        return Ask((a.width, a.height), view: view)
    }

    /// A mode ask: its size and the view it is shown at, `0×0` for the mode itself.
    public struct Ask: Equatable, Sendable {
        public var width: UInt32
        public var height: UInt32
        public var viewWidth: UInt32 = 0
        public var viewHeight: UInt32 = 0

        public init(
            _ size: (width: UInt32, height: UInt32),
            view: (width: UInt32, height: UInt32)? = nil
        ) {
            width = size.width
            height = size.height
            viewWidth = view?.width ?? 0
            viewHeight = view?.height ?? 0
        }
    }
}

/// A Match-window resize toward a mode, with the view it is shown at above 1x render scale.
public typealias ResizeTarget = (
    _ width: UInt32, _ height: UInt32, _ view: (width: UInt32, height: UInt32)?
) -> Void

/// Owns the debounce timer + serialization state and drives `PunktfunkConnection.requestMode` from
/// the stream view's layout callbacks. Main-actor: the views feed it on the main thread and it reads
/// the connection's live mode there. Follows the window per session from the `matchWindow`
/// setting, and a side of a split window always.
@MainActor
public final class MatchWindowFollower {
    private weak var connection: PunktfunkConnection?
    /// Quiet time after the last size event before requesting (Win32 gets `WM_EXITSIZEMOVE` for
    /// free; we debounce). The other clients use the same two numbers.
    private let debounce: TimeInterval = 0.4
    /// Floor between accepted requests (a full host pipeline rebuild each).
    private let minSpacing: TimeInterval = 1.0
    /// Render-scale multiplier applied to the live window size before it's requested, so the
    /// match-window path supersamples/undersamples exactly like the fixed-mode connect. 1.0 = the
    /// window's native pixels. `maxDimension` is the codec's per-axis ceiling.
    private let renderScale: Double
    private let maxDimension: Int
    private var enabled: Bool
    /// The size the stream asks for alone: the mode it connected at.
    private let alone: (width: UInt32, height: UInt32)
    /// The window shows more than this stream's side. Set by the stream view. A change asks again
    /// at the next layout.
    public var split = false {
        didSet { if split != oldValue { lastSize = nil } }
    }
    /// A split asked this stream for its side's size, so the whole window asks `alone` again.
    public private(set) var splitSized = false

    private var work: DispatchWorkItem?
    private var pendingSize: (width: Int, height: Int)?
    private var lastRequested: MatchWindow.Ask?
    /// The last size `noteSize` was fed, which asks nothing again. Nil: the next one asks.
    private var lastSize: (width: Int, height: Int)?
    /// The view the host scales the live mode to, as this side last asked it.
    private var liveView: (width: UInt32, height: UInt32)?
    /// `systemUptime` of the last request, so a wall-clock step never stretches the spacing.
    private var lastRequestAt: TimeInterval?
    /// The last size we reported via [`onResizeTarget`] — dedups the per-layout stream of a drag so
    /// the UI is notified once per distinct target, and reset to `nil` when the window is back in
    /// sync with the live mode (so a later resize re-reports).
    private var lastSteered: (width: UInt32, height: UInt32)?

    /// Fired (on the main actor) the instant the window starts differing from the live mode — i.e.
    /// a resize is under way and a `Reconfigure` for `(width, height)`, shown at `view`, is
    /// imminent. Drives the resize overlay's INSTANT feedback (blur + spinner) BEFORE the debounced
    /// request leaves; the overlay clears when a decoded frame reaches the mode or the view (or on
    /// a timeout). Deduped per target.
    public var onResizeTarget: ResizeTarget?

    /// The refresh to ask for along with a size; nil keeps the live one. A foldable's two screens
    /// can run at different rates, and a session streaming the native rate follows the screen.
    /// While it answers what it did last, the live rate stays: it may be one picked by hand.
    public var refreshHz: (() -> UInt32?)? {
        didSet { lastRefreshHz = refreshHz?() }
    }
    private var lastRefreshHz: UInt32?

    /// The size the picture has on the glass once it shows a mode, with the monitor it is on,
    /// zero for glass of no known size. A resized window is another size, and the host scales
    /// its desktop for it. Unset, a request names no size.
    public var sizeMM: ((_ width: UInt32, _ height: UInt32) -> PictureMM)?

    public init(
        connection: PunktfunkConnection,
        enabled: Bool,
        renderScale: Double = 1.0,
        maxDimension: Int = 8192
    ) {
        self.connection = connection
        self.liveView = connection.connectView
        self.enabled = enabled
        self.renderScale = RenderScale.sanitize(renderScale)
        self.maxDimension = maxDimension
        alone = (connection.width, connection.height)
    }

    /// The host-valid mode, and the view beside it above 1x, that a view of `px` physical pixels
    /// asks for now; nil asks nothing (`MatchWindow.sideAsk`).
    private func ask(widthPx: Int, heightPx: Int) -> MatchWindow.Ask? {
        MatchWindow.sideAsk(
            split: split, matchWindow: enabled, splitSized: splitSized,
            px: (widthPx, heightPx), alone: alone, renderScale: renderScale,
            maxDimension: maxDimension)
    }

    /// Turn following on/off live. Off cancels a pending request; on forgets the last request, since
    /// something else (an external monitor) may have moved the mode away from it meanwhile.
    public func setEnabled(_ on: Bool) {
        enabled = on
        if on {
            lastRequested = nil
            lastSize = nil
        } else {
            work?.cancel()
            work = nil
            pendingSize = nil
            lastSteered = nil
        }
    }

    /// Feed the presenting view's current PHYSICAL-PIXEL size (its `bounds` × the backing/display
    /// scale). Called from every layout pass; coalesced by the debounce so a drag-resize sends one
    /// request at its end, never one per frame. A frame of a new size lays the view out too, and
    /// that pass asks nothing: the window is the size already fed.
    public func noteSize(widthPx: Int, heightPx: Int) {
        if let last = lastSize, last == (widthPx, heightPx) { return }
        lastSize = (widthPx, heightPx)
        guard let target = ask(widthPx: widthPx, heightPx: heightPx) else { return }
        pendingSize = (widthPx, heightPx)
        schedule()
        reportSteering(target)
    }

    /// The stream moved to `compositor`: forget the last ask, and ask a desktop for the view's
    /// size again, which Game Mode may have refused. Game Mode starts at the size last asked, or
    /// keeps its own, so arriving there asks nothing and no resize shows. A window resized there
    /// asks.
    public func follow(_ compositor: PunktfunkConnection.Compositor) {
        lastRequested = nil
        lastSteered = nil
        guard !compositor.isGameMode, let size = lastSize else { return }
        lastSize = nil
        noteSize(widthPx: size.width, heightPx: size.height)
    }

    /// Report the resize overlay's START signal (deduped): the moment the normalized window size
    /// differs from the live mode we're steering toward a new size. No connection / no negotiated
    /// mode yet → nothing to compare against, skip.
    private func reportSteering(_ target: MatchWindow.Ask) {
        guard let connection else { return }
        let mode = connection.currentMode()
        guard mode.width > 0, mode.height > 0 else { return }
        if target.width == mode.width, target.height == mode.height {
            lastSteered = nil // back in sync — a later change re-reports
            return
        }
        if lastSteered?.width == target.width, lastSteered?.height == target.height { return }
        lastSteered = (target.width, target.height)
        let view = target.viewWidth == 0 ? nil : (width: target.viewWidth, height: target.viewHeight)
        onResizeTarget?(target.width, target.height, view)
    }

    private func schedule() {
        work?.cancel()
        let item = DispatchWorkItem { [weak self] in self?.fire() }
        work = item
        DispatchQueue.main.asyncAfter(deadline: .now() + debounce, execute: item)
    }

    private func fire() {
        guard let connection, let size = pendingSize else { return }
        // ≥ 1 s spacing: a request went out recently → re-arm the debounce and retry later rather
        // than fire early (keeps at most ~one request outstanding — the accept ack round-trips in
        // milliseconds, ahead of the host's rebuild).
        if let last = lastRequestAt, ProcessInfo.processInfo.systemUptime - last < minSpacing {
            schedule()
            return
        }
        let mode = connection.currentMode()
        pendingSize = nil
        guard let target = ask(widthPx: size.width, heightPx: size.height),
              let req = MatchWindow.request(
                target: target,
                current: MatchWindow.Ask((mode.width, mode.height), view: liveView),
                lastRequested: lastRequested)
        else { return }
        let view = req.viewWidth == 0 ? nil : (width: req.viewWidth, height: req.viewHeight)
        // Match window follows size. The rate rides along only where the screen's own changed.
        let screenHz = refreshHz?()
        let hz = screenHz == lastRefreshHz ? mode.refreshHz : screenHz ?? mode.refreshHz
        lastRefreshHz = screenHz
        connection.requestMode(
            width: req.width, height: req.height, refreshHz: hz,
            view: view, sizeMM: sizeMM?(req.width, req.height))
        lastRequested = req
        liveView = view
        lastRequestAt = ProcessInfo.processInfo.systemUptime
        if split || splitSized { splitSized = split }
    }
}
