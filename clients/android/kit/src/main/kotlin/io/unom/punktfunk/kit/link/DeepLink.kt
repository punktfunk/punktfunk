package io.unom.punktfunk.kit.link

import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.Say
import io.unom.punktfunk.kit.say
import io.unom.punktfunk.kit.security.HostInvite
import io.unom.punktfunk.kit.security.KnownHost
import org.json.JSONObject

/**
 * `punktfunk://` links (design/client-deep-links.md §2). Rust reads them
 * (`crates/client/pf-client-core/src/deeplink.rs`, behind [NativeBridge.nativeParseLink]); this
 * object writes them, and finds the saved host one names. `clients/shared/deeplink-vectors.json`
 * holds both to the other clients.
 *
 * ```text
 * punktfunk://connect/<host-ref>[?fp=<64-hex>][&pq=<64-hex>][&host=<addr[:port]>][&launch=<id>]
 *                               [&preset=<ref>][&as=<profile>][&name=<label>]
 * punktfunk://invite/<code>?server=<host[:port]>&pq=<64-hex>&name=<label>
 * https://punktfunk.unom.io[/<locale>]/invite#<code>?server=<host[:port]>&pq=<64-hex>&name=<label>
 * ```
 *
 * The web address is an invite link and nothing else: what follows its `#` is read as the part
 * after `punktfunk://invite/`.
 *
 * The invariant the grammar exists to keep: **a URL may only ever do what a click on an existing
 * card could do, minus trust decisions.** So it carries *references* to things that already exist
 * on this device — a host record, a settings preset, a library id — and never values: no
 * resolution, no bitrate, no codec. A web page must not be able to shape a session beyond picking
 * among the user's own configurations. `pair` is deliberately not a route and never will be;
 * pairing stays an interactive ceremony. `invite` is the one route that may name a host this
 * device has not met: it opens the join screen, and the host's operator approves the device.
 *
 * `pf://` parses as an alias so a hand-typed or legacy link still works, but nothing ever *emits*
 * or registers it.
 */
object DeepLinks {
    /** The longest link the parser reads, in bytes. */
    const val MAX_URL_LEN = 2048

    /** The default native port, as everywhere else in the clients. */
    const val DEFAULT_PORT = 9777

    /**
     * Read a `punktfunk://` (or `pf://`) URL, or an invite's web address. Rust refuses everything
     * hostile. The caller still has to *resolve*: a reference may name something this device does
     * not have (see [resolveHost]).
     */
    fun parse(url: String): DeepLinkResult =
        NativeBridge.nativeParseLink(url)?.let(::read) ?: DeepLinkResult.Refused(LinkError.BAD_ESCAPE)

    /**
     * The link in what somebody typed or pasted as a host's address, or null for an address. A
     * broken link counts, so whoever opens it says what is wrong with it.
     */
    fun typedLink(text: String): String? = text.trim().takeIf {
        "://" in it && (parse(it) as? DeepLinkResult.Refused)?.error != LinkError.NOT_OUR_SCHEME
    }

    /** What Rust made of a link: its fields, or `error` and the part that failed. */
    internal fun read(json: String): DeepLinkResult {
        val o = JSONObject(json)
        fun text(key: String) = if (o.isNull(key)) null else o.getString(key)
        text("error")?.let { code ->
            val error = LinkError.entries.firstOrNull { it.code == code } ?: LinkError.BAD_ESCAPE
            return DeepLinkResult.Refused(error, text("detail"))
        }
        val pq = text("pq")
        return DeepLinkResult.Parsed(
            DeepLink(
                route = LinkRoute.entries.first { it.word == o.getString("route") },
                hostRef = text("host_ref").orEmpty(),
                fp = text("fp"),
                pq = pq,
                host = text("host_addr")?.let { it to o.getInt("host_port") },
                launch = text("launch"),
                preset = text("preset"),
                name = text("name"),
                asProfile = text("as"),
                invite = text("code")?.let { HostInvite(server = o.getString("server"), code = it, pq = pq!!) },
            ),
        )
    }

