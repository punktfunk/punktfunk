package io.unom.punktfunk.kit.security

import android.content.Context
import android.util.Log
import io.unom.punktfunk.kit.ProfilePick
import io.unom.punktfunk.kit.discovery.HostAddr
import io.unom.punktfunk.kit.link.DeepLinks
import io.unom.punktfunk.kit.nameOrder
import java.util.UUID
import org.json.JSONArray
import org.json.JSONObject

/**
 * A host the user has trusted (pinned). [fpHex] is the pinned host-cert SHA-256 (64-hex), or the
 * key of a host only ever joined ([JOINED_KEY]); [paired] is true when trust was established via
 * the SPAKE2 PIN ceremony or the host's operator (vs trust-on-first-use).
 *
 * [id] is the record's **stable identity** — minted once, never changed, and the key this record is
 * stored under. Everything that needs to point AT a host (a settings-preset binding, a pinned
 * card, a `punktfunk://` link) points at the id, so renaming a host or moving it to a new address
 * doesn't strand those references. Mirrors the Apple client's `StoredHost.id` and the Rust
 * `KnownHost.id`: a UUID v4, written lowercase here and by Rust, upper case by Apple.
 */
data class KnownHost(
    val address: String,
    val port: Int,
    val name: String,
    val fpHex: String,
    val paired: Boolean,
    /**
     * Wake-on-LAN MAC(s) (`aa:bb:cc:dd:ee:ff`) learned from the host's mDNS `mac` TXT while it was
     * online, so the client can wake it once it sleeps. Empty until first learned.
     */
    val mac: List<String> = emptyList(),
    /**
     * The host's OS-identity chain (`windows` | `linux/<family>/<id>`, ...) learned from its mDNS
     * `os` TXT while online, so the card's OS icon survives the host going to sleep. Empty until
     * first learned (or forever, against an older host).
     */
    val os: String = "",
    /**
     * The host's management-API port (mDNS `mgmt` TXT), where the game library is served — NOT
     * [port], which is the native QUIC plane. Learned while online and kept for the same reason as
     * [mac] and [os], except this one is load-bearing: a host that moved its mgmt port off the
     * default (the supported way to share a machine with a Sunshine fork, whose web UI owns that
     * port) can serve its library without mDNS only through the saved value. `null` until
     * learned — resolve with [effectiveMgmtPort].
     * Mirrors the Apple client's `StoredHost.mgmtPort` and the Rust `KnownHost.mgmt_port`.
     */
    val mgmtPort: Int? = null,
    /** Stable record identity — see the class doc. Minted here for a genuinely new record. */
    val id: String = newRecordId(),
    /**
     * Sync text copied on this device to this host and back while streaming. **A property of the
     * host, not of the stream** (design/client-settings-profiles.md §3, tier H): it is a trust
     * decision about that machine, so it is never in a settings preset and never global — the
     * work box and the couch box get their own answers. Only effective when the host advertises
     * the clipboard capability; the protocol is opt-in per session either way.
     *
     * Off until the user enables it for THIS host: a newly paired or TOFU-trusted machine must
     * not read the clipboard by default, and every absent-value fallback matches (Rust and Apple
     * default off too).
     */
    val clipboardSync: Boolean = false,
    /**
     * The settings preset a plain tap on this host connects with — `null` (or an id whose preset
     * was deleted) means the global defaults. A dangling id is never an error and never blocks a
     * connect.
     */
    val presetId: String? = null,
    /**
     * Presets pinned as their own cards for this host (design §5.2a). Presentation only: order is
     * card order, and this is NOT the default binding ([presetId] is). Duplicates and presets
     * that no longer exist are dropped when the cards are rendered.
     */
    val pinnedPresetIds: List<String> = emptyList(),
    /**
     * Library title id → preset id: what launching that title streams with. Beats [presetId],
     * which is what a title with no entry here inherits, and is itself beaten by a one-off pick.
     * Mirrors the Rust `KnownHost.game_presets`. A dangling id falls through to [presetId], the
     * way a dangling pin simply disappears — never an error, never a blocked launch.
     */
    val gamePresets: Map<String, String> = emptyMap(),
    /**
     * Addresses this host was moved away from automatically, newest first, at most
     * [PREV_ADDRESSES_MAX]. A host lives at more than one — its LAN lease at home, a Tailscale
     * address anywhere — so when [address] goes silent the presence sweep asks these too, unless
     * [keepAddress] is on.
     * Mirrors the Rust `KnownHost.prev_addrs` and the Apple client's `StoredHost.previousAddresses`.
     */
    val prevAddresses: List<String> = emptyList(),
    /**
     * Addresses the player gave this host, oldest first, each with its own port. The sweep asks
     * them beside [prevAddresses], and only the player removes one.
     * Mirrors the Rust `KnownHost.added_addrs` and the Apple client's `StoredHost.addedAddresses`.
     */
    val addedAddresses: List<HostAddr> = emptyList(),
    /** When this record was saved (Unix seconds); the console's "Date added" order. `null` on a
     *  record saved before the field existed, which sorts ahead of every dated one. */
    val addedAt: Long? = null,
    /** Unix seconds of the last session that connected; `null` until one has. Mirrors the Rust
     *  `KnownHost.last_used` and the Apple client's `StoredHost.lastConnected`. */
    val lastUsed: Long? = null,
    /** The pick this device saved for the host, `null` until one is. See [remembered]. */
    val asProfile: ProfilePick? = null,
    /** The name the host last advertised; empty until learned. See [followingName]. */
    val advertName: String = "",
    /**
     * The player's pick: dial and probe [address] alone, never follow the host to another one.
     * A host on two networks, such as a direct link beside the LAN, stays where it was saved.
     * Mirrors the Rust `KnownHost.keep_addr`.
     */
    val keepAddress: Boolean = false,
    /**
     * The host's ML-DSA-87 pin: the SHA-256 of its ML-DSA-87 certificate, 64 lowercase hex, and
     * what the host must show. [fpHex] stays the record's name for good. Empty on a record saved
     * before the host gave one: that host has to be paired again, and an advert never fills this.
     * Mirrors the Rust `KnownHost.pq_pin`.
     */
    val pqPin: String = "",
    /** A connect succeeded on [pqPin]. */
    val pqConfirmed: Boolean = false,
    /**
     * The invite this host is joined through. A host that has one is never dialed at [address],
     * which stays for the day the invite has ended and is empty for a host only ever joined.
     */
    val invite: SavedInvite? = null,
) {
    /** The host's P-256 pin. Empty for a record saved by address alone and for one a join made. */
    val p256Pin: String get() = if (onlyJoined) "" else fpHex

    /** Whether only a join ever proved this host, so its record holds no P-256 pin. */
    private val onlyJoined: Boolean get() = fpHex.startsWith(JOINED_KEY)

    /** The host's invite is over: its card says so, and nothing connects to it. */
    val inviteEnded: Boolean get() = invite?.ended == true

    /**
     * Whether the host answers this device's requests: its games, profiles, screens and power.
     * It answers a paired device alone, and a host with an invite has no address to ask at.
     */
    val answers: Boolean get() = paired && fpHex.isNotEmpty() && invite == null

    /** The saved pick a connect plays as without asking: the one the player asked this device to remember. */
    val remembered: ProfilePick? get() = asProfile?.takeIf { it.remember }

    /** What this device holds of the host's identity, for a connect or a management call. */
    val pins: HostPins get() = HostPins(fpHex, pqPin, pqConfirmed)

    /**
     * This record after a trust decision at [address]:[port] ([KnownHostStore.trust] says what
     * stays). A new pairing brings the host's ML-DSA-87 pin itself, so [paired] clears [pqPin]
     * and [pqConfirmed].
     */
    internal fun trusted(address: String, port: Int, name: String, fpHex: String, paired: Boolean) =
        (if (keepAddress) this else movedTo(address, port)).copy(
            name = if (this.fpHex.isEmpty()) name else this.name,
            fpHex = fpHex,
            paired = paired,
            pqPin = if (paired) "" else pqPin,
            pqConfirmed = !paired && pqConfirmed,
        )

    /**
     * This record holding [learned] as the host's ML-DSA-87 pin, paired or trusted on first use:
     * without it the next connect asks for a new pairing.
     */
    fun learning(learned: LearnedPin): KnownHost = copy(pqPin = learned.hex, pqConfirmed = learned.confirmed)

    /**
     * Whether a host showing [fp], its name, and [pq], its ML-DSA-87 fingerprint, is this record:
     * the names agree or the ML-DSA-87 pins do. Null when neither pair has both sides, and then
     * only the address may decide. A record a join made is none of them: it is met through its
     * invite, and anyone on the network may advertise its public pin. Mirrors the Rust
     * `KnownHost::names`.
     */
    fun names(fp: String?, pq: String?): Boolean? {
        if (onlyJoined) return false
        val byName = samePin(fpHex, fp)
        val byPin = samePin(pqPin, pq)
        return if (byName == true || byPin == true) true else byName ?: byPin
    }

    /**
     * This record re-pointed at [to]:[toPort], remembering the address it leaves. One the player
     * gave stays in [addedAddresses] with its own port, so it is not kept a second time.
     */
    fun movedTo(to: String, toPort: Int): KnownHost = copy(
        address = to,
        port = toPort,
        prevAddresses = ((if (isAdded(address, port)) emptyList() else listOf(address)) + prevAddresses)
            .filter { it != to }.distinct().take(PREV_ADDRESSES_MAX),
    )

    /** Whether the player gave this host [address]:[port]. */
    fun isAdded(address: String, port: Int): Boolean = HostAddr(address, port) in addedAddresses

    /**
     * This record keeping [address]:[port] as one the player gave. The host stays where it
     * answers: the sweep moves it.
     */
    fun withAddress(address: String, port: Int): KnownHost =
        if (address.isEmpty() || isAdded(address, port)) {
            this
        } else {
            copy(addedAddresses = addedAddresses + HostAddr(address, port), prevAddresses = prevAddresses - address)
        }

    /** This record without [address]:[port] among the ones the player gave. It stays where it is. */
    fun withoutAddress(address: String, port: Int): KnownHost =
        copy(addedAddresses = addedAddresses - HostAddr(address, port))

    /**
     * This record after an address was typed into its Addresses list. A host with a pin keeps
     * it beside the one in use, and the sweep moves there when the host answers. A host with no
     * pin is asked at one address only, so it moves there and forgets the one it had: nothing
     * ever answered there as this host.
     */
    fun given(address: String, port: Int): KnownHost =
        if (fpHex.isNotEmpty()) {
            withAddress(address, port)
        } else {
            retyped(address, port).let { it.copy(prevAddresses = it.prevAddresses - this.address) }
        }

    /**
     * This host's addresses as its page lists them: the one in use, then the ones the player
     * gave, then the ones the host left, which share its port.
     */
    fun addressRows(): List<AddressRow> {
        fun row(a: String, p: Int, inUse: Boolean) = AddressRow(a, p, inUse, isAdded(a, p))
        return listOf(row(address, port, true)) +
            addedAddresses.filter { it != HostAddr(address, port) }.map { row(it.address, it.port, false) } +
            prevAddresses.filter { it != address && !isAdded(it, port) }.map { row(it, port, false) }
    }

    /**
     * This record after a person's edit of its address or port: the new one is theirs, in place
     * of the one edited when that was theirs too, and the record moves there.
     */
    fun retyped(to: String, toPort: Int): KnownHost =
        if (to == address && toPort == port) {
            this
        } else {
            withoutAddress(address, port).withAddress(to, toPort).movedTo(to, toPort)
        }

    /**
     * This record holding what [old], a record with no pin that turned out to be this host, held
     * and this one lacks, and its address as one the player gave, which the address of a record
     * with no pin always is. Not carried: [clipboardSync], a decision about a certificate, and
     * the id.
     */
    fun absorbing(old: KnownHost): KnownHost = copy(
        name = if ((name.isEmpty() || name == address) && old.name.isNotEmpty() && old.name != old.address) {
            old.name
        } else {
            name
        },
        mac = mac.ifEmpty { old.mac },
        os = os.ifEmpty { old.os },
        mgmtPort = mgmtPort ?: old.mgmtPort,
        presetId = presetId ?: old.presetId,
        pinnedPresetIds = pinnedPresetIds.ifEmpty { old.pinnedPresetIds },
        gamePresets = gamePresets.ifEmpty { old.gamePresets },
        asProfile = asProfile ?: old.asProfile,
        lastUsed = lastUsed ?: old.lastUsed,
        keepAddress = keepAddress || old.keepAddress,
    ).let { kept ->
        (old.addedAddresses + HostAddr(old.address, old.port)).fold(kept) { h, a -> h.withAddress(a.address, a.port) }
    }

    /**
     * This record with [advertised] as the host's own name. [name] moves with it only while it
     * is still the name the host last advertised, so a name the player typed stays. Mirrors the
     * Rust `KnownHost::follow_advert_name`.
     */
    fun followingName(advertised: String): KnownHost = copy(
        name = if (advertName.isNotEmpty() && name == advertName) advertised else name,
        advertName = advertised,
    )

    companion object {
        /** How many left-behind addresses a host keeps. */
        const val PREV_ADDRESSES_MAX = 3
    }

    /**
     * Where this host's management API actually is: the port learned from its advert, else
     * [io.unom.punktfunk.kit.library.DEFAULT_MGMT_PORT].
     * The twin of the Apple client's `StoredHost.effectiveMgmtPort` and the Rust
     * `KnownHost::effective_mgmt_port`. Resolve through this — the constant is the FALLBACK, not
     * the answer.
     */
    val effectiveMgmtPort: Int
        get() = mgmtPort ?: io.unom.punktfunk.kit.library.DEFAULT_MGMT_PORT
}

