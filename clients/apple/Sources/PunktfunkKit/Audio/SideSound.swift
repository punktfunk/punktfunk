// What the sides of a split Mac window (CONTEXT.md, *Side*) decide about sound: which side keeps
// the microphone, and how far each side's sound leans toward its part. The rules are
// pf-client-core's `sides::stream`, over the console's C ABI.

import PunktfunkCore

public enum SideSound {
    /// The side that keeps the microphone (`mic_taker`), from each side's microphone open last
    /// time (`was`) and now (`now`), in the board's order: the last side whose microphone opened.
    /// Nil: none opened, and every open one stays.
    public static func micTaker(was: [Bool], now: [Bool]) -> Int? {
        func bits(_ open: [Bool]) -> UInt32 {
            open.prefix(32).enumerated().reduce(0) { $0 | ($1.element ? 1 << UInt32($1.offset) : 0) }
        }
        let count = UInt32(min(was.count, now.count, 32))
        let taker = punktfunk_sides_mic_taker(bits(was), bits(now), count)
        return taker < 0 ? nil : Int(taker)
    }

    /// The stereo gains of a side `partWidth` wide at `partX` in a `width`-wide window
    /// (`side_lean`, then `lean_gains`). A side across the whole width plays both whole.
    public static func leanGains(
        partX: UInt32, partWidth: UInt32, width: UInt32
    ) -> (left: Float, right: Float) {
        let g = punktfunk_sides_lean_gains(partX, partWidth, width)
        return (g.left, g.right)
    }
}
