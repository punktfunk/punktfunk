package io.unom.punktfunk.models

import androidx.annotation.StringRes
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.GridView
import androidx.compose.material.icons.filled.Home
import androidx.compose.material.icons.filled.Settings
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.geometry.Rect
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.library.GameEntry
import io.unom.punktfunk.kit.security.HostPins
import io.unom.punktfunk.kit.security.KnownHost

/**
 * The touch shell's destinations: the hosts, their games, the settings. The stream is shown
 * full-screen, outside the bar.
 */
enum class Tab(@StringRes val label: Int, val icon: ImageVector) {
    Connect(R.string.hosts_tab, Icons.Filled.Home),
    Library(R.string.hosts_tab_library, Icons.Filled.GridView),
    Settings(R.string.hosts_tab_settings, Icons.Filled.Settings),
}

/**
 * A trust decision awaiting the user before a connect proceeds. [name] is the label to save the
 * host under. Trust-on-first-use ([Kind.TRUST_NEW]) is only ever offered when the host ADVERTISED
 * pair=optional; a pair=required host or a manually-typed/unknown-policy host is offered the
 * two ways in ([Kind.REQUEST_ACCESS]): a no-PIN "request access" connect the operator approves in
 * the host's console, or the SPAKE2 PIN ceremony ([Kind.PAIR]). A changed fingerprint forces
 * re-pairing by PIN ([Kind.FP_CHANGED]) — never a silent re-trust.
 */
data class PendingTrust(
    val host: String,
    val port: Int,
    val name: String,
    val advertisedFp: String?,
    val kind: Kind,
    /**
     * What the connect on the far side of this decision should carry — a `punktfunk://` link's
     * one-off preset and library id. A link to an unknown host goes through the confirmation
     * first, and the user's stated intent must survive that detour rather than being silently
     * dropped on the way to a plain desktop session.
     */
    val preset: String? = null,
    val launch: String? = null,
    /** Opened by a link: pairing on its way continues into the link's connect. */
    val fromLink: Boolean = false,
    /** Why this came to the PIN: the host's words or this app's, over the PIN field. */
    val said: String? = null,
    /**
     * The ML-DSA-87 pin beside [advertisedFp], from the same advert or link; null when that gave
     * none. For a host with no saved record only: a record's pin is never filled in from here.
     */
    val advertisedPq: String? = null,
) {
    /** The fingerprint to compare with the host's own ([HostPins.heldTo]); null when none is known. */
    val shownFp: String? get() = HostPins(advertisedFp.orEmpty(), advertisedPq.orEmpty()).heldTo.ifEmpty { null }

    enum class Kind { TRUST_NEW, FP_CHANGED, PAIR, REQUEST_ACCESS }
}

/**
 * A `punktfunk://` link that named a saved host by something GUESSABLE — its display name or its
 * address — instead of by its stable record id, waiting for the user's OK before it dials.
 *
 * MainActivity is exported with a BROWSABLE `punktfunk://` filter, so any app or web page can emit
 * `punktfunk://connect/Gaming%20PC?launch=steam:570`; guessing a label must not be enough to start
 * a stream and boot a game. A link that names the record id (the shortcuts this app emits) still
 * connects on its own. [preset] and [launch] are the link's, carried across the detour exactly as
 * [PendingTrust] carries them.
 */
data class PendingLinkConnect(
    val host: KnownHost,
    val preset: String? = null,
    val launch: String? = null,
    val asProfile: String? = null,
)

/**
 * A session that just opened, and the state its screen needs about it: a stream's, or a pad
 * session's ([padOnly]).
 *
 * [settings] is the settings the connect ACTUALLY used, resolved once at connect time — not
 * "whatever the settings store says now". Every post-connect read (the stats tier, the touch and
 * mouse models, the low-latency pipeline, rumble, SC2 capture) takes it, so the stream can never
 * disagree with the connect that produced it. [clipboardSync] comes from the host record, because
 * clipboard sync is a decision about that host rather than about this device.
 */
data class ActiveSession(
    val handle: Long,
    val settings: io.unom.punktfunk.Settings,
    val clipboardSync: Boolean,
    /**
     * The settings preset this session resolved, if any — shown on the stats overlay's first line
     * so "which preset am I on?" is answerable from inside the stream, as on the other clients.
     */
    val presetName: String? = null,
    /**
     * The stable id of the host being streamed, when it is a saved one — so a `punktfunk://` link
     * that arrives mid-stream can tell "this same host" (a no-op; the intent already focused us)
     * from "a different host" (a notice; a URL may never preempt a live session).
     */
    val hostId: String? = null,
    /**
     * This session was started by launching a title from [hostId]'s library, rather than by
     * connecting to the host's desktop.
     *
     * Decides where the client goes when the session ENDS: a title launched out of a library
     * belongs back in that library when its game exits — one press from the next one — not on the
     * host-selection screen. Only meaningful together with a
     * [io.unom.punktfunk.kit.SessionEndClass.GAME_EXITED] ending.
     */
    val launchedFromLibrary: Boolean = false,
    /**
     * Which of [hostId]'s shelves that library launch came off: the pinned host+preset card's
     * preset id (`client-settings-profiles.md` §5.2a), or null for the host's own tile. Carried
     * purely so the return trip above lands back on the SAME shelf — a player who launched from a
     * pinned card is still on that card when the game exits, and coming back to the host's
     * default shelf would silently change what the next title streams with.
     */
    val libraryPresetId: String? = null,
    /**
     * The launched title whose game is not up yet: the stream screen veils the picture with its
     * poster until the host reports the game running. Null for a desktop connect, a launcher tile
     * or a launch from the console shelf, which holds its own.
     */
    val launchHold: LaunchHold? = null,
    /**
     * The dial that started this session, for a redial after the connection is lost. Null in a pad
     * session, so nothing dials it again.
     */
    val redial: io.unom.punktfunk.DialSpec? = null,
    /** A redial of a lost session opened this one: a loss here keeps the chain's redial budget. */
    val redialed: Boolean = false,
    /** A pad session: this device's controllers go to the host and nothing comes back to show. */
    val padOnly: Boolean = false,
)

/**
 * A held launch: where to ask after it (the shelf's host, on the management lane) and the tile its
 * cover flies out of. [sourceRect] is in window coordinates and null when no usable frame was
 * recorded for the tile (`TileFrames.rect`).
 */
data class LaunchHold(
    val game: GameEntry,
    val address: String,
    val mgmtPort: Int,
    val pins: HostPins,
    val sourceRect: Rect? = null,
    val streamPort: Int = 0,
)

/**
 * The library shelf a finished game launch should return to: the saved host's id, and the pinned
 * preset card it was opened from (null = the host's own tile). One value rather than two parallel
 * ones, because a hostId that arrives without its preset is not "the same shelf" — it is the
 * default one wearing the same name.
 */
data class LibraryReturn(val hostId: String, val presetId: String? = null)
