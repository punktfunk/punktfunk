package io.unom.punktfunk

import android.util.Log
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import coil3.ImageLoader
import coil3.compose.AsyncImage
import io.unom.punktfunk.kit.ListedProfile
import io.unom.punktfunk.kit.ProfilePick
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.Say
import io.unom.punktfunk.kit.SeatGate
import io.unom.punktfunk.kit.UnlockChallenge
import io.unom.punktfunk.kit.UnlockNeed
import io.unom.punktfunk.kit.initials
import io.unom.punktfunk.kit.library.MgmtReply
import io.unom.punktfunk.kit.library.mgmtBase
import io.unom.punktfunk.kit.library.mgmtCall
import io.unom.punktfunk.kit.pickerDecision
import io.unom.punktfunk.kit.pictureUrl
import io.unom.punktfunk.kit.seatGate
import io.unom.punktfunk.kit.takeover
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.HostPins
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.kit.security.KnownHostStore
import io.unom.punktfunk.kit.wakingLine
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody

/** What `GET /api/v1/profiles/enumerate` said. */
sealed interface ProfilesAnswer {
    data class Listed(val rows: List<ListedProfile>) : ProfilesAnswer
    data object NoProfiles : ProfilesAnswer

    /** [why] is for the console, which shows it after its own line. */
    data class Failed(val why: Say) : ProfilesAnswer {
        constructor(text: String) : this(Say.Text(text))
    }
}

/** The wait before a connect dials without an answer. */
private const val PROFILES_WAIT_MS = 3_000L

/** The gap between two looks at a seat that is coming up. */
private const val SEAT_POLL_MS = 2_000L

/** Asks a paired host who can play on it, over [mgmtCall] like [HostActions]. Blocking. */
object HostProfiles {
    private const val TAG = "HostProfiles"

    /** A host without the route has no profiles; a refusal or no answer is [ProfilesAnswer.Failed]. */
    fun fetch(identity: ClientIdentity, addr: String, mgmtPort: Int, pins: HostPins, streamPort: Int = 0): ProfilesAnswer {
        val reply = mgmtCall(identity, addr, mgmtPort, pins, PROFILES_WAIT_MS, streamPort) { base ->
            Request.Builder().url("$base/api/v1/profiles/enumerate").get().build()
        }
        return when {
            reply is MgmtReply.Answer && reply.code == 404 -> ProfilesAnswer.NoProfiles
            reply is MgmtReply.Answer && reply.ok -> ListedProfile.parseList(reply.body)
                ?.let { ProfilesAnswer.Listed(it) } ?: ProfilesAnswer.Failed("the host's answer made no sense")
            else -> ProfilesAnswer.Failed(reply.why)
        }
    }

    /** Starts a stopped seat, and says what the host answered. `enumerate` says whether it came up. */
    fun wake(identity: ClientIdentity, addr: String, mgmtPort: Int, pins: HostPins, id: String, streamPort: Int = 0): MgmtReply {
        val reply = mgmtCall(identity, addr, mgmtPort, pins, PROFILES_WAIT_MS, streamPort) { base ->
            Request.Builder().url("$base/api/v1/profiles/$id/wake")
                .post(ByteArray(0).toRequestBody(null, 0, 0)).build()
        }
        if (reply is MgmtReply.Answer && !reply.ok) Log.i(TAG, "profile seat did not wake: status ${reply.code}")
        return reply
    }

    /** The host's one-use challenge for this device's unlock key on profile [id], or `null`. */
    fun unlockChallenge(
        identity: ClientIdentity,
        addr: String,
        mgmtPort: Int,
        pins: HostPins,
        id: String,
        streamPort: Int = 0,
    ): UnlockChallenge? {
        val reply = mgmtCall(identity, addr, mgmtPort, pins, PROFILES_WAIT_MS, streamPort) { base ->
            val url = base.toHttpUrl().newBuilder()
                .addPathSegments("api/v1/profiles").addPathSegment(id).addPathSegment("unlock-challenge").build()
            Request.Builder().url(url).post(ByteArray(0).toRequestBody(null, 0, 0)).build()
        }
        if (reply !is MgmtReply.Answer || !reply.ok) {
            Log.i(TAG, "no unlock challenge: ${(reply as? MgmtReply.Answer)?.code ?: "no answer"}")
            return null
        }
        return UnlockChallenge.parse(reply.body)
    }
}