/**
 * One line of a host's Addresses list ([KnownHost.addressRows]). [inUse]: the address the host
 * is dialled at. [added]: one the player gave; the others are where the host was found.
 */
data class AddressRow(val address: String, val port: Int, val inUse: Boolean, val added: Boolean) {
    /**
     * The address as a person types it: the port only when it is not the default one, an IPv6
     * address then in brackets.
     */
    val text: String
        get() = when {
            port == DeepLinks.DEFAULT_PORT -> address
            ':' in address -> "[$address]:$port"
            else -> "$address:$port"
        }
}

/**
 * Persists trusted hosts — the pinned-fingerprint store *and* the saved-hosts list — keyed by
 * [KnownHost.id]. Plain `SharedPreferences` in app-private storage: pinned fingerprints are public
 * host identities, not secrets; the property we need is integrity, which app sandboxing provides.
 * What an invite keeps secret is not in these records: it is in [InviteSecrets].
 *
 * Records are keyed by the minted stable id, not by `"address:port"`: editing a host's address
 * re-keys nothing, and a durable reference can point at a host. [migrate] moves a store keyed
 * the old way over in one pass — see its doc for what else rides along.
 */
class KnownHostStore(context: Context, secrets: SecretText = IdentityStore(context).invites) {
    private val prefs =
        context.applicationContext.getSharedPreferences(PREFS_HOSTS, Context.MODE_PRIVATE)
    private val inviteSecrets = InviteSecrets(secrets)