    /**
     * Resolve a link's host reference against the local store, in the documented order: stable
     * record id → unique case-insensitive name → `addr[:port]` literal, then the `host=` recovery
     * parameter — a self-emitted shortcut that outlived the record it was written from still lands
     * on the right box.
     *
     * Only the record id is UNGUESSABLE, so only the record id resolves to [HostResolution.Known],
     * the silent one-click contract. A display name comes from an mDNS instance name or a user
     * label ("Gaming PC"), and an address is a LAN address: any zero-permission app or web page can
     * emit `punktfunk://connect/Gaming%20PC` and would otherwise start a stream (and launch a
     * title) on a guess. Those all resolve to [HostResolution.Confirm] — the same host, behind the
     * user's OK. An invite link names no host here: its join screen comes first.
     */
    fun resolveHost(link: DeepLink, hosts: List<KnownHost>): HostResolution {
        if (link.invite != null) return HostResolution.Unresolvable
        hosts.firstOrNull { it.id == link.hostRef }?.let { return HostResolution.Known(it) }
        val byName = hosts.filter { it.name.equals(link.hostRef, ignoreCase = true) }
        when (byName.size) {
            1 -> return HostResolution.Confirm(byName[0])
            0 -> Unit
            else -> return HostResolution.Ambiguous
        }
        // `addr[:port]` literal, then the `host=` recovery parameter. At that address the link's `fp`
        // picks its record — a dual-boot box answers there with two pins — else only a placeholder
        // stands in. The literal is only considered when the reference COULD be an address: a stale
        // record id must fall through to `host=` (or to a refusal), never be offered as a box to dial.
        val literal = if (looksLikeAddress(link.hostRef)) parseAddrPort(link.hostRef) else null
        for ((addr, port) in listOfNotNull(literal, link.host)) {
            val at = hosts.filter { it.address == addr && it.port == port }
            val match = if (link.fp == null) {
                at.firstOrNull()
            } else {
                at.firstOrNull { it.fpHex.equals(link.fp, ignoreCase = true) }
                    ?: at.firstOrNull { it.fpHex.isEmpty() }
            }
            match?.let { return HostResolution.Confirm(it) }
        }
        val fallback = literal ?: link.host ?: return HostResolution.Unresolvable
        return HostResolution.Unknown(fallback.first, fallback.second, link.name, link.fp, link.pq)
    }

    /**
     * The self-emitted form for a saved host: id first (address-independent), with the address and
     * pin alongside so the link degrades to a confirmation sheet instead of a dead click when the
     * record is gone. The desktop tile is no title: its link is the host's.
     */
    fun forHost(host: KnownHost, launch: String? = null, preset: String? = null) = DeepLink(
        route = LinkRoute.CONNECT,
        hostRef = host.id,
        fp = host.p256Pin.ifEmpty { null },
        pq = host.pqPin.ifEmpty { null },
        host = host.address to host.port,
        launch = launch?.takeUnless { it == io.unom.punktfunk.kit.library.GameEntry.DESKTOP_ID },
        preset = preset,
    )

    /**
     * Could this reference be a network address (an IP literal or a host name) rather than a record
     * id or a display name? Only then may an unmatched reference become "an unknown host at this
     * address". An id is NOT an address: offering to dial one as a hostname would be a dead end
     * instead of the `host=`-driven recovery. A record's id is a UUID; a host's own id is the same
     * 32 hex digits without dashes.
     */
    private fun looksLikeAddress(s: String): Boolean {
        val uuidShaped = s.length == 36 && s.withIndex().all { (i, c) ->
            if (i in setOf(8, 13, 18, 23)) c == '-' else isHex(c)
        }
        val hostIdShaped = s.length == 32 && s.all(::isHex)
        return !uuidShaped && !hostIdShaped && s.isNotEmpty() &&
            s.all { it.isLetterOrDigit() && it.code < 128 || it in ".-_:[]" }
    }

    /**
     * A typed host as it is stored: bare, with a pasted port taken off. [port] is the form's own
     * field, kept when the address spells none. Text that reads as no host stays as typed.
     */
    fun typedHost(text: String, port: Int): Pair<String, Int> {
        val s = text.trim()
        val (addr, parsed) = parseAddrPort(s) ?: return s to port
        // `::1` and `[::1]` spell no port; `host:9800` and `[::1]:9800` end in one.
        val spelled = s.length > addr.length && s.endsWith(":$parsed")
        return addr to if (spelled) parsed else port
    }

