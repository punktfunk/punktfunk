package io.unom.punktfunk.kit

/**
 * What a captured Sony pad says about itself, as [NativeBridge.nativeSendPadStatus] takes it: the
 * [battery] in percent and the [flags] below, whose values are those of core's `PadStatus`.
 */
data class PadStatus(val battery: Int, val flags: Int) {
    companion object {
        /** Headphones sit in the pad's jack. */
        const val HEADPHONES = 0x01

        /** The headset in the pad's jack has a microphone. */
        const val HEADSET_MIC = 0x02

        /** The pad's microphone is muted. */
        const val MIC_MUTED = 0x04

        /** The battery is charging. */
        const val CHARGING = 0x08

        /** A cable powers the pad. */
        const val WIRED = 0x10

        private const val INPUT_ID = 0x01

        /**
         * The status in one USB input report, or null for any other report and for a battery byte
         * that names no level (a charge fault). [micMuted] is the caller's: it owns the mute.
         *
         * Always [WIRED], because the report came over a cable. A DualSense's own USB-power bit
         * stays clear on a phone that charges it. A DualShock 4 reports its battery only.
         */
        fun fromUsbReport(
            model: DsDevice.Model,
            report: ByteArray,
            len: Int,
            micMuted: Boolean,
        ): PadStatus? {
            val ds4 = model == DsDevice.Model.DUALSHOCK4
            // DualSense: power byte 53, plug byte 54. DualShock 4: power byte 30.
            val power = if (ds4) 30 else 53
            if (len < power + 2 || report[0].toInt() != INPUT_ID) return null
            val level = report[power].toInt() and 0x0F
            val state = (report[power].toInt() and 0xFF) shr 4
            val full: Boolean
            val charging: Boolean
            var plugs = 0
            if (ds4) {
                // Bit 4 is the cable; on a cable, level 11 is full.
                val cable = state and 0x01 != 0
                full = cable && level == 11
                charging = cable && level <= 10
            } else {
                // 0 discharging, 1 charging, 2 full. Anything else is a fault.
                if (state > 2) return null
                full = state == 2
                charging = state == 1
                plugs = report[power + 1].toInt() and (HEADPHONES or HEADSET_MIC)
            }
            if (level > 10 && !full) return null
            return PadStatus(
                // A level is a tenth of the charge; its middle stands for it.
                battery = if (full) 100 else (level * 10 + 5).coerceAtMost(100),
                flags = WIRED or plugs or
                    (if (charging) CHARGING else 0) or
                    (if (micMuted) MIC_MUTED else 0),
            )
        }
    }
}

/**
 * Says when a pad's [PadStatus] goes out: when it changed, once more [CONFIRM_MS] later, and then
 * every [REPEAT_MS]. A datagram can be lost, and the host forgets a pad's status with each of the
 * removals a pad sends for 200 ms after it is plugged in again on its index. One per wire pad,
 * used on one thread.
 */
internal class PadStatusGate {
    private var sent: PadStatus? = null
    private var sentAt = 0L
    private var confirmed = false

    /** Whether [status] goes out at [nowMs], a monotonic time. A true counts as sent. */
    fun due(status: PadStatus, nowMs: Long): Boolean {
        val same = status == sent
        if (same && nowMs - sentAt < (if (confirmed) REPEAT_MS else CONFIRM_MS)) return false
        confirmed = same
        sent = status
        sentAt = nowMs
        return true
    }

    companion object {
        const val CONFIRM_MS = 1_000L
        const val REPEAT_MS = 15_000L
    }
}