/**
 * A picker a connect is waiting on: [answer] completes with the pick, or `null` for Cancel. The
 * pick's `remember` says whether to keep it for the next connect.
 */
class ProfileAsk(
    val host: KnownHost,
    val listed: List<ListedProfile>,
    val gone: String?,
) {
    val answer = CompletableDeferred<ProfilePick?>()
}

/** "Play on this device instead?", waiting on a connect: [answer] is false for Cancel. */
class TakeoverAsk(val question: Say) {
    val answer = CompletableDeferred<Boolean>()
}

/** What a connect does about the profile. */
sealed interface ProfileChoice {
    /**
     * Dial with this id (`null` sends none). [row] is its latest listing: its name and unlock.
     * [takeOver]: the player said yes to taking it from whoever uses it.
     */
    data class Dial(val id: String?, val row: ListedProfile? = null, val takeOver: Boolean = false) : ProfileChoice

    /** The player cancelled the picker or the seat wait. */
    data object Cancelled : ProfileChoice

    /** The profile can't play now. [line] is the host's own sentence, else ours. */
    data class Refused(val line: Say) : ProfileChoice
}

/** A seat wait a connect shows: [title], the host's progress [detail], and Cancel. */
class ProfileWait(val title: Say) {
    var detail by mutableStateOf<Say?>(null)
    val cancelled = CompletableDeferred<Unit>()
}

/**
 * Profile [id] as this device knows it without a listing: by [saved]'s name when that is the
 * pick, else by its id. Nothing about its unlock is known, so a dial as it goes bare first.
 */
internal fun savedRow(id: String, saved: ProfilePick?): ListedProfile =
    ListedProfile(id = id, displayName = saved?.displayName?.takeIf { saved.id == id && it.isNotEmpty() } ?: id)

/**
 * Who plays on this host is a choice: it remembers a pick, or its fingerprint is in [multi], the
 * hosts that list two profiles or more.
 */
internal fun KnownHost.canSwitchProfile(multi: Set<String>): Boolean =
    answers && (remembered != null || fpHex in multi)

/** Whether [host] still lists profile [id], by a fresh answer. */
suspend fun stillListed(identity: ClientIdentity, host: KnownHost, id: String): Boolean =
    withContext(Dispatchers.IO) {
        HostProfiles.fetch(identity, host.address, host.effectiveMgmtPort, host.pins, host.port)
    }.let { it is ProfilesAnswer.Listed && it.rows.any { r -> r.id == id } }

/** The one redial a seat host's `profile-unknown` earns, for every touch connect. */
object ProfileRetry {
    /**
     * After the dial as [choice] to [record] failed with [token]: true when a seat host refused a
     * stale seat of a profile that [listed] still finds, and this dial was not already the
     * [redial]. The caller then dials once more as `choice.id`; the dial reads the seat afresh.
     * Otherwise a `profile-unknown` clears [record]'s saved pick, so the next connect asks again.
     */
    suspend fun afterRefusal(
        token: String,
        record: KnownHost?,
        choice: ProfileChoice.Dial,
        redial: Boolean,
        store: KnownHostStore,
        listed: suspend (KnownHost, String) -> Boolean,
    ): Boolean {
        if (token != "profile-unknown" || record == null) return false
        val id = choice.id
        if (!redial && id != null && listed(record, id)) return true
        HostRecords.savePick(store, record, null)
        return false
    }
}

/**
 * The profile a connect to [host] dials as: asks the host who plays on it, then [decideProfile].
 * [link] is a link's `as=`. [ask] shows the picker and returns once the player has answered;
 * [wait] shows the seat wait, and hides it with `null`. [confirm] shows the takeover question;
 * `null` is a dial that takes no screen. [agreed]: this connect already has the player's yes.
 */
suspend fun chooseProfile(
    store: KnownHostStore,
    identity: ClientIdentity,
    host: KnownHost?,
    link: String?,
    wait: (ProfileWait?) -> Unit,
    confirm: (suspend (TakeoverAsk) -> Unit)?,
    agreed: Boolean = false,
    ask: suspend (ProfileAsk) -> Unit,
): ProfileChoice {
    if (host == null || !host.answers) return ProfileChoice.Dial(link)
    val saved = store.byId(host.id)?.asProfile ?: host.asProfile
    val answer = withContext(Dispatchers.IO) {
        HostProfiles.fetch(identity, host.address, host.effectiveMgmtPort, host.pins, host.port)
    }
    val choice = decideProfile(answer, saved, store, identity, host, link, wait, confirm.takeUnless { agreed }, ask)
    return if (agreed && choice is ProfileChoice.Dial) choice.copy(takeOver = true) else choice
}