    init {
        migrateIfNeeded(context)
    }

    /**
     * The trusted record for [address]:[port], or `null` if this host has never been trusted.
     * A pinned record beats an unpinned placeholder saved at the same address. An address can
     * carry more than one identity — both OS installs of a dual-boot box answer at one lease —
     * so a caller holding a fingerprint or a card asks [resolve] instead. A record a join made
     * is met only through its invite, never at an address.
     */
    fun get(address: String, port: Int): KnownHost? {
        val at = all().filter { it.address == address && it.port == port }
        return at.firstOrNull { it.p256Pin.isNotEmpty() } ?: at.firstOrNull { it.fpHex.isEmpty() }
    }

    /**
     * The unpinned placeholder saved at [address]:[port], or `null`. A record pinned there is an
     * identity the address does not name on its own: it may be the other OS of the same box.
     */
    fun placeholderAt(address: String, port: Int): KnownHost? =
        all().firstOrNull { it.address == address && it.port == port && it.fpHex.isEmpty() }

    /**
     * The record a dial is about. With a pin: the record pinned to [fpHex], else the placeholder
     * at [address]:[port] waiting for one — never a record pinned to another fingerprint, which
     * at a shared address is the other OS of a dual-boot box. An empty [fpHex] is a card saved
     * without a pin: its placeholder only. `null` is a bare typed address, and [get] answers.
     * Mirrors the Rust `KnownHosts::resolve`.
     */
    fun resolve(fpHex: String?, address: String, port: Int): KnownHost? =
        if (fpHex == null) get(address, port) else getByFp(fpHex) ?: placeholderAt(address, port)