    /**
     * `addr`, `addr:port`, `[v6]`, `[v6]:port` — null when the port isn't a number. A bare IPv6
     * literal (`::1`) keeps its colons and takes the default port; anything else splits at the last
     * colon, like every other host-parsing site in the clients.
     */
    private fun parseAddrPort(s: String): Pair<String, Int>? {
        if (s.isEmpty()) return null
        if (s.startsWith("[")) {
            val close = s.indexOf(']', 1)
            if (close < 0) return null
            val addr = s.substring(1, close)
            if (addr.isEmpty()) return null
            val tail = s.substring(close + 1)
            if (tail.isEmpty()) return addr to DEFAULT_PORT
            if (!tail.startsWith(":")) return null
            return addr to (tail.substring(1).toIntOrNull()?.takeIf { it in 1..65535 } ?: return null)
        }
        val lastColon = s.lastIndexOf(':')
        if (lastColon < 0) return s to DEFAULT_PORT
        val head = s.substring(0, lastColon)
        // `::1` and friends: the head still has a colon, so this isn't a port separator.
        if (head.contains(':')) return s to DEFAULT_PORT
        if (head.isEmpty()) return null
        val port = s.substring(lastColon + 1).toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
        return head to port
    }

    private fun isHex(c: Char) = c in '0'..'9' || c in 'a'..'f' || c in 'A'..'F'

    /**
     * Percent-encode for emission: unreserved characters plus `:` (legal in a query value and left
     * alone by Apple's `URLComponents`, so the three emitters agree on `steam:570`). [plain] is
     * what an invite's name leaves as written instead, as a web page's `encodeURIComponent` does.
     */
    internal fun encode(s: String, plain: String = "-._~:"): String {
        val out = StringBuilder(s.length)
        for (b in s.toByteArray()) {
            val c = b.toInt().toChar()
            if (c in 'A'..'Z' || c in 'a'..'z' || c in '0'..'9' || c in plain) {
                out.append(c)
            } else {
                out.append('%').append("%02X".format(b.toInt() and 0xFF))
            }
        }
        return out.toString()
    }
}

/**
 * What the URL asks for. `WAKE`/`BROWSE` are reserved in the grammar and parse; the shells only
 * act on `CONNECT` and `INVITE`.
 */
enum class LinkRoute(val word: String) {
    CONNECT("connect"),
    WAKE("wake"),
    BROWSE("browse"),

    /** Joins a host through an invite, after the join screen ([DeepLink.invite]). */
    INVITE("invite"),
}

/**
 * Why a URL was rejected. [code] is what Rust and the vector file call it.
 */
enum class LinkError(val code: String) {
    /** Not a `punktfunk://` (or `pf://`) URL at all — ignore it, don't warn. */
    NOT_OUR_SCHEME("not-our-scheme"),
    TOO_LONG("too-long"),
    UNKNOWN_ROUTE("unknown-route"),

    /** `punktfunk://pair/…` — pairing is an interactive ceremony, never a link. */
    PAIR_REFUSED("pair-refused"),
    MISSING_HOST_REF("missing-host-ref"),

    /** A `%` escape that isn't two hex digits, or a decode that isn't UTF-8. */
    BAD_ESCAPE("bad-escape"),

    /** A control character survived decoding — no legitimate field contains one. */
    CONTROL_CHAR("control-char"),
    PARAM_TOO_LONG("param-too-long"),
    BAD_FINGERPRINT("bad-fingerprint"),
    BAD_HOST_PARAM("bad-host-param"),
    BAD_LAUNCH_ID("bad-launch-id"),

    /** An `invite` link without a part it needs, or with a cut or mistyped one. */
    INCOMPLETE_INVITE("incomplete-invite"),
}

/**
 * A parsed, validated link. Every field is already length- and charset-checked, so a consumer never
 * has to re-validate hostile input.
 */
