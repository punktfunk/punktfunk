package io.unom.punktfunk.kit

/**
 * The touch contacts and the rotation that one wire pad holds on the host. The host keeps both as
 * state: a contact stays down until its lift goes out, and the last rotation rate keeps turning
 * until a newer sample, or until the host's own watchdog ends it after 100 ms of silence.
 *
 * While [masked] is true no contact and no motion sample goes out. The mask alone settles nothing:
 * whoever sets it calls [release] afterwards. Samples come from the capture links' and the sensors'
 * threads. The lock keeps a sample that was let through from reaching the wire after [release].
 */
internal class PadTouchMotion(
    private val masked: () -> Boolean,
    private val sendTouch: (finger: Int, active: Boolean, x: Int, y: Int) -> Unit,
    private val sendMotion: (gyro: IntArray, accel: IntArray) -> Unit,
) {
    /** Each contact down on the host: the finger and its last x/y. */
    private val contacts = HashMap<Int, Pair<Int, Int>>()

    /** The acceleration of the last sample sent. */
    private val lastAccel = IntArray(3)

    /** The last sample sent carries a rotation rate other than zero. */
    private var turning = false

    /** One contact's place, or its lift. A lift of a contact the host does not hold sends nothing. */
    @Synchronized
    fun touch(finger: Int, active: Boolean, x: Int, y: Int) {
        if (active) {
            if (masked()) return
            contacts[finger] = x to y
        } else if (contacts.remove(finger) == null) {
            return
        }
        sendTouch(finger, active, x, y)
    }

    /** One motion sample. */
    @Synchronized
    fun motion(gyro: IntArray, accel: IntArray) {
        if (masked()) return
        accel.copyInto(lastAccel)
        turning = gyro.any { it != 0 }
        sendMotion(gyro, accel)
    }

    /**
     * Lift every contact and stop the rotation. The stop repeats the last acceleration: zero there
     * would read as free fall.
     */
    @Synchronized
    fun release() {
        for ((finger, at) in contacts) sendTouch(finger, false, at.first, at.second)
        contacts.clear()
        if (turning) sendMotion(IntArray(3), lastAccel)
        turning = false
    }
}