    /**
     * The trusted record pinned to [fpHex], or `null`. An empty fingerprint is not a key: it
     * would match the first unpinned placeholder, which is never the one meant.
     */
    fun getByFp(fpHex: String): KnownHost? =
        if (fpHex.isEmpty()) null else all().firstOrNull { it.fpHex.equals(fpHex, true) }

    /** The trusted record with this stable [id], or `null` — the lookup a binding or link uses. */
    fun byId(id: String): KnownHost? = prefs.getString(id, null)?.let(::parse)

    /**
     * Pin (or update) a trusted host — upsert by [KnownHost.id]. An edit that moves the address or
     * port is a plain save: the key is the identity, not the address. A record saved without the
     * invite it had takes the invite's secrets with it.
     */
    fun save(host: KnownHost) {
        if (host.invite == null && byId(host.id)?.invite != null) dropSecrets(host)
        prefs.edit().putString(host.id, encode(host)).apply()
    }

    /**
     * Trust (or re-trust) the host at [address]:[port] with the fingerprint it presented.
     *
     * When a record already exists there — a re-pair after the host's identity changed, an
     * approval that upgrades a TOFU record to paired — it keeps its identity and everything the
     * user set on it: the stable [KnownHost.id] (so preset bindings, pinned cards and any
     * `punktfunk://` shortcut still point at it), the per-host clipboard decision, the binding,
     * the pins and the learned MACs. Only the pin and paired flag are refreshed, plus [name] on a
     * placeholder taking its first pin: a pinned record keeps the name the user knows it by, even
     * when a dial meant for another card at this address landed on it. A record that keeps its
     * address stays there; one that moves keeps the address it leaves. Returns the stored record.
     *
     * One card per host: when the pin's record answers at an address a placeholder was saved
     * at, the placeholder folds into it ([KnownHost.absorbing]) and is gone.
     *
     * The record is found by its PIN wherever it now answers, so re-pairing a host that moved
     * lease re-points the one record instead of forking a second with the same fingerprint;
     * failing that, an unpinned placeholder saved at this address takes the pin. A record
     * pinned to a DIFFERENT fingerprint is a different host and is left alone — a dual-boot box
     * answers at one lease with one MAC and a certificate per OS, so trusting the second OS
     * would otherwise overwrite the first one's record.
     *
     * A new pairing clears [KnownHost.pqPin] and [KnownHost.pqConfirmed]: the caller saves the
     * ML-DSA-87 pin it brought with [learnPqPin].
     */
    fun trust(address: String, port: Int, name: String, fpHex: String, paired: Boolean): KnownHost {
        val pinned = getByFp(fpHex)
        val placeholder = placeholderAt(address, port)
        var host = (pinned ?: placeholder)?.trusted(address, port, name, fpHex, paired)
            ?: KnownHost(address, port, name, fpHex, paired, addedAt = nowSecs())
        if (pinned != null && placeholder != null) {
            host = host.absorbing(placeholder)
            remove(placeholder)
        }
        save(host)
        return host
    }

