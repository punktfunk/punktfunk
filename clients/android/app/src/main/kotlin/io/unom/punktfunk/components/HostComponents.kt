package io.unom.punktfunk.components

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.unom.punktfunk.ProfileArt
import io.unom.punktfunk.ProfileFace
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.firstLetter

/** Left-aligned section header above each block of the connect screen, set without letter spacing. */
@Composable
fun SectionLabel(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.primary,
        letterSpacing = 0.sp,
        modifier = Modifier.fillMaxWidth().padding(bottom = 8.dp),
    )
}

/** One row of a host card's long-press menu. [startsSection] draws a divider above it. */
data class HostMenuItem(
    val label: String,
    val startsSection: Boolean = false,
    val onClick: () -> Unit,
)

/** What a host's tile says about it. */
enum class HostTileState {
    /** The host answers and is paired: the brand fill. */
    Lit,

    /** The host doesn't answer: grey, its name in quieter ink. */
    Asleep,

    /** Found on the network, or not paired yet: a tinted outline. */
    Outline,
}

/** A saved host's state as one sentence: its card's second line and its page's subtitle. */
sealed interface HostLine {
    data object Connecting : HostLine
    data class Playing(val game: String) : HostLine
    data object Online : HostLine
    data object NotPaired : HostLine

    /** Offline, and a connect sends a Wake-on-LAN packet before it dials. */
    data object OfflineWakes : HostLine
    data object Offline : HostLine

    /** Joined through an invite: whether it is on shows only in the join. */
    data object ByInvite : HostLine
    data object InviteEnded : HostLine

    /**
     * What the host's tile says. [paired]: the record holds the host's fingerprint. Same rule as
     * `pf_client_core::host_status::Status::tile`.
     */
    fun tile(paired: Boolean): HostTileState = when {
        this == Offline || this == OfflineWakes || this == InviteEnded -> HostTileState.Asleep
        this == NotPaired || this == ByInvite || !paired -> HostTileState.Outline
        else -> HostTileState.Lit
    }

    @Composable
    fun text(): String = when (this) {
        Connecting -> stringResource(R.string.hostcard_status_connecting)
        is Playing -> stringResource(R.string.hostcard_status_playing, game)
        Online -> stringResource(R.string.hostcard_status_online)
        NotPaired -> stringResource(R.string.hostcard_status_not_paired)
        OfflineWakes -> stringResource(R.string.hostcard_status_offline_wakes)
        Offline -> stringResource(R.string.hostcard_status_offline)
        ByInvite -> stringResource(R.string.hostcard_by_invite)
        InviteEnded -> stringResource(R.string.join_ended)
    }

    companion object {
        /**
         * A saved host's sentence. [pinned]: the record holds the host's fingerprint. [wakes]:
         * auto-wake is on and a MAC is known. [inviteEnded]: whether the invite it is joined
         * through is over, null for a host without one.
         */
        fun of(
            pinned: Boolean,
            online: Boolean,
            connecting: Boolean,
            playing: String?,
            wakes: Boolean,
            inviteEnded: Boolean? = null,
        ): HostLine =
            when {
                connecting -> Connecting
                inviteEnded != null -> if (inviteEnded) InviteEnded else ByInvite
                online && !pinned -> NotPaired
                online && playing != null -> Playing(playing)
                online -> Online
                wakes -> OfflineWakes
                else -> Offline
            }
    }
}