data class DeepLink(
    val route: LinkRoute = LinkRoute.CONNECT,
    /**
     * The host reference as written: a stable record id, a host name, or `addr[:port]`. Empty on
     * an `invite` link.
     */
    val hostRef: String,
    /** Expected host certificate fingerprint, lowercase hex (64 chars). */
    val fp: String? = null,
    /** The host's ML-DSA-87 certificate fingerprint, lowercase hex (64 chars), beside [fp]. */
    val pq: String? = null,
    /** Recovery address for a stable id that no longer resolves (store wiped, reinstall). */
    val host: Pair<String, Int>? = null,
    /** A store-qualified library id (`steam:570`) for the host to launch on arrival. */
    val launch: String? = null,
    /** A settings-preset reference (id, or a unique name) — one-off, never rebinding. */
    val preset: String? = null,
    /** Display label for the unknown-host confirmation sheet (external emitters). */
    val name: String? = null,
    /** The profile on the host to play as: an id or a name. Wins for this connect, never saved. */
    val asProfile: String? = null,
    /** What an `invite` link carries; null on every other route. */
    val invite: HostInvite? = null,
) {
    /**
     * The canonical URL for this link — always `punktfunk://`, never the `pf://` alias. An invite
     * link has every part, in the order the invite web page reads.
     */
    fun toUrl(): String {
        if (invite != null) {
            return "punktfunk://invite/${invite.code}?server=${invite.server}&pq=${invite.pq}" +
                "&name=${DeepLinks.encode(name.orEmpty(), "-._~!'()*")}"
        }
        val sb = StringBuilder("punktfunk://${route.word}/${DeepLinks.encode(hostRef)}")
        var sep = '?'
        fun push(key: String, value: String) {
            sb.append(sep).append(key).append('=').append(DeepLinks.encode(value))
            sep = '&'
        }
        fp?.let { push("fp", it) }
        pq?.let { push("pq", it) }
        host?.let { (addr, port) ->
            push(
                "host",
                when {
                    port == DeepLinks.DEFAULT_PORT -> addr
                    addr.contains(':') -> "[$addr]:$port" // literal IPv6 needs its brackets back
                    else -> "$addr:$port"
                },
            )
        }
        launch?.let { push("launch", it) }
        // `profile=` as well, for clients that predate `preset=`.
        preset?.let {
            push("preset", it)
            push("profile", it)
        }
        asProfile?.let { push("as", it) }
        name?.let { push("name", it) }
        return sb.toString()
    }

    /**
     * True when this link's `fp` or `pq` contradicts what we have pinned for that host — the link
     * is stale or lying, and the only safe answer is a hard refusal.
     */
    fun pinConflict(host: KnownHost): Boolean = differs(fp, host.p256Pin) || differs(pq, host.pqPin)

    private fun differs(link: String?, pinned: String): Boolean =
        link != null && pinned.isNotEmpty() && !link.equals(pinned, ignoreCase = true)
}

/** A parse outcome: a link, or a refusal carrying the shared code. */
sealed interface DeepLinkResult {
    data class Parsed(val link: DeepLink) : DeepLinkResult

    data class Refused(val error: LinkError, val detail: String? = null) : DeepLinkResult {
        /**
         * A sentence for the notice a refusing front-end shows. Deliberately names what failed: a
         * shortcut that can't honour its reference says so instead of streaming with the wrong one.
         */
        fun message(): Say = when (error) {
            LinkError.NOT_OUR_SCHEME -> say(R.string.link_error_not_our_scheme)
            LinkError.TOO_LONG -> say(R.string.link_error_too_long)
            LinkError.UNKNOWN_ROUTE -> say(R.string.link_error_unknown_route, detail.orEmpty())
            LinkError.PAIR_REFUSED -> say(R.string.link_error_pair_refused)
            LinkError.MISSING_HOST_REF -> say(R.string.link_error_missing_host_ref)
            LinkError.BAD_ESCAPE, LinkError.CONTROL_CHAR -> say(R.string.link_error_malformed)
            LinkError.PARAM_TOO_LONG -> say(R.string.link_error_param_too_long, detail.orEmpty())
            LinkError.BAD_FINGERPRINT -> say(R.string.link_error_bad_fingerprint)
            LinkError.BAD_HOST_PARAM -> say(R.string.link_error_bad_host_param)
            LinkError.BAD_LAUNCH_ID -> say(R.string.link_error_bad_launch_id)
            LinkError.INCOMPLETE_INVITE -> say(R.string.link_error_incomplete_invite)
        }
    }
}

/** What the local host store made of a link's references. */
sealed interface HostResolution {
    /** A saved record — [Known] may act on its own, [Confirm] only once the user says so. */
    sealed interface Record : HostResolution {
        val host: KnownHost
    }

    /**
     * A record we already trust, named by its stable (unguessable) id: the one-click contract,
     * subject to [DeepLink.pinConflict].
     */
    data class Known(override val host: KnownHost) : Record

    /**
     * The same record, but named by something GUESSABLE — its display name, its address, or the
     * `host=` recovery parameter. A link may not start a stream on a guess, so this one goes to
     * the confirmation the front-end shows: same dial, one tap later.
     */
    data class Confirm(override val host: KnownHost) : Record

    /**
     * No record, but the link says where to dial: the confirmation sheet's input, from which the
     * normal pairing/TOFU flow proceeds under the user's eyes. Never an auto-connect.
     */
    data class Unknown(
        val address: String,
        val port: Int,
        val name: String?,
        val fp: String?,
        val pq: String? = null,
    ) : HostResolution

    /** The name matched more than one saved host — refuse with a notice, never guess. */
    data object Ambiguous : HostResolution

    /** A reference that resolves to nothing and carries no address to fall back on. */
    data object Unresolvable : HostResolution
}