    /**
     * The certificate [fpHex] answered at [address]:[port], an address a person typed. When a
     * saved host holds that pin, the address joins its record as one the player gave, a
     * placeholder saved there folds in, and the record is returned: no card is added and nothing
     * pairs. `null` when no saved host holds the pin.
     */
    fun join(fpHex: String, address: String, port: Int): KnownHost? {
        val pinned = getByFp(fpHex) ?: return null
        val placeholder = placeholderAt(address, port)
        val host = (placeholder?.let(pinned::absorbing) ?: pinned).withAddress(address, port)
        placeholder?.let(::remove)
        if (host != pinned) save(host)
        return host
    }

    /**
     * A placeholder at [address]:[port] answered a sweep as the certificate [fpHex]: it folds
     * into the saved host of that pin ([join]). With [moveThere], for a host that answered
     * nowhere else, the host also moves there unless it keeps its address.
     */
    fun foldAnswered(fpHex: String, address: String, port: Int, moveThere: Boolean) {
        val host = join(fpHex, address, port) ?: return
        if (moveThere && !host.keepAddress) save(host.movedTo(address, port))
    }

    /**
     * Keep the ML-DSA-87 pin a connect to [host] learned ([parsePqPin]), pending or confirmed
     * ([KnownHost.learning]). No-op when the record is gone or already holds it.
     */
    fun learnPqPin(host: KnownHost, learned: LearnedPin) {
        val h = byId(host.id) ?: return
        val next = h.learning(learned)
        if (next != h) save(next)
    }

    /** Stamp now as [host]'s last connect. No-op when the record is gone. */
    fun touchLastUsed(host: KnownHost) {
        val h = byId(host.id) ?: return
        save(h.copy(lastUsed = nowSecs()))
    }

    /**
     * Learn [host]'s Wake-on-LAN MAC(s) from its live advert, once; true if it saved them. No-op
     * when the record is gone, the list is empty, or a MAC is saved: the fingerprint an advert matched on is broadcast in
     * clear, and a sleeping host sends no advert to correct a wrong MAC. As `apply_advert` in
     * `pf-client-core`.
     *
     * Keyed by the record the caller matched, re-read by its id: an address names more than one
     * record once a dual-boot box has both its OS installs saved.
     */
    fun learnMac(host: KnownHost, mac: List<String>): Boolean {
        if (mac.isEmpty()) return false
        val h = byId(host.id) ?: return false
        if (h.mac.isNotEmpty()) return false
        save(h.copy(mac = mac))
        return true
    }

    /**
     * Learn/refresh [host]'s OS-identity chain from its live advert — same contract as
     * [learnMac]: no-op when the record is gone, empty, or unchanged. Keyed by the record for
     * the same reason, and it matters most here: the chain draws the card's OS mark, so the
     * wrong record would take the neighbouring OS's icon.
     */
    fun learnOs(host: KnownHost, os: String) {
        if (os.isEmpty()) return
        val h = byId(host.id) ?: return
        if (h.os == os) return
        save(h.copy(os = os))
    }

    /**
     * Follow the name [host] advertises ([KnownHost.followingName]) — same contract as
     * [learnMac]. Returns whether anything was written.
     */
    fun learnName(host: KnownHost, advertised: String): Boolean {
        if (advertised.isEmpty()) return false
        val h = byId(host.id) ?: return false
        if (h.advertName == advertised) return false
        save(h.followingName(advertised))
        return true
    }

    /**
     * Learn/refresh a saved host's management-API port from its live advert — same contract as
     * [learnMac]. This is the one that keeps a moved mgmt port working once mDNS isn't reachable.
     */
    fun learnMgmtPort(host: KnownHost, mgmtPort: Int) {
        if (mgmtPort <= 0) return
        val h = byId(host.id) ?: return
        if (h.mgmtPort == mgmtPort) return
        save(h.copy(mgmtPort = mgmtPort))
    }

    /**
     * Re-point a pinned host at the address it just answered a probe from, matched by
     * fingerprint — the record's identity, which neither a new DHCP lease nor a VPN changes.
     * Every dial, library fetch and wake reads the saved address. The one it leaves is kept in
     * [KnownHost.prevAddresses], so the sweep can find the host there again. Unpinned records
     * are left alone: the address is all that names them, and a record that keeps its address
     * stays put. No-op, and no write, when unchanged. Returns whether anything moved.
     */
    fun learnAddress(fpHex: String, address: String, port: Int): Boolean {
        if (fpHex.isEmpty() || address.isBlank() || port !in 1..65535) return false
        val h = getByFp(fpHex) ?: return false
        if (h.keepAddress || (h.address == address && h.port == port)) return false
        save(h.movedTo(address, port))
        return true
    }

    // ---- invites -------------------------------------------------------------------------------

    /**
     * The saved host [invite] leads to: one that holds its ML-DSA-87 pin, pending or confirmed.
     * Nothing else in a link picks a record. Of two such hosts, the one saved with this invite.
     */
    fun invited(invite: HostInvite): KnownHost? {
        val holds = all().filter { samePin(it.pqPin, invite.pq) == true }
        return holds.firstOrNull { holds.size > 1 && isSame(it, invite) } ?: holds.firstOrNull()
    }

