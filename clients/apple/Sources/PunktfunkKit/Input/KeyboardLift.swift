// Keeps the host's pointer in view while a keyboard covers part of the picture.

import PunktfunkShared
import SwiftUI

/// How far one session's picture stands above its place. It moves only as far as the pointer needs,
/// and only between gestures.
@MainActor
public final class KeyboardLift: ObservableObject {
    /// The lift, in points.
    @Published public private(set) var height: CGFloat = 0
    /// The height the keyboard leaves free, from the top of the picture's view; infinite without one.
    var free = CGFloat.infinity { didSet { if free != oldValue { settle() } } }
    /// The top of the picture's view in the window, without the lift.
    var top: CGFloat = 0
    /// Fingers are on the picture. Once they lift, a second tap still finds it where the first did.
    var touched = false {
        didSet {
            guard touched != oldValue else { return }
            if touched { before = pointer }
            settle(after: TouchTuning.tapDragWindow)
        }
    }
    /// The place in the picture's pixels this device last sent the host's pointer to. nil until
    /// it sent one.
    var pointer: CGPoint?
    /// `pointer` as the fingers now down found it.
    private var before: CGPoint?
    /// Where the view shows the picture, and the view's pixels per point. nil while the picture has
    /// to stay in its place.
    var placed: (() -> (at: VideoPlacement, scale: CGFloat)?)? {
        didSet { pointer = nil }
    }
    private var settling: Task<Void, Never>?

    public init() {}

    /// The gesture under way opened the keyboard or the ring. The place that counts is the one
    /// touched before it.
    func disregardGesture() { pointer = before }

    /// Also asked for when the view or the picture changes its size.
    func settle(after delay: TimeInterval = 0) {
        settling?.cancel()
        guard !touched else { return }
        settling = Task {
            if delay > 0 { try? await Task.sleep(for: .seconds(delay)) }
            guard !Task.isCancelled else { return }
            if height != wanted { height = wanted }
        }
    }

    /// The lift that shows the pointer with some room around it, nearest to the one now. While the
    /// pointer is unknown, the picture's lowest row stands on the keyboard. In whole pixels, so the
    /// picture is not resampled.
    var wanted: CGFloat {
        guard free.isFinite, let (at, scale) = placed?() else { return 0 }
        let most = max(CGFloat(at.dstY + at.dstHeight) / scale - max(free, 0), 0)
        guard let pointer, free > 0 else { return (most * scale).rounded() / scale }
        let row = at.view(fromFrame: pointer).y / scale
        let room = free / 4
        let lift = min(max(height, row + room - free), row - room).clamped(to: 0...most)
        return (lift * scale).rounded() / scale
    }
}