/**
 * A host in two lines beside its tile: the name, then [status] with the preset chip at the line's
 * end. A discovered host (no [status]) has a dashed border, and its line is its [address]. The
 * text stands no taller than the tile, so the tile's inset is the same on three sides. A tap
 * connects, a long press opens [menuItems], and the info button opens the host page
 * ([onDetails]). A pinned card ([presetProminent]) is a shortcut and has no page.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun HostCard(
    name: String,
    /** A saved host's sentence; null for a discovered host. */
    status: HostLine?,
    /** OS-identity chain (mDNS `os` TXT / stored), drawn as the tile's mark. "" = the initial. */
    os: String = "",
    enabled: Boolean,
    onConnect: () -> Unit,
    onDetails: (() -> Unit)? = null,
    /** The record holds the host's fingerprint, so its tile can light. */
    paired: Boolean = false,
    /** A discovered host's `host:port`. */
    address: String? = null,
    /** A tap on the discovered host pairs before it connects: a lock and "Pairing required". */
    pairsFirst: Boolean = false,
    presetLabel: String? = null,
    presetProminent: Boolean = false,
    accent: Color? = null,
    menuItems: List<HostMenuItem> = emptyList(),
    /** The host Start in opens on: a star after its name. */
    isDefault: Boolean = false,
    /** The profile this device plays as on the host; drawn as a small face. */
    profileName: String? = null,
    profilePicture: String? = null,
    profileArt: ProfileArt? = null,
    /** The screen a connect gets when it is not the only screen: "Second screen", "Streams LG TV". */
    screenLine: String? = null,
) {
    // The default state layer is too faint for a D-pad across a room.
    var focused by remember { mutableStateOf(false) }
    var menu by remember { mutableStateOf(false) }
    val scheme = MaterialTheme.colorScheme
    val shape = RoundedCornerShape(CARD_RADIUS)
    val tile = status?.tile(paired) ?: HostTileState.Outline
    val dashed = status == null && !focused
    val moreLabel = stringResource(R.string.hostcard_more_a11y)
    Box {
        Surface(
            shape = shape,
            color = scheme.surfaceContainerHigh,
            border = when {
                focused -> BorderStroke(2.dp, scheme.primary)
                dashed -> null
                else -> BorderStroke(1.dp, scheme.outlineVariant)
            },
            modifier = Modifier
                .fillMaxWidth()
                .clip(shape)
                .then(if (dashed) Modifier.dashedOutline(scheme.outline, CARD_RADIUS) else Modifier)
                .onFocusChanged { focused = it.isFocused }
                .combinedClickable(
                    enabled = enabled,
                    onLongClickLabel = moreLabel.takeIf { menuItems.isNotEmpty() },
                    onLongClick = { if (menuItems.isNotEmpty()) menu = true },
                    onClick = onConnect,
                ),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.padding(start = CARD_PADDING, top = CARD_PADDING, bottom = CARD_PADDING, end = 4.dp),
            ) {
                Box {
                    HostTile(name, os, state = tile, connecting = status == HostLine.Connecting, size = CARD_TILE)
                    if (profileName != null) {
                        Box(Modifier.align(Alignment.TopEnd).offset(5.dp, (-5).dp)) {
                            ProfileFace(profileName, 20, picture = profilePicture, art = profileArt)
                        }
                    }
                }
                Spacer(Modifier.width(14.dp))
                Column(Modifier.weight(1f)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            name,
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.SemiBold,
                            // A host that doesn't answer steps back with its tile.
                            color = if (tile == HostTileState.Asleep) scheme.onSurfaceVariant else Color.Unspecified,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        if (isDefault) DefaultHostStar()
                    }
                    // One height with or without a chip or a lock: name and line stand the tile's height.
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.height(CARD_LINE),
                    ) {
                        if (status != null) {
                            HostStatusLine(status, detail = screenLine, modifier = Modifier.weight(1f))
                            // Whole: the preset says what a tap does, and the host page has the full status.
                            if (presetLabel != null) PresetChip(presetLabel, accent, prominent = presetProminent)
                        } else {
                            if (pairsFirst) {
                                Icon(
                                    Icons.Filled.Lock,
                                    contentDescription = null,
                                    tint = scheme.onSurfaceVariant,
                                    modifier = Modifier.size(14.dp),
                                )
                            }
                            val pairing = stringResource(R.string.hostcard_status_pairing_required)
                            Text(
                                if (pairsFirst) "$pairing · $address" else address.orEmpty(),
                                style = MaterialTheme.typography.bodyMedium,
                                color = scheme.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
                if (onDetails != null) {
                    IconButton(onClick = onDetails) {
                        Icon(
                            Icons.Outlined.Info,
                            contentDescription = stringResource(R.string.hostcard_details_a11y, name),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                } else {
                    Spacer(Modifier.width(10.dp))
                }
            }
        }
        DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
            menuItems.forEach { item ->
                if (item.startsSection) HorizontalDivider()
                DropdownMenuItem(
                    text = { Text(item.label) },
                    onClick = {
                        menu = false
                        item.onClick()
                    },
                )
            }
        }
    }
}

private val CARD_TILE = 48.dp
private val CARD_PADDING = 14.dp

/** The card's corners: the tile's plus the padding between the two, so the curves run parallel. */
private val CARD_RADIUS = CARD_TILE * TILE_ROUNDING + CARD_PADDING

/** Line two's height: name (24) and line fill the tile's 48, and the chip (22) fits. */
private val CARD_LINE = 24.dp

/** A 1 dp dashed outline inside corners of [radius]: a host not saved yet. */
private fun Modifier.dashedOutline(color: Color, radius: Dp) = drawWithContent {
    drawContent()
    val w = 1.dp.toPx()
    drawRoundRect(
        color,
        topLeft = Offset(w / 2, w / 2),
        size = Size(size.width - w, size.height - w),
        cornerRadius = CornerRadius(radius.toPx() - w / 2),
        style = Stroke(w, pathEffect = PathEffect.dashPathEffect(floatArrayOf(4.dp.toPx(), 3.dp.toPx()))),
    )
}

/** [status] as its sentence, then [detail] after a dot, which is cut first. A game up reads in green. */
@Composable
fun HostStatusLine(status: HostLine, modifier: Modifier = Modifier, detail: String? = null) {
    val words = status.text()
    Text(
        detail?.let { "$words · $it" } ?: words,
        style = MaterialTheme.typography.bodyMedium,
        color = if (status is HostLine.Playing) PRESENCE_ONLINE else MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = modifier,
    )
}

/**
 * The preset a card connects with. Quiet on a bound host's own card, where it says what a tap
 * does; filled on a pinned card, where the preset is why the card exists.
 */
@Composable
private fun PresetChip(label: String, accent: Color?, prominent: Boolean) {
    val tint = accent ?: MaterialTheme.colorScheme.primary
    Row(
        modifier = Modifier
            .clip(RoundedCornerShape(50))
            .background(tint.copy(alpha = if (prominent) 0.24f else 0.12f))
            .padding(horizontal = 9.dp, vertical = 3.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(7.dp).clip(CircleShape).background(tint))
        Spacer(Modifier.width(6.dp))
        Text(
            label,
            style = MaterialTheme.typography.labelMedium,
            fontWeight = if (prominent) FontWeight.Bold else FontWeight.Medium,
            color = tint,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/** Fixed, not the theme's primary: Material You may seed a green that would then mean nothing. */
internal val PRESENCE_ONLINE = Color(0xFF4ADE80)

/** A tile's corner radius as a share of its side. */
private const val TILE_ROUNDING = 0.27f

/**
 * The host's squared tile in its [state]'s colours: its OS mark when [os] resolves to one we
 * ship, else its initial. [connecting] spins in the mark's place.
 */
@Composable
fun HostTile(
    name: String,
    os: String,
    modifier: Modifier = Modifier,
    state: HostTileState = HostTileState.Lit,
    connecting: Boolean = false,
    size: Dp = 48.dp,
) {
    val scheme = MaterialTheme.colorScheme
    val shape = RoundedCornerShape(size * TILE_ROUNDING)
    val (fill, ink) = when (state) {
        HostTileState.Lit -> scheme.primaryContainer to scheme.onPrimaryContainer
        HostTileState.Asleep -> scheme.surfaceContainerHighest to scheme.onSurfaceVariant
        HostTileState.Outline -> scheme.primary.copy(alpha = 0.14f) to scheme.primary
    }
    Box(
        modifier = modifier
            .size(size)
            .clip(shape)
            .background(fill)
            .then(
                if (state == HostTileState.Outline) Modifier.border(1.dp, scheme.primary.copy(alpha = 0.45f), shape) else Modifier,
            ),
        contentAlignment = Alignment.Center,
    ) {
        val osIcon = resolveOsIcon(os)
        when {
            connecting -> CircularProgressIndicator(Modifier.size(size * 0.45f), color = ink, strokeWidth = 2.dp)
            osIcon != null -> Icon(osIcon, contentDescription = os, modifier = Modifier.size(size * 0.5f), tint = ink)
            else -> Text(
                name.trim().takeIf { it.isNotEmpty() }?.let(::firstLetter) ?: "?",
                style = if (size >= 64.dp) MaterialTheme.typography.headlineSmall else MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.Bold,
                color = ink,
            )
        }
    }
}

/** The default host's mark: a star after its name. */
@Composable
private fun DefaultHostStar() {
    Icon(
        Icons.Filled.Star,
        contentDescription = stringResource(R.string.hostcard_default_host),
        tint = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(start = 6.dp).size(14.dp),
    )
}

/** Shown when there are no saved or discovered hosts. */
@Composable
fun EmptyHostsState() {
    Column(
        modifier = Modifier.fillMaxWidth().padding(vertical = 56.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(stringResource(R.string.hosts_empty_title), style = MaterialTheme.typography.titleMedium)
        Spacer(Modifier.height(8.dp))
        Text(
            stringResource(R.string.hosts_empty_body),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
    }
}
