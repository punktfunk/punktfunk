package io.unom.punktfunk.kit

/**
 * The pending output reports for a captured controller: a bounded FIFO in which a newer report
 * replaces a pending one of the same kind. [T] is what one write carries: the bytes on USB, the
 * bytes and their characteristic on BLE. Reports wait here because one USB transfer, or one GATT
 * operation, is in flight at a time.
 *
 * The caller names the kind by a [key][offer]. The report's id can't: every DualSense output report
 * has the same id and differs in its valid flags, so an id would let a rumble replace a lightbar.
 * Two reports share a key only if the newer one sets every field that the older one sets.
 *
 * A report without a key ([NO_COALESCE]) is a one-shot: nothing replaces it. A full queue drops
 * its oldest report with a key first, and a one-shot only when it holds nothing else. A captured
 * Sony pad has fewer keys than [CAP], so its queue never fills.
 *
 * Thread-safe: offered by the feedback threads, drained by whichever thread submits the next write.
 */
internal class OutReportQueue<T>(private val cap: Int = CAP) {
    private class Entry<T>(val key: Int, val data: T)

    private val items = ArrayDeque<Entry<T>>()

    /**
     * Queue [data] for submission. [key] is [NO_COALESCE] for a one-shot, or the report's kind:
     * [data] then takes the place of the pending report with that key. Where a later report sets
     * some of the same fields ([sharesFields]), [data] goes to the end instead, so that its values
     * stay the last ones written.
     *
     * Returns false only if the report had to be dropped outright — the caller can then treat the
     * write as failed rather than assuming it is on its way.
     */
    fun offer(data: T, key: Int = NO_COALESCE): Boolean = synchronized(items) {
        if (key != NO_COALESCE) {
            val at = items.indexOfFirst { it.key == key }
            if (at >= 0) {
                // In place, or a kind that changes faster than the queue drains would move back
                // each time and never go out.
                if ((at + 1 until items.size).none { sharesFields(items[it].key, key) }) {
                    items[at] = Entry(key, data)
                    return true
                }
                items.removeAt(at)
            }
        }
        if (items.size >= cap) {
            val victim = items.indexOfFirst { it.key != NO_COALESCE }
            if (victim >= 0) {
                items.removeAt(victim)
            } else if (key != NO_COALESCE) {
                // Nothing coalescable to sacrifice and this report is itself replaceable — drop it
                // rather than a one-shot that will never come again.
                return false
            } else {
                items.removeFirst()
            }
        }
        items.addLast(Entry(key, data))
        return true
    }

    /** The next report to submit, or null when nothing is pending. */
    fun poll(): T? = synchronized(items) { items.removeFirstOrNull()?.data }

    fun clear() = synchronized(items) { items.clear() }

    val size: Int get() = synchronized(items) { items.size }

    companion object {
        /** This report is a one-shot: never superseded, evicted only as a last resort. */
        const val NO_COALESCE = 0

        /** Motor levels. A DualShock 4's report sets the motors and the lightbar together, so
         *  both of its kinds use this key. */
        const val KEY_RUMBLE = 1

        // A DualSense's other kinds. 2 is the lizard-mode key of [Sc2BleLink].
        const val KEY_LIGHTBAR = 3
        const val KEY_PLAYER_LEDS = 4
        const val KEY_MIC_LED = 5
        private const val KEY_TRIGGER_L2 = 6
        private const val KEY_TRIGGER_R2 = 7
        private const val KEY_AUDIO_CTL = 0x100

        /** The wire flags that name the volumes and the route an audio-control report sets. */
        private const val AUDIO_FIELDS = 0x1E

        /** The effect of one trigger, by [which] as [DsDevice.ds5TriggerReport] reads it. A report
         *  for one side leaves the other side's effect alone. */
        fun triggerKey(which: Int): Int = if (which == 1) KEY_TRIGGER_R2 else KEY_TRIGGER_L2

        /** An audio-control report, by the fields its [flags] make valid: one that sets the route
         *  does not replace one that sets a volume. */
        fun audioCtlKey(flags: Int): Int = KEY_AUDIO_CTL or (flags and AUDIO_FIELDS)

        /** Whether reports of two different kinds set a field in common. Only audio-control
         *  reports do. */
        private fun sharesFields(a: Int, b: Int): Boolean =
            a and b and KEY_AUDIO_CTL != 0 && a and b and AUDIO_FIELDS != 0

        /** Deep enough to absorb a burst, small enough that a stalled device cannot bloat us. */
        const val CAP = 32
    }
}
