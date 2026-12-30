package io.unom.punktfunk.kit

/**
 * One pad's left stick over the open ring. The stick AIMS: its sector is the slot, so the ring
 * follows the thumb the way a weapon wheel does, and the D-pad is what steps disc by disc. Each
 * pad keeps its own sector, so a second pad at rest never pulls the ring back to its centre.
 */
internal class RingAim {
    /** The sector the stick last resolved to ([GamepadRouter.ringSector]). A capture link moves
     *  it on its own thread; the main thread resets it. */
    @Volatile
    private var sector: Int? = null

    fun reset() {
        sector = null
    }

    /** The stick at [x] and [y], -1..1 with +y down: what the ring is told, neutral included.
     *  Null while the sector stays. */
    fun to(x: Float, y: Float): RingNav.Sector? {
        val now = GamepadRouter.ringSector(x, y, sector)
        if (now == sector) return null
        sector = now
        return RingNav.Sector(now)
    }
}