    /** Whether [host] was saved with this very [invite]: one server and one code there. */
    private fun isSame(host: KnownHost, invite: HostInvite): Boolean =
        host.invite?.server == invite.server && secretOf(host)?.code == invite.code

    /** [host]'s secrets; null also where they can't be read. */
    private fun secretOf(host: KnownHost): InviteSecrets.Secret? =
        runCatching { inviteSecrets.all()[host.id] }.getOrNull()

    /**
     * [host]'s invite with its secrets, for a join. Null for a host without one, for one whose
     * secrets stayed on another phone, and for one whose code no link carries any more. Throws when they can't be read. Off the main thread.
     */
    fun inviteOf(host: KnownHost): HostInvite? {
        val saved = host.invite ?: return null
        return inviteSecrets.all()[host.id]?.takeIf { it.code.length == INVITE_CODE_LEN }
            ?.let { HostInvite(saved.server, it.code, saved.pq, it.rejoin) }
    }

    /**
     * [invite] with the rejoin token it came with, if a saved host holds this very invite. A link
     * with another server or code gets none, though it names the same host's pin: a proof of the
     * token shown to another server could be shown again to the host's own. Through such a link
     * the device asks as if for the first time.
     */
    fun withRejoin(invite: HostInvite): HostInvite =
        invite.copy(rejoin = invited(invite)?.takeIf { isSame(it, invite) }?.let(::secretOf)?.rejoin.orEmpty())

    /**
     * A join through [invite] got in, which proved its ML-DSA-87 pin: the saved host that holds
     * the pin ([invited]), else a new record without an address or a P-256 pin, is paired and
     * takes the pin, the invite, the new [rejoin] token and [hostName], the host's own name. A
     * new record goes by [label] while the host gives no name. Returns the saved record.
     */
    fun joined(invite: HostInvite, label: String, rejoin: String, hostName: String): KnownHost {
        val host = invited(invite)
            // As if advertised, so the card follows the name the host gives.
            ?: KnownHost("", DeepLinks.DEFAULT_PORT, label, invite.key, true, addedAt = nowSecs(), advertName = label)
        // The session is open: a failed write costs the next join, never this one.
        runCatching { inviteSecrets.put(host.id, InviteSecrets.Secret(invite.code, rejoin)) }
            .onFailure { Log.w(TAG, "an invite's secrets not kept", it) }
        val next = (if (hostName.isEmpty()) host else host.followingName(hostName)).copy(
            paired = true,
            lastUsed = nowSecs(),
            pqPin = invite.pq,
            pqConfirmed = true,
            invite = SavedInvite(invite.server, invite.pq),
        )
        save(next)
        return next
    }

    /** A join found [invite] ended. Only the records that hold that very invite change ([endInvite]). */
    fun inviteEnded(invite: HostInvite) = all().filter { isSame(it, invite) }.forEach(::endInvite)

    /**
     * Nothing joins through [host]'s invite any more. A record with an address and a P-256 pin
     * drops it, so its card dials the address again; any other is marked as ended.
     */
    fun endInvite(host: KnownHost) =
        save(host.copy(invite = if (dials(host)) null else host.invite?.copy(ended = true)))

    /** The saved host with this very [invite] that this device also paired with at an address. */
    fun pairedBeside(invite: HostInvite): KnownHost? = all().firstOrNull { dials(it) && isSame(it, invite) }

    /** Whether a pairing proved [host]'s address. A join proves none. */
    private fun dials(host: KnownHost): Boolean = host.address.isNotEmpty() && host.p256Pin.isNotEmpty()

    private fun dropSecrets(host: KnownHost) {
        runCatching { inviteSecrets.put(host.id, null) }
            .onFailure { Log.w(TAG, "an invite's secrets not removed", it) }
    }

    /** Forget [host] (the next connect re-pairs / re-TOFUs). */
    fun remove(host: KnownHost) {
        if (host.invite != null) dropSecrets(host)
        prefs.edit().remove(host.id).apply()
    }

    /** All trusted hosts, name-sorted — backs the saved-hosts list. */
    fun all(): List<KnownHost> = prefs.all
        .filterKeys { it != K_SCHEMA }
        .values
        .mapNotNull { (it as? String)?.let(::parse) }
        .sortedWith(nameOrder { it.name })

