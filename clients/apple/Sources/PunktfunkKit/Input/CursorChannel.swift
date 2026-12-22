// The host pointer as the cursor planes forward it: whether this session draws it, the shapes and
// the state received, and what the host was last told about who draws. The Mac's stream view steps
// it. Pure, with the shape type left to the view, so `swift test` runs its rules.

struct CursorChannel<Shape> {
    /// The host forwards the pointer now, so the view draws it.
    private(set) var on = false
    private var state: PunktfunkConnection.CursorStateEvent?
    private var shapes: [UInt32: Shape] = [:]
    /// The last shape worn. State is a datagram and can name a serial before the reliable stream
    /// brings its bitmap: the view keeps this shape through that gap, so the pointer never blinks
    /// out.
    private var worn: Shape?
    /// Who draws, as last told to the host; nil while the host has not been told.
    private var toldClientDraws: Bool?

    /// Takes the host's answer at session start and after every change of its capabilities.
    /// While it forwards, the host composites the pointer until told otherwise, so what it was
    /// told is forgotten. The shapes and the state go when it stops and are empty when it starts;
    /// they stay while it forwards on, since the host does not send them again.
    mutating func follow(granted: Bool) {
        if !granted || !on { self = Self() }
        on = granted
        toldClientDraws = nil
    }

    /// Keeps a forwarded shape. True when it is the one the pointer wears now. While the channel is
    /// off, a shape is left over from the compositor the stream left, so it is dropped.
    mutating func store(_ shape: Shape, serial: UInt32) -> Bool {
        guard on else { return false }
        if shapes.count >= 64 { shapes.removeAll() } // a host that never repeats a serial
        shapes[serial] = shape
        return state?.serial == serial
    }

    /// Takes the newest state. True when the pointer looks different for it. Dropped while the
    /// channel is off, as a shape is.
    mutating func note(_ new: PunktfunkConnection.CursorStateEvent) -> Bool {
        guard on else { return false }
        defer { state = new }
        return state?.visible != new.visible || state?.serial != new.serial
    }

    /// The shape the pointer wears; nil while the host's pointer is hidden, or none was seen, or
    /// the host does not forward it.
    mutating func shape() -> Shape? {
        guard on, let state, state.visible, let shape = shapes[state.serial] ?? worn else { return nil }
        worn = shape
        return shape
    }

    /// Whether the host must hear that this client draws the pointer, or does not: only while it
    /// forwards, and only when that differs from what it was last told.
    mutating func tells(clientDraws: Bool) -> Bool {
        guard on, toldClientDraws != clientDraws else { return false }
        toldClientDraws = clientDraws
        return true
    }
}