/**
 * What a connect does with the host's [answer]: [pickerDecision], then [seatGate] to the profile
 * that plays. Only a remembered [saved] pick dials without asking; any other leads the picker.
 * The picker's pick is saved as remembered when the player turned Remember on, else the saved
 * pick is forgotten. A failed or late answer dials with the remembered pick, named by what this
 * device saved, so a `profile-locked` close can still ask for its password.
 */
internal suspend fun decideProfile(
    answer: ProfilesAnswer,
    saved: ProfilePick?,
    store: KnownHostStore,
    identity: ClientIdentity,
    host: KnownHost,
    link: String?,
    wait: (ProfileWait?) -> Unit,
    confirm: (suspend (TakeoverAsk) -> Unit)? = null,
    ask: suspend (ProfileAsk) -> Unit,
): ProfileChoice {
    val remembered = saved?.takeIf { it.remember }
    val listed = when (answer) {
        is ProfilesAnswer.Listed -> answer.rows.takeIf { it.isNotEmpty() }
        ProfilesAnswer.NoProfiles -> null
        is ProfilesAnswer.Failed -> {
            val id = link ?: remembered?.id ?: return ProfileChoice.Dial(null)
            return ProfileChoice.Dial(id, savedRow(id, saved))
        }
    }
    val d = pickerDecision(listed, remembered, link)
    if (!d.picker) {
        // A host's old seat of this device is its word for who plays here: it stays remembered.
        val keep = d.remember?.copy(remember = true)
        if (keep != remembered) HostRecords.savePick(store, host, keep)
        return askThenGate(d.send, listed, identity, host, wait, confirm)
    }
    val asked = ProfileAsk(host, listed.orEmpty(), d.gone)
    ask(asked)
    val pick = asked.answer.await() ?: return ProfileChoice.Cancelled
    HostRecords.savePick(store, host, pick.takeIf { it.remember })
    return askThenGate(pick.id, listed, identity, host, wait, confirm)
}

/**
 * [gateSeat] behind the takeover question, so Cancel dials and wakes nothing.
 */
private suspend fun askThenGate(
    id: String?,
    listed: List<ListedProfile>?,
    identity: ClientIdentity,
    host: KnownHost,
    wait: (ProfileWait?) -> Unit,
    confirm: (suspend (TakeoverAsk) -> Unit)?,
): ProfileChoice {
    val question = listed?.firstOrNull { it.id == id }?.let { takeover(it).question }
    if (question == null || confirm == null) return gateSeat(id, listed, identity, host, wait)
    val asked = TakeoverAsk(question)
    confirm(asked)
    if (!asked.answer.await()) return ProfileChoice.Cancelled
    val choice = gateSeat(id, listed, identity, host, wait)
    return if (choice is ProfileChoice.Dial) choice.copy(takeOver = true) else choice
}

/**
 * Dials as [id] once its seat in [listed] allows: wakes a stopped seat and polls `enumerate` while
 * it starts. There is no timeout; Cancel is the way out. The dial carries the row last listed.
 */
private suspend fun gateSeat(
    id: String?,
    listed: List<ListedProfile>?,
    identity: ClientIdentity,
    host: KnownHost,
    wait: (ProfileWait?) -> Unit,
): ProfileChoice {
    var row = listed?.firstOrNull { it.id == id } ?: return ProfileChoice.Dial(id)
    val w = ProfileWait(wakingLine(row.displayName))
    wait(w)
    try {
        var gate = seatGate(row)
        while (true) {
            when (val g = gate) {
                SeatGate.Dial -> return ProfileChoice.Dial(id, row)
                is SeatGate.Refuse -> return ProfileChoice.Refused(g.line)
                SeatGate.Wake -> withContext(Dispatchers.IO) {
                    HostProfiles.wake(identity, host.address, host.effectiveMgmtPort, host.pins, row.id, host.port)
                }
                is SeatGate.Wait -> w.detail = g.detail
            }
            if (withTimeoutOrNull(SEAT_POLL_MS) { w.cancelled.await() } != null) return ProfileChoice.Cancelled
            val answer = withContext(Dispatchers.IO) {
                HostProfiles.fetch(identity, host.address, host.effectiveMgmtPort, host.pins, host.port)
            }
            if (w.cancelled.isCompleted) return ProfileChoice.Cancelled
            val rows = (answer as? ProfilesAnswer.Listed)?.rows ?: continue
            // A profile deleted mid-wait dials anyway: the host's own refusal says so.
            row = rows.firstOrNull { it.id == row.id } ?: return ProfileChoice.Dial(id)
            gate = seatGate(row)
        }
    } finally {
        wait(null)
    }
}