    /**
     * One-time move from the `"address:port"`-keyed schema to id-keyed records, run on first
     * construction after the upgrade and never again ([K_SCHEMA] records that it happened).
     *
     * It is deliberately ONE pass, not three: the store is being rewritten anyway, and every extra
     * migration pass is another chance to strand somebody's hosts. So the same pass mints the
     * stable id, re-keys the record onto it, and copies the retiring GLOBAL clipboard-sync setting
     * onto every host — behaviour-preserving, since every host was following that one value.
     */
    private fun migrateIfNeeded(context: Context) {
        if (prefs.getInt(K_SCHEMA, 0) >= SCHEMA_VERSION) return
        val settings =
            context.applicationContext.getSharedPreferences(PREFS_SETTINGS, Context.MODE_PRIVATE)
        // Fallback false: an install that never wrote the global gets the secure default, not an
        // implicit on. A global the user DID set — either way — still lands on every host,
        // which is the behaviour-preserving half below.
        val result = migrate(prefs.all, settings.getBoolean(K_GLOBAL_CLIPBOARD_SYNC, false))
        // `commit`, not `apply`: the re-keyed records and the schema flag are one atomic write to
        // disk, and the global below is only retired once that write has landed. With `apply` a
        // process death in between could drop the old global while the hosts that were supposed to
        // inherit it were still only in memory. Once, on one small file, on an upgrade.
        val written = prefs.edit().apply {
            result.removals.forEach(::remove)
            result.writes.forEach { (k, v) -> putString(k, v) }
            putInt(K_SCHEMA, SCHEMA_VERSION)
        }.commit()
        if (written && settings.contains(K_GLOBAL_CLIPBOARD_SYNC)) {
            settings.edit().remove(K_GLOBAL_CLIPBOARD_SYNC).apply()
        }
    }

    private fun parse(s: String): KnownHost? = decode(s)

