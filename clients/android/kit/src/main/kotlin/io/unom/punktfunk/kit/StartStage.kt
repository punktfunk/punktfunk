package io.unom.punktfunk.kit

/**
 * What the host waits on before a session's first picture: the core's `StartStage`, read with
 * [NativeBridge.nativeStartStatus]. Ordinals are the wire bytes: append only.
 */
enum class StartStage {
    /** Starting, with nothing more to say. Also the value for a byte this build doesn't know. */
    STARTING,

    /** The host closes the Steam on its own screen to start one for this stream. */
    CLOSING_STEAM,
    STARTING_STEAM,

    /** Steam downloads an update before it starts, with a percent when the host knows it. */
    UPDATING_STEAM,
    INSTALLING_STEAM_UPDATE;

    companion object {
        /** The stage in bits 0–7 of [packed], as [NativeBridge.nativeStartStatus] returns it. */
        fun of(packed: Int): StartStage = entries.getOrNull(packed and 0xFF) ?: STARTING
    }
}

/**
 * The waiting screen's line for [packed] ([NativeBridge.nativeStartStatus]): the stage, and the
 * percent in bits 8–15, `255` when the host cannot tell. Null for [StartStage.STARTING], which has
 * no words of its own.
 */
fun startLine(packed: Int): Say? {
    val percent = (packed shr 8 and 0xFF).takeIf { it != 0xFF }
    return when (StartStage.of(packed)) {
        StartStage.STARTING -> null
        StartStage.CLOSING_STEAM -> say(R.string.dial_start_closing_steam)
        StartStage.STARTING_STEAM -> say(R.string.dial_start_steam)
        StartStage.UPDATING_STEAM ->
            percent?.let { say(R.string.dial_start_steam_updating_percent, it) }
                ?: say(R.string.dial_start_steam_updating)
        StartStage.INSTALLING_STEAM_UPDATE -> say(R.string.dial_start_steam_installing)
    }
}