/** The seat wait: the title, the host's progress line, Cancel. Back cancels too. */
@Composable
internal fun SeatWaitDialog(wait: ProfileWait, onCancel: () -> Unit) {
    AlertDialog(
        onDismissRequest = onCancel,
        title = { Text(wait.title.asString()) },
        text = {
            Column {
                wait.detail?.let {
                    Text(it.asString(), style = MaterialTheme.typography.bodyMedium)
                    Spacer(Modifier.height(12.dp))
                }
                CircularProgressIndicator()
            }
        },
        confirmButton = { TextButton(onClick = onCancel) { Text(stringResource(R.string.common_cancel)) } },
    )
}

/** The takeover question. Cancel and Back dial nothing; a D-pad starts on Cancel. */
@Composable
internal fun TakeoverDialog(question: Say, onAnswer: (Boolean) -> Unit) {
    val cancel = remember { FocusRequester() }
    AlertDialog(
        onDismissRequest = { onAnswer(false) },
        title = { Text(stringResource(R.string.profile_take_over_title)) },
        text = { Text(question.asString()) },
        confirmButton = {
            TextButton(onClick = { onAnswer(true) }) { Text(stringResource(R.string.profile_take_over_confirm)) }
        },
        dismissButton = {
            TextButton(onClick = { onAnswer(false) }, modifier = Modifier.focusRequester(cancel)) {
                Text(stringResource(R.string.common_cancel))
            }
            LaunchedEffect(Unit) { cancel.requestFocus() }
        },
    )
}

/** The accent colour of a profile, or the app accent when it has none. */
@Composable
private fun accentOf(accent: String?): Color =
    accent?.let { runCatching { Color(android.graphics.Color.parseColor(it)) }.getOrNull() }
        ?: MaterialTheme.colorScheme.primary

/** Where a host's profile pictures come from. */
class ProfileArt(private val base: String, val loader: ImageLoader) {
    fun url(path: String?): String? = pictureUrl(base, path)
}

/** [host]'s [ProfileArt]; `null` until the identity is ready, and without one. */
@Composable
internal fun rememberProfileArt(host: KnownHost): ProfileArt? {
    val context = LocalContext.current
    return produceState<ProfileArt?>(null, host.id, host.effectiveMgmtPort) {
        value = prepareLoader(context, host)?.let { (_, loader) ->
            ProfileArt(mgmtBase(host.address, host.effectiveMgmtPort), loader)
        }
    }.value
}

/**
 * A circle with a name's initials and [picture] over them once it loads: the profile's face, and
 * the small mark on a host card.
 */
@Composable
internal fun ProfileFace(
    name: String,
    size: Int,
    accent: String? = null,
    ringed: Boolean = false,
    picture: String? = null,
    art: ProfileArt? = null,
) {
    val color = accentOf(accent)
    Box(
        Modifier
            .size(size.dp)
            .clip(CircleShape)
            .background(color)
            .then(
                if (ringed) Modifier.border(BorderStroke(3.dp, MaterialTheme.colorScheme.onSurface), CircleShape)
                else Modifier,
            ),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            initials(name),
            color = Color.White,
            style = if (size >= 48) MaterialTheme.typography.titleLarge else MaterialTheme.typography.labelSmall,
        )
        val url = art?.url(picture)
        if (url != null) {
            AsyncImage(
                model = url,
                imageLoader = art.loader,
                contentDescription = null,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize(),
            )
        }
    }
}

/**
 * Who plays on [hostName]: one circle per profile, [saved] first and ringed, a lock by the name of
 * one that asks for a password where this shell can prompt. [answer] is `null` while the host is
 * asked. A pick calls [onPick]; the dialog never saves anything itself.
 *
 * Before a connect ([onAskEveryTime] null) a Remember on this device switch, off until turned on,
 * sets the pick's `remember`. Switching profile ([onAskEveryTime] set) remembers every pick, and
 * a last circle, Ask every time, calls [onAskEveryTime] once the host lists two profiles or more.
 */