    companion object {
        private const val TAG = "PunktfunkHosts"

        /** The prefs file holding the host records. */
        private const val PREFS_HOSTS = "punktfunk_hosts"

        /** The app's settings file — read once by [migrate] for the retiring global. */
        private const val PREFS_SETTINGS = "punktfunk_settings"

        /**
         * The global clipboard-sync key this migration retires. Clipboard sync is a decision about
         * a HOST (design §3, tier H), so it lives on the record; the global is read once, to
         * seed every host, and then deleted.
         */
        private const val K_GLOBAL_CLIPBOARD_SYNC = "clipboard_sync"

        /** Schema marker inside the hosts file. Reserved — never a host record. */
        private const val K_SCHEMA = "__schema"

        /** 1 = id-keyed records with per-host clipboard sync, preset binding and pins. */
        private const val SCHEMA_VERSION = 1

        /** What [migrate] decided: entries to write, and (old) keys to drop. */
        data class Migration(val writes: Map<String, String>, val removals: Set<String>)

        /**
         * The pure half of the store migration, over a raw prefs snapshot ([entries] as returned by
         * `SharedPreferences.all`) — so it can be tested against a real pre-migration blob without
         * an Android runtime.
         *
         * Every host record survives with its address, port, name, pin, paired flag and MACs
         * intact, gains a minted [KnownHost.id], moves to that key, and takes
         * [globalClipboardSync] as its own [KnownHost.clipboardSync]. Entries that aren't parsable
         * host records are left alone: they were already invisible (`all()` skipped them), and
         * deleting things we don't understand is not this pass's job.
         */
        fun migrate(entries: Map<String, Any?>, globalClipboardSync: Boolean): Migration {
            val writes = mutableMapOf<String, String>()
            val removals = mutableSetOf<String>()
            for ((key, raw) in entries) {
                if (key == K_SCHEMA) continue
                val json = (raw as? String)?.let { runCatching { JSONObject(it) }.getOrNull() }
                    ?: continue
                if (!json.has("addr") || !json.has("port")) continue
                val id = json.optString("id", "").ifEmpty { newRecordId() }
                json.put("id", id)
                json.put("clip", json.optBoolean("clip", globalClipboardSync))
                writes[id] = json.toString()
                if (key != id) removals += key
            }
            return Migration(writes, removals)
        }

        /**
         * Parse a free-typed Wake-on-LAN field into normalized `aa:bb:cc:dd:ee:ff` entries (comma /
         * space / newline separated). Anything that isn't six colon-separated hex octets is dropped;
         * an empty result clears the host's MAC. Mirrors the Apple client's `AddHostSheet.parseMacs`.
         */
        fun parseMacs(s: String): List<String> = s
            .split(',', ';', ' ', '\n', '\t')
            .map { it.trim().lowercase() }
            .filter { m ->
                // Exactly six octets, each two literal hex digits. (Not toIntOrNull(16) — that accepts
                // a leading +/- sign, so "aa:bb:cc:dd:ee:-1" would wrongly pass.)
                m.split(":").let { o ->
                    o.size == 6 && o.all { it.length == 2 && it.all { c -> c in '0'..'9' || c in 'a'..'f' } }
                }
            }

        /** The stored JSON for one record — also the shape [migrate] upgrades into. */
        internal fun encode(host: KnownHost): String = JSONObject()
            .put("id", host.id)
            .put("addr", host.address)
            .put("port", host.port)
            .put("name", host.name)
            .put("fp", host.fpHex.lowercase())
            .put("paired", host.paired)
            .put("mac", host.mac.joinToString(","))
            .put("os", host.os)
            .put("mgmt", host.mgmtPort ?: 0)
            .put("clip", host.clipboardSync)
            .put("preset", host.presetId ?: "")
            .put("pins", JSONArray(host.pinnedPresetIds))
            .put("game_presets", JSONObject(host.gamePresets))
            // The pre-rename keys too, so an older build of this app keeps the bindings.
            .put("profile", host.presetId ?: "")
            .put("game_profiles", JSONObject(host.gamePresets))
            .put("prev_addrs", JSONArray(host.prevAddresses))
            .put(
                "added_addrs",
                JSONArray(host.addedAddresses.map { JSONObject().put("addr", it.address).put("port", it.port) }),
            )
            .put("added", host.addedAt ?: 0)
            .put("last_used", host.lastUsed ?: 0)
            // Not `profile`: that key is the old spelling of the settings preset.
            .put("as_profile", host.asProfile?.toJson() ?: JSONObject.NULL)
            .put("advert_name", host.advertName)
            .put("keep_addr", host.keepAddress)
            .put("pq_pin", host.pqPin.lowercase())
            .put("pq_confirmed", host.pqConfirmed)
            .put(
                "invite",
                host.invite?.let { JSONObject().put("server", it.server).put("pq", it.pq).put("ended", it.ended) }
                    ?: JSONObject.NULL,
            )
            .toString()

        /** One stored record, or null when it does not parse. */
        internal fun decode(s: String): KnownHost? = runCatching {
            val j = JSONObject(s)
            KnownHost(
                address = j.getString("addr"),
                port = j.getInt("port"),
                name = j.getString("name"),
                fpHex = j.getString("fp"),
                paired = j.optBoolean("paired", false),
                mac = j.optString("mac", "").split(",").map { it.trim() }.filter { it.isNotEmpty() },
                os = j.optString("os", ""),
                // 0 (or absent) = never learned. `optInt` cannot express "missing", hence the sentinel
                // rather than a bare default — a record without this field must decode to null and
                // take the default port in [effectiveMgmtPort], not port 0.
                mgmtPort = j.optInt("mgmt", 0).takeIf { it > 0 },
                // A record without an id (hand-edited, or from the schema [migrate] upgrades) gets
                // one here: minting keeps the parse total rather than dropping a host.
                id = j.optString("id", "").ifEmpty { newRecordId() },
                clipboardSync = j.optBoolean("clip", false),
                // `profile` and `game_profiles` are the pre-rename keys, read when the new key is absent.
                presetId = j.optString(newOrOld(j, "preset", "profile"), "").ifEmpty { null },
                pinnedPresetIds = stringList(j.optJSONArray("pins")),
                gamePresets = stringMap(
                    j.optJSONObject(newOrOld(j, "game_presets", "game_profiles")),
                ),
                prevAddresses = stringList(j.optJSONArray("prev_addrs")),
                addedAddresses = addrList(j.optJSONArray("added_addrs")),
                // 0 (or absent) = never stamped, the same sentinel as `mgmt`.
                addedAt = j.optLong("added", 0).takeIf { it > 0 },
                lastUsed = j.optLong("last_used", 0).takeIf { it > 0 },
                asProfile = ProfilePick.fromJson(j.optJSONObject("as_profile")),
                advertName = j.optString("advert_name", ""),
                keepAddress = j.optBoolean("keep_addr", false),
                pqPin = j.optString("pq_pin", ""),
                pqConfirmed = j.optBoolean("pq_confirmed", false),
                invite = j.optJSONObject("invite")
                    ?.let { SavedInvite(it.getString("server"), it.getString("pq"), it.optBoolean("ended")) },
            )
        }.getOrNull()

        /** [new] when the record has it, else its pre-rename spelling [old]. */
        private fun newOrOld(j: JSONObject, new: String, old: String): String =
            if (j.has(new)) new else old

        private fun stringList(a: JSONArray?): List<String> {
            if (a == null) return emptyList()
            return (0 until a.length()).mapNotNull { a.optString(it, "").ifEmpty { null } }
        }

        private fun addrList(a: JSONArray?): List<HostAddr> {
            if (a == null) return emptyList()
            return (0 until a.length()).mapNotNull { a.optJSONObject(it) }
                .filter { it.optString("addr").isNotEmpty() }
                .map { HostAddr(it.getString("addr"), it.optInt("port")) }
        }

        private fun stringMap(o: JSONObject?): Map<String, String> {
            if (o == null) return emptyMap()
            return o.keys().asSequence()
                .mapNotNull { k -> o.optString(k, "").ifEmpty { null }?.let { k to it } }
                .toMap()
        }
    }
}

/**
 * A fresh stable record identity: a lowercase UUID v4, the shape the Apple client's
 * `StoredHost.id` (printed upper case) and the Rust `KnownHost.id` use, so a `punktfunk://` host
 * reference is one grammar everywhere.
 */
fun newRecordId(): String = UUID.randomUUID().toString()

/** Unix seconds, the unit [KnownHost.addedAt] and [KnownHost.lastUsed] are stored in. */
fun nowSecs(): Long = System.currentTimeMillis() / 1000
