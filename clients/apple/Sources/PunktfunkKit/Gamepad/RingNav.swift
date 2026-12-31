/// What a pad does to the in-stream quick-action ring while the ring owns the pad
/// (design/touch-client-overlay.md §2.6): the D-pad steps the highlight, the left stick aims it,
/// A fires it, B backs out, Y returns the highlight to the centre, and the shoulders turn the
/// menu's tabs. X does nothing on the ring; the map of the sides, which takes the pad the same way,
/// closes a side with it.
public enum RingNav: Sendable, Equatable {
    case up, down, left, right, confirm, back, centre, tertiary
    case previousTab, nextTab
    /// The left stick's 60° sector: slot `k` clockwise from 12 o'clock, `nil` back at neutral.
    /// A dial follows the thumb — stepping one disc per push is the thing it must not do.
    case sector(Int?)
    /// One step of a Siri Remote swipe, by its sector. Unlike the stick's, two alike are two moves.
    case swipe(Int?)
}