@Composable
internal fun ProfilePickerDialog(
    hostName: String,
    answer: ProfilesAnswer?,
    saved: ProfilePick?,
    gone: String?,
    art: ProfileArt?,
    onPick: (ProfilePick) -> Unit,
    onDismiss: () -> Unit,
    onAskEveryTime: (() -> Unit)? = null,
) {
    val context = LocalContext.current
    val marksLocks = remember { promptsUnlock(context) }
    var keep by remember { mutableStateOf(false) }
    val remembers = onAskEveryTime != null || keep
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.profile_title, hostName)) },
        text = {
            Column {
                if (gone != null) {
                    Text(
                        stringResource(R.string.profile_gone, gone),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.error,
                    )
                    Spacer(Modifier.height(12.dp))
                }
                when (answer) {
                    null -> CircularProgressIndicator()
                    ProfilesAnswer.NoProfiles -> Text(stringResource(R.string.profile_none))
                    is ProfilesAnswer.Failed -> Text(stringResource(R.string.profile_load_failed))
                    is ProfilesAnswer.Listed -> {
                        if (answer.rows.isEmpty()) {
                            Text(stringResource(R.string.profile_none))
                        } else {
                            val rows = answer.rows.sortedByDescending { it.id == saved?.id }
                            Row(
                                Modifier.horizontalScroll(rememberScrollState()),
                                horizontalArrangement = Arrangement.spacedBy(16.dp),
                            ) {
                                rows.forEach { p ->
                                    Column(
                                        Modifier
                                            .width(88.dp)
                                            .clip(MaterialTheme.shapes.medium)
                                            .clickable { onPick(p.pick().copy(remember = remembers)) }
                                            .padding(4.dp),
                                        horizontalAlignment = Alignment.CenterHorizontally,
                                    ) {
                                        ProfileFace(
                                            p.displayName, 72, p.accent,
                                            ringed = onAskEveryTime != null && p.id == saved?.id,
                                            picture = p.avatar, art = art,
                                        )
                                        Spacer(Modifier.height(6.dp))
                                        Row(verticalAlignment = Alignment.CenterVertically) {
                                            if (marksLocks && p.unlock != UnlockNeed.NONE) {
                                                Icon(
                                                    Icons.Filled.Lock,
                                                    contentDescription = stringResource(R.string.profile_locked),
                                                    modifier = Modifier.size(14.dp).padding(end = 2.dp),
                                                )
                                            }
                                            Text(
                                                p.displayName,
                                                style = MaterialTheme.typography.bodyMedium,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                                        listOfNotNull(p.note(), takeover(p).lastUsed).forEach {
                                            Text(
                                                it.asString(),
                                                style = MaterialTheme.typography.labelSmall,
                                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                                textAlign = TextAlign.Center,
                                                maxLines = 2,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                                    }
                                }
                                if (onAskEveryTime != null && rows.size > 1) {
                                    Column(
                                        Modifier
                                            .width(88.dp)
                                            .clip(MaterialTheme.shapes.medium)
                                            .clickable { onAskEveryTime() }
                                            .padding(4.dp),
                                        horizontalAlignment = Alignment.CenterHorizontally,
                                    ) {
                                        ProfileFace("?", 72, ringed = rows.none { it.id == saved?.id })
                                        Spacer(Modifier.height(6.dp))
                                        Text(
                                            stringResource(R.string.profile_ask_every_time),
                                            style = MaterialTheme.typography.bodyMedium,
                                            textAlign = TextAlign.Center,
                                            maxLines = 2,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                }
                            }
                            if (onAskEveryTime == null) {
                                Row(
                                    Modifier
                                        .fillMaxWidth()
                                        .padding(top = 8.dp)
                                        .toggleable(value = keep, role = Role.Switch, onValueChange = { keep = it })
                                        .padding(vertical = 8.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Text(
                                        stringResource(R.string.profile_remember_device),
                                        modifier = Modifier.weight(1f),
                                        style = MaterialTheme.typography.bodyMedium,
                                    )
                                    Switch(checked = keep, onCheckedChange = null)
                                }
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            if (answer !is ProfilesAnswer.Listed || answer.rows.isEmpty()) {
                TextButton(onClick = onDismiss) { Text(stringResource(R.string.common_close)) }
            }
        },
        dismissButton = {
            if (answer is ProfilesAnswer.Listed && answer.rows.isNotEmpty()) {
                TextButton(onClick = onDismiss) { Text(stringResource(R.string.common_cancel)) }
            }
        },
    )
}
