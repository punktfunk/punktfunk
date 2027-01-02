package io.unom.punktfunk.kit

/**
 * The single JNI seam to `libpunktfunk_android.so` (the Rust-heavy client core).
 *
 * Symbols are implemented in `clients/android/native`. This object is intentionally thin —
 * all protocol logic lives in Rust (`punktfunk-core` + the connector); Kotlin only marshals.
 */
object NativeBridge {
    init {
        System.loadLibrary("punktfunk_android")
    }

    /**
     * Mint a fresh persistent self-signed identity, returned as
     * `"<certPem>\n-----PUNKTFUNK-KEY-----\n<keyPem>"`, or `""` on error. Kotlin persists it
     * (Keystore-wrapped via `IdentityStore`) and only calls this again when the store is empty.
     */
    external fun nativeGenerateIdentity(): String

    /**
     * Mint this device's ML-DSA-87 identity, in [nativeGenerateIdentity]'s form, or `""` on error.
     * Kept beside the P-256 one (`IdentityStore`), and handed to every connect with it.
     */
    external fun nativeGenerateIdentityMldsa87(): String

    /**
     * Connect as [ConnectRequest.toJson] describes. Returns an opaque session handle, or `0` on
     * failure ([nativeTakeLastError] says why). Pair with exactly one [nativeClose].
     * [takeOver]: the player said yes to taking the profile from whoever uses it, for this dial.
     */
    external fun nativeConnect(requestJson: String, takeOver: Boolean): Long

    /**
     * [nativeConnect] for a profile on a person's own account. [promptsUnlock]: this app asks for
     * the password after a `profile-locked` refusal. [secret] null sends no unlock; else [kind] 1
     * is the password as typed (UTF-8), 2 a key proof, and [enrollKey] null or the key to enrol
     * under [enrollAlg]. The bridge copies [secret]; the caller wipes its array after this returns.
     * An unlock needs a non-empty `pin_hex`, or this fails with the token "error" before dialing.
     */
    external fun nativeConnectWithUnlock(
        requestJson: String,
        takeOver: Boolean,
        promptsUnlock: Boolean,
        kind: Int,
        secret: ByteArray?,
        staySignedIn: Boolean,
        enrollAlg: Int,
        enrollKey: ByteArray?,
    ): Long

    /**
     * The 152 bytes a profile's unlock key signs (SHA-256 digest): [challenge], [seatId] as 32
     * lowercase hex characters, then this device's and the pinned box's certificate SHA-256.
     * The three arrays are 32 bytes each. Null for anything else.
     */
    external fun nativeProfileUnlockMessage(
        challenge: ByteArray,
        seatId: String,
        deviceFp: ByteArray,
        boxFp: ByteArray,
    ): ByteArray?

    /**
     * The 187 bytes a locked profile's unlock key signs (SHA-256 digest): [challenge], [profileId]
     * (1 to 64 of `[A-Za-z0-9_-]`) zero-padded to 64 bytes, then this device's and the pinned box's
     * certificate SHA-256. The three arrays are 32 bytes each. Null for anything else.
     */
    external fun nativeLockedProfileUnlockMessage(
        challenge: ByteArray,
        profileId: String,
        deviceFp: ByteArray,
        boxFp: ByteArray,
    ): ByteArray?

    /**
     * The device code to show while the host's operator decides about the [nativeConnect] or
     * [nativeRequestAccess] in flight, `""` until the host asks and once [nativeCancelDial] ended
     * it. The host lists this device under that code: show no other one, and none before.
     */
    external fun nativePendingCode(): String

    /**
     * Ends the [nativeConnect] or [nativeRequestAccess] in flight, which then fails with
     * "timeout". `false` with none to end.
     */
    external fun nativeCancelDial(): Boolean

    /**
     * What the host on [handle] told this device as it let it in through an invite:
     * `{"rejoin","host_name"}`, the token for the next join as 32 hex and the host's own name,
     * which may be empty. Empty text for a connect without an invite. The token is a secret.
     */
    external fun nativeJoined(handle: Long): String

    /** 64-hex SHA-256 of the cert the host presented on [handle]; valid after a successful connect. */
    external fun nativeHostFingerprint(handle: Long): String

    /**
     * The host's ML-DSA-87 pin the connect on [handle] learned: 33 bytes, `1` (pending: the next
     * connect dials it) or `2` (confirmed: this connect ran on it), then the pin. Null: nothing
     * learned, keep what is saved. Read with [io.unom.punktfunk.kit.security.parsePqPin].
     */
    external fun nativePqPin(handle: Long): ByteArray?

    /** The session on [handle] started on a screen another device opened and sized. */
    external fun nativeSharesScreen(handle: Long): Boolean

    /** Why the session on [handle] did not get the screen it asked for, as the host's echo says:
     *  `0` as asked (also with no echo), `1` not allowed, `2` monitors held, `3` unavailable,
     *  `4` no monitors. */
    external fun nativeScreenRoleReason(handle: Long): Int

    /**
     * Has the underlying QUIC session ended? `true` once the connection closed — a host suspend /
     * crash / network drop idle-timed it out (`quic::endpoint::DEFAULT_IDLE_TIMEOUT`), or the host
     * closed it — from then on no frame ever arrives and the video sits frozen on its last one.
     * The stream watchdog polls this (~1 Hz) to leave a dead stream and return to the menu, where
     * the user can Wake-on-LAN the host, instead of stranding them on a frozen frame. `false` on a
     * `0` handle. Cheap (one atomic load); UI-safe.
     */
    external fun nativeSessionEnded(handle: Long): Boolean

    /**
     * What the session's end means, as a [SessionEndClass] ordinal — decode with
     * [SessionEndClass.fromNative]. The core reads the end reason and the typed close together.
     * `0` (UNKNOWN) before it ends, or on a `0` handle. Cheap; UI-safe.
     */
    external fun nativeEndClass(handle: Long): Int

    /** The token of the session's typed close, as `ConnectErrors` reads it; `""` for none. */
    external fun nativeEndReject(handle: Long): String

    /**
     * What the host said with that close, as [nativeLaunchRefusal]'s `{"id", "message", "params"}`
     * ([HostText.message]); `""` when it said nothing.
     */
    external fun nativeEndRejectMessage(handle: Long): String

    /** A new [RedialBudget]'s key. Free it with [nativeRedialFree]. */
    external fun nativeRedialNew(): Long

    external fun nativeRedialFree(key: Long)

    /** Milliseconds before the next redial; -1 once the budget is spent, or for a stale key. */
    external fun nativeRedialNextMs(key: Long): Long

    /** A redial connected and its stream is up. */
    external fun nativeRedialStreamed(key: Long)

    /**
     * Milliseconds before dialing again a host that refused a connect with [token]
     * ([nativeTakeLastError]), [sinceFirstMs] after its first such refusal (-1: the first);
     * -1 = show the refusal. The woken-host rule every client shares.
     */
    external fun nativeWakeRedialDelayMs(autoWake: Boolean, token: String, sinceFirstMs: Long): Long

    /** [nativeWakeRedialDelayMs] for a session that ended: its close counts only before any frame. */
    external fun nativeSessionWakeRedialDelayMs(handle: Long, autoWake: Boolean, sinceFirstMs: Long): Long

    /**
     * The session's live access state as `[grants, remainingSecs, updateSeq]`, or `null` on a `0`
     * handle. `grants` is a [SessionAccess] bitmask; `remainingSecs` counts down to the access
     * expiry (`0` = permanent); `updateSeq` increments once per `AccessUpdate` the host sent
     * (latest-wins — the state IS the fold, this counter is how a poller tells a fresh T−5 m /
     * T−1 m warning arrived and owes a toast). Seeded from the Welcome's access advert; an old
     * host reads as full control, permanent, exactly what such a host enforces. Poll ~1 Hz
     * alongside [nativeSessionEnded]. Cheap; safe on the UI thread.
     */
    external fun nativeAccessState(handle: Long): IntArray?

    /**
     * The host's sentence when it did not start this session's game (refused it, or it closed
     * again at once), as `{"id", "message", "params"}` for [HostText.launch]; "" otherwise. The
     * latest verdict wins, so poll it. Cheap; safe on the UI thread.
     */
    external fun nativeLaunchRefusal(handle: Long): String

    /**
     * What the host waits on before the first picture: the stage in bits 0–7 ([StartStage]), the
     * percent in bits 8–15, 255 when the host cannot tell. `0` until the host says, and from a
     * host too old to. Poll it until the first frame. Cheap; safe on the UI thread.
     */
    external fun nativeStartStatus(handle: Long): Int

    /**
     * A whole video frame has arrived. It was received, not shown: under the console's launch hold
     * there is no decoder. Poll it until it is true. Cheap; safe on the UI thread.
     */
    external fun nativeFrameArrived(handle: Long): Boolean

    /**
     * Run the SPAKE2 PIN ceremony on the ML-DSA-87 identity [pqCertPem]/[pqKeyPem], or on
     * [certPem]/[keyPem], which a host may refuse, when that is empty. Returns the host's
     * verified fingerprint (64-hex) to persist + pin, then ` 2 ` (confirmed) and its ML-DSA-87
     * pin (64-hex): `parsePaired` reads it. `""` on failure (wrong PIN / MITM / unreachable), with
     * the token `host-needs-update` for a host with no ML-DSA-87 certificate. Blocking — call off
     * the main thread.
     */
    external fun nativePair(
        host: String,
        port: Int,
        certPem: String,
        keyPem: String,
        pqCertPem: String,
        pqKeyPem: String,
        pin: String,
        name: String,
    ): String

    /**
     * Ask for access with no PIN and wait (up to `pf_client_core::trust::REQUEST_ACCESS_TIMEOUT`)
     * for the host's operator to approve; [nativePendingCode] has the code to show meanwhile.
     * [pinHex] and [pqPinHex] are the advert's `fp` and `pq`, the second `""` when it has none; a
     * host that advertised no `fp` pairs by PIN, and `""` comes back for it at once. Otherwise
     * returns what [nativePair] does, to persist as paired, or `""` with the cause in
     * [nativeTakeLastError]. Never streams. Blocking — call off the main thread.
     */
    external fun nativeRequestAccess(
        host: String,
        port: Int,
        certPem: String,
        keyPem: String,
        pqCertPem: String,
        pqKeyPem: String,
        pinHex: String,
        pqPinHex: String,
        name: String,
    ): String

    /**
     * The native client's log rendered as one text bundle, oldest first, prefixed by [header]
     * (this app's identity line) — the body for "Send logs to host" (`POST /api/v1/client-logs`
     * over the same mTLS client the library fetch uses). It is the newest `logring::MAX_BYTES` of
     * the file [nativeOpenLogFile] opened, earlier runs included, or the in-memory ring when none
     * is open. Never empty; reads the file, so call it off the main thread.
     */
    external fun nativeRenderLogs(header: String): String

    /** Keep every native log line in [dir]`/client.log` from now on, rotated at `MAX_BYTES`. */
    external fun nativeOpenLogFile(dir: String)

    /** Each line of [text] as an ERROR `pf.crash` line in the log, on disk before this returns. */
    external fun nativeLogCrash(text: String)

    /**
     * How the previous run ended: [summary] (`ApplicationExitInfo.toString()`) as one log line,
     * then, by [reason], the crashing thread of a native crash's tombstone or the main thread of
     * an ANR from [trace] (its `traceInputStream`, empty when Android kept none).
     */
    external fun nativeLogExit(summary: String, reason: Int, trace: ByteArray)

    /**
     * One `pf.wifi` line in the log ring above: why it was written, then the Wi-Fi link's signal
     * (dBm), transmit and receive rates (Mb/s), channel frequency (MHz) and
     * `WifiInfo.getWifiStandard()`. `-1` is unknown; a frequency ≤ 0 means off Wi-Fi.
     */
    external fun nativeLogWifiLink(
        reason: String,
        rssiDbm: Int,
        txMbps: Int,
        rxMbps: Int,
        freqMhz: Int,
        standard: Int,
    )

    /** One `pf.display` line in the log ring above, as written: displays, sound outputs, fold features. */
    external fun nativeLogDisplay(line: String)

    /**
     * One `pf.caps` line in the log ring above, as written: what this device brings, its
     * decoders and each controller it forwards.
     */
    external fun nativeLogCaps(line: String)

    /**
     * The machine token of the most recent failed [nativeConnect]/[nativePair], cleared on read
     * (`""` when none) — call right after a `0` handle / `""` fingerprint. A typed host rejection
     * yields its `RejectReason::as_str` token ("not-armed", "denied", "busy", …);
     * transport-level causes yield "crypto" (wrong PIN / identity mismatch), "timeout", "io", or
     * "error". Lets the UI say WHY a connect or pairing failed.
     */
    external fun nativeTakeLastError(): String

    /**
     * What the host said with the last refusal, as [nativeLaunchRefusal]'s `{"id", "message",
     * "params"}` ([HostText.message]), cleared on read; "" when it said nothing.
     */
    external fun nativeTakeLastRefusal(): String

    /**
     * Signal a **deliberate** user disconnect on [handle] before [nativeClose]: the session closes
     * with `QUIT_CLOSE_CODE` so the host tears it down immediately instead of holding the keep-alive
     * linger for a reconnect. Call from an explicit disconnect gesture only — NOT from a
     * host-ended/network-drop end or an app-background (those keep the linger). No-op on `0`.
     */
    external fun nativeDisconnectQuit(handle: Long)

    /**
     * Ask the host to switch the live session to [width]×[height] at [refreshHz] with no reconnect.
     * [viewWidth]×[viewHeight] is the size the picture is shown at when the mode is larger (render
     * scale above 1x): a host that reads it encodes that instead. `0`×`0` names none, which
     * clears a view the host keeps; `-1`×`-1` keeps it, for a rate pick. Non-blocking: on
     * acceptance the stream continues at the new mode from a keyframe that carries its own
     * parameter sets; a rejection leaves the session unchanged.
     * `false` when the request could not be queued (a `0` handle, a closed session, or a
     * non-positive dimension).
     */
    external fun nativeRequestMode(
        handle: Long,
        width: Int,
        height: Int,
        refreshHz: Int,
        refreshMilliHz: Int,
        viewWidth: Int,
        viewHeight: Int,
    ): Boolean

    /** Tear down a session handle returned by [nativeConnect]. No-op on `0`. */
    external fun nativeClose(handle: Long)

    // ---- LAN discovery: mDNS browse of `_punktfunk._udp` in Rust (mdns-sd), polled by Kotlin ----
    // The caller holds the Wi-Fi MulticastLock for the browse lifetime; raw multicast *reception*
    // needs it. See io.unom.punktfunk.kit.discovery.HostDiscovery.

    /**
     * Start browsing `_punktfunk._udp` on the LAN. Returns an opaque discovery handle, or `0` on
     * failure. Pair with exactly one [nativeDiscoveryStop]. Cheap + non-blocking (spawns the mDNS
     * daemon + a worker thread).
     */
    external fun nativeDiscoveryStart(): Long

    /**
     * Put a fresh query on the wire for [handle] and reset the doubling re-query backoff, keeping
     * the daemon. This is the rescan: rebuilding the daemon re-binds :5353 and re-joins the
     * multicast groups, and a rebuild that fails leaves the device with no discovery at all.
     */
    external fun nativeDiscoveryRescan(handle: Long)

    /**
     * The current resolved-host snapshot for [handle]: newline-joined records, each
     * `key␟name␟addr␟port␟fp␟pair␟mac␟os␟mgmt` (`␟` = U+001F). Empty string = no hosts / `0`
     * handle. Poll ~1 Hz; cheap (a lock + string build), safe to call on the main thread.
     */
    external fun nativeDiscoveryPoll(handle: Long): String

    /**
     * Stop the browse. The worker thread sees the dropped receiver within 250 ms and shuts the
     * mDNS daemon down; this does not wait for it. No-op on `0`.
     */
    external fun nativeDiscoveryStop(handle: Long)

    /**
     * Send a Wake-on-LAN magic packet to wake a sleeping host. [macsCsv] is comma-separated MAC
     * addresses (`aa:bb:..,cc:dd:..`), learned from the host's mDNS `mac` TXT while it was online;
     * [lastIp] is the host's last-known IPv4 (or empty). Returns true if at least one datagram was
     * sent. No handle — callable without a live session. Do NOT call on the main thread (it does
     * blocking socket sends); run it on a background dispatcher.
     */
    external fun nativeWakeOnLan(macsCsv: String, lastIp: String): Boolean

    /**
     * `method path` with [body] over the host's stream port as this device, refusing any host
     * but [pinHex]. The identity is the ML-DSA-87 one, and [pinHex] the host's saved ML-DSA-87
     * pin, else its P-256 one. An empty [contentType] sends none. The reply as two bytes of
     * big-endian status, then its body; `[0, 1]` when the host has no ML-DSA-87 certificate and
     * needs an update; null when the port carried nothing, so HTTPS may. One connection per host
     * serves every call. Blocking; never on the main thread.
     */
    external fun nativeMgmtRequest(
        host: String,
        port: Int,
        certPem: String,
        keyPem: String,
        pinHex: String,
        method: String,
        path: String,
        contentType: String,
        body: ByteArray,
        timeoutMs: Int,
    ): ByteArray?

    /**
     * [nativeMgmtRequest]'s arguments, sent over HTTPS to the host's management port on core's
     * pinned TLS, which Android's own has no ML-DSA-87 certificates to match. The reply as two
     * bytes of big-endian status, then its body; `[0, 1]` as there; `[0, 0]` when the host is not
     * the pinned one, or moved to ML-DSA-87 while [pinHex] is its P-256 pin, so the device pairs
     * again; null when it did not answer. At most four calls to one host run at once, and the rest wait.
     * Blocking; never on the main thread.
     */
    external fun nativeHttpsRequest(
        host: String,
        port: Int,
        certPem: String,
        keyPem: String,
        pinHex: String,
        method: String,
        path: String,
        contentType: String,
        body: ByteArray,
        timeoutMs: Int,
    ): ByteArray?

    /**
     * A watch on the host's library over its stream port, as this device, refusing any host but
     * [pinHex], from [since]: the `event_seq` of the catalog on screen. `0` when none opened.
     * [io.unom.punktfunk.kit.library.LibraryWatch] drives it.
     */
    external fun nativeLibraryWatchOpen(
        host: String,
        port: Int,
        certPem: String,
        keyPem: String,
        pinHex: String,
        since: Long,
    ): Long

    /**
     * Waits up to [timeoutMs], 1000 at most, for a change: `1` the library changed since the last
     * `1`, `0` nothing yet, `-1` the host refused the watch, so stop asking. Blocking; one thread
     * calls it.
     */
    external fun nativeLibraryWatchNext(handle: Long, timeoutMs: Int): Int

    /** The seq a watch opened later on the same host resumes from; `0` for a gone handle. */
    external fun nativeLibraryWatchCursor(handle: Long): Long

    /** Ends the watch. Zero, stale and repeated closes are no-ops. */
    external fun nativeLibraryWatchClose(handle: Long)

    /**
     * Bounded QUIC reachability probe to [host]:[port] (mDNS-independent): the lowercase-hex
     * SHA-256 of the certificate that answered within [timeoutMs], or `null` if nothing did.
     * Lets a saved host reached over a routed network (Tailscale/VPN/another subnet) — which
     * never advertises on mDNS — still show as online.
     *
     * The handshake is unpinned, so the answer names whoever holds the address, not necessarily
     * your host: compare it with [io.unom.punktfunk.kit.discovery.Presence.isSelf]. Blocking
     * (builds its own runtime) — run on a background dispatcher, never the main thread.
     */
    external fun nativeProbe(host: String, port: Int, timeoutMs: Int): String?

    /**
     * Run the network check over this session and return its report: `[ceilingKbps, wall,
     * hasClean, cleanRateKbps, cleanLossPct, cleanJitterUs, clientIfaceKind, clientLinkMbps,
     * clientRcvbufKb, hostIfaceKind, hostLinkMbps, hostSndbufKb, nLegs, burstsLossPct,
     * cappedLossPct, nFindings]`, `[id, severity, n0, n1, n2]` per finding, then
     * `recommendedKbps`. Blocking for ten to twenty seconds — call it off the main thread. Null on
     * a dead handle or when the check could not run.
     */
    external fun nativeNetworkCheck(handle: Long): DoubleArray?

    /**
     * This device's link toward its default route as core reads it: `[kind, mbps]`, a
     * `PUNKTFUNK_IFACE_KIND_*` (0 unknown, 1 Ethernet, 2 Wi-Fi, 3 other) and Mbit/s, `0` where
     * the OS did not say. A route lookup: nothing is sent. Cheap; UI-safe.
     */
    external fun nativeLocalLink(): IntArray?

    /**
     * The PyroWave quality row, priced by core: `"<rate>\n<warning>"`, the rate [bppX100] needs
     * at this mode (`1.6 Gbit/s`), then the warning when a link of [linkKind] and [linkMbps] is
     * short of it, empty when it fits. Pure; UI-safe.
     */
    external fun nativePyrowaveQuality(
        width: Int,
        height: Int,
        refreshHz: Int,
        chroma444: Boolean,
        bitDepth: Int,
        bppX100: Int,
        linkKind: Int,
        linkMbps: Int,
    ): String

    /**
     * Apply the user's "Low-latency mode (experimental)" toggle to the process-wide transport
     * defaults — today just DSCP/QoS marking on the media sockets. Must be called BEFORE
     * [nativeConnect] (the tag is applied at socket creation); `HostConnect.connectToHost` does.
     * The rest of the toggle rides explicit per-session parameters ([nativeStartVideo] /
     * [nativeStartAudio]). Cheap (one atomic store); UI-safe.
     */
    external fun nativeSetLowLatencyMode(enabled: Boolean)

    /**
     * The "Low-latency audio" switch, for every output native opens from now on: a session's,
     * the rate check inside [nativeConnect] and the console's sounds. Off, stereo plays through
     * the system mixer, as surround always does. One atomic store, safe on the main thread.
     */
    external fun nativeSetLowLatencyAudio(enabled: Boolean)

    /**
     * The MediaCodec MIME the host resolved for this session (`"video/hevc"` / `"video/avc"` /
     * `"video/av01"`), or `""` on a `0` or closed handle. Kotlin ranks `MediaCodecList` decoders
     * for this MIME (see [io.unom.punktfunk.kit.VideoDecoders]) before [nativeStartVideo]. Cheap;
     * UI-safe.
     */
    external fun nativeVideoMime(handle: Long): String

    /**
     * The negotiated video mode as `[width, height, refreshHz, refreshMilliHz]`, or `null` on a
     * `0` handle. `refreshMilliHz` is the exact rate the host delivers, `59940` at 59.94 Hz.
     * Resolved at the handshake, so it is known before the first frame — the stream view sizes
     * itself to THIS aspect rather than stretching the picture to the panel's, and pins the
     * panel's display mode to the stream refresh. Follows an accepted [nativeRequestMode] switch
     * at its first frame, or at an older host's ack. Cheap; UI-safe.
     */
    external fun nativeVideoSize(handle: Long): IntArray?

    /**
     * How many mode asks of this session the host has refused. A refusal leaves [nativeVideoSize]
     * as it was, so this count is its only sign. One atomic load; UI-safe.
     */
    external fun nativeModeRefusals(handle: Long): Int

    /**
     * A short human label for the codec the host resolved (`"H.264"` / `"HEVC"` / `"AV1"` /
     * `"PyroWave"`), for the stats HUD's video-feed line, or `""` on a `0` handle. Distinct from
     * [nativeVideoMime] because the MIME collapses PyroWave onto `video/hevc` and can't name it.
     * Fixed for the session (resolved at the handshake); read once. Cheap; UI-safe.
     */
    external fun nativeVideoCodecLabel(handle: Long): String

    /**
     * Whether this device's GPU can decode PyroWave (the wired-LAN wavelet codec): a Vulkan 1.3
     * device with the compute feature set its kernels need. Session-independent — it asks the
     * driver, not a host — and folded into [VideoDecoders.decodableCodecBits] so the host never
     * emits a codec nothing here can decode.
     *
     * Unlike every other codec on this client, PyroWave is not a `MediaCodec`: it decodes as
     * Vulkan compute and presents through its own swapchain on the same `SurfaceView`. The first
     * call creates and destroys a Vulkan instance and native caches the answer for the process —
     * do that one off the main thread; later calls are free.
     */
    external fun nativePyrowaveCapable(): Boolean

    /**
     * Start the decode thread rendering onto [surface] (a SurfaceView's surface). Decode runs
     * entirely in Rust (NDK AMediaCodec → ANativeWindow) — no per-frame JNI. [decoderName] is the
     * decoder Kotlin ranked from `MediaCodecList` (`""` = let the platform resolve the default for
     * the MIME); [lowLatencyMode] is the user's "Low-latency mode" master toggle
     * (`Settings.lowLatencyMode`: per-SoC tuning + thread boosts; off runs the same loop with
     * plain keys, the per-device escape hatch); [lowLatencyFeature] is whether
     * [decoderName] advertised `FEATURE_LowLatency` (HUD label only); [decoderPixelRate] is the
     * most pixels a second it declares (0 = none), which automatic bitrate weighs the stream
     * against. [isTv] drives an active HDMI
     * mode switch to the stream refresh on TV boxes when the toggle is on (vs. the softer seamless
     * hint otherwise). [presentPriority]/[smoothBuffer] are the timeline presenter's intent
     * (0 = lowest latency / 1 = smoothness; buffer 0 = automatic, else 1..3 frames) — the Apple
     * client's `present_priority`/`smooth_buffer` pair. No-op if already started.
     */
    external fun nativeStartVideo(
        handle: Long,
        surface: android.view.Surface,
        decoderName: String,
        lowLatencyMode: Boolean,
        lowLatencyFeature: Boolean,
        decoderPixelRate: Long,
        isTv: Boolean,
        /** ChromeOS (`org.chromium.arc`): present through [surface] itself, never an
         *  ASurfaceControl child layer, which ARC accepts but Chrome can leave undrawn. */
        chromeOs: Boolean,
        presentPriority: Int,
        smoothBuffer: Int,
        /** The display mode's own refresh rate (0 = unknown) — the latch grid the presenter
         *  subdivides onto when the platform down-rates the app's choreographer stream. */
        panelFps: Int,
        /** `Display.getAppVsyncOffsetNanos` and `Display.getPresentationDeadlineNanos` (0 =
         *  unknown): where the display refreshes against the choreographer's frame time, and how
         *  long before a refresh a buffer must be queued. Below API 33 they aim each frame. */
        appVsyncOffsetNs: Long,
        presentationDeadlineNs: Long,
        /** The video SurfaceView's on-screen pixel size (0 = not laid out yet). The ASurfaceControl
         *  present backend composites its layer in this coordinate space — the aspect-fitted display
         *  footprint — rather than the window's rotated/scaled buffer geometry. */
        surfaceW: Int,
        surfaceH: Int,
    )

    /**
     * Re-report the video SurfaceView's on-screen pixel size — call it from every `surfaceChanged`.
     *
     * The ASurfaceControl present backend composites the picture into exactly this rectangle, and
     * the view grows AFTER [nativeStartVideo] has run: the stream screen hides the system bars and
     * switches the window to draw into the display cutout a frame or two later, and neither
     * recreates the surface. Without this the layer keeps painting at its start-up size in the
     * corner of a now-bigger surface. Non-positive values are ignored. No-op on a `0` handle;
     * cheap (one atomic store), UI-safe.
     */
    external fun nativeVideoSurfaceSize(handle: Long, width: Int, height: Int)

    /**
     * The visible part of the frame, as fractions ([VideoPlacement.srcX] over the frame width
     * and so on). The SurfaceView is laid out at the picture's rect; this carries what that size
     * cannot, the edges Crop to fill cuts off. Out-of-range values reset to the full frame.
     * No-op on a `0` handle; one atomic store, UI-safe.
     */
    external fun nativeVideoSourceCrop(handle: Long, left: Float, top: Float, right: Float, bottom: Float)

    /**
     * A dual-screen handheld's second picture window: a `SurfaceView` on the lower screen that
     * the ASurfaceControl presenter composites the same decoded frame into, with its own part
     * of the frame ([nativePictureCrop]) and size ([nativePictureSurfaceSize]). `null` drops it.
     * The surface may come and go any number of times in a stream; the decoder never restarts
     * for it. [width]/[height] are the view's pixel size at the call (0 = not laid out yet).
     * No-op on a `0` handle.
     */
    external fun nativePictureWindow(handle: Long, surface: android.view.Surface?, width: Int, height: Int)

    /** The second picture window's live pixel size, from its every `surfaceChanged`. */
    external fun nativePictureSurfaceSize(handle: Long, width: Int, height: Int)

    /** The part of the frame the second picture window shows, as fractions like [nativeVideoSourceCrop]. */
    external fun nativePictureCrop(handle: Long, left: Float, top: Float, right: Float, bottom: Float)

    /**
     * Which picture layers show: [PICTURE_FIRST] the first window's, [PICTURE_SECOND] the second's,
     * OR'd. A hidden layer keeps its window and takes no frame, so a layout change costs no
     * decoder restart. One atomic store, UI-safe.
     */
    external fun nativePictureShown(handle: Long, mask: Int)

    const val PICTURE_FIRST = 1
    const val PICTURE_SECOND = 2

    /**
     * The decoder's picture size as `[width, height]`, or `null` before its first output format.
     * Differs from [nativeVideoSize] when the host frames the picture for this device (a join, a
     * mirrored head). One atomic load; UI-safe.
     */
    external fun nativeVideoDecodedSize(handle: Long): IntArray?

    /**
     * Stop the decode thread without closing the session, waiting at most 2 s for it. No-op on
     * `0`.
     */
    external fun nativeStopVideo(handle: Long)

    /**
     * Whether a call into the device's video decoder has gone unanswered for 5 s: the device's
     * decoder service hung, and only a restart of the device brings it back. `false` on `0`.
     */
    external fun nativeVideoDecoderStuck(handle: Long): Boolean

    /**
     * Whether the stream's current mode has shown no picture: `0` it has, or it is too soon to
     * say; `1` frames have arrived at it for 5 s and none decoded; `2` every decoder configuration
     * at it was refused. A new mode starts over. Only the MediaCodec lane reports it, so a
     * PyroWave session reads `0`, as does a `0` handle.
     */
    external fun nativeVideoNoPicture(handle: Long): Int

    /**
     * The video drain of a stream that is off screen, for while no decode thread runs: ask the
     * host to send no video, then pop and discard what an older host sends all the same. The pause
     * ends when the next [nativeStartVideo] has its decoder up. Idempotent; no-op on `0`.
     */
    external fun nativeVideoDrain(handle: Long, on: Boolean)

    /**
     * Close ~1 s of the stats overlay window and return it formatted for [tier] (0 Off, 1 Compact,
     * 2 Normal, 3 Detailed) in the Advanced vocabulary when [advanced]: one `<role>\t<text>` per
     * line, or `null` when no decode thread runs. [panelHz] is the rate this app may render at and
     * [panelModeHz] the panel's active mode (0 = unknown); [preset] closes the first line. Poll
     * ~1 Hz; each call closes the window and keeps it for [nativeVideoStatsPanel] and
     * [nativeVideoStatsSample].
     */
    external fun nativeVideoStatsLines(
        handle: Long,
        tier: Int,
        advanced: Boolean,
        panelHz: Float,
        panelModeHz: Float,
        preset: String?,
    ): String?

    /**
     * The window [nativeVideoStatsLines] closed last as a structure to lay out, for [tier] and
     * [advanced] as there: the records `hud::encode_panel` of the core describes. `null` before the
     * first window and at Off. A copy; it never closes a window.
     */
    external fun nativeVideoStatsPanel(handle: Long, tier: Int, advanced: Boolean): String?

    /**
     * The charge of the device this app runs on, for the overlay: [percent] 0 to 100, negative when
     * it has no battery, and whether it is [onPower], also when full. Holds until the next call.
     */
    external fun nativeSetDeviceBattery(handle: Long, percent: Int, onPower: Boolean)

    /**
     * Gate per-frame stats sampling on the HUD being visible: while disabled the decode thread
     * skips the per-AU clock read + lock, so toggle this with the overlay (and only poll
     * [nativeVideoStatsLines] while it's on). Enabling resets the measurement window — no stale data.
     * Sticky for the session (survives video stop/start). No-op on `0`.
     */
    external fun nativeSetVideoStatsEnabled(handle: Long, enabled: Boolean)

    /**
     * The last window [nativeVideoStatsLines] formatted, as numbers indexed by the `STAT_*`
     * constants, or `null` before the first. A copy; it never closes a window, so the graphs and
     * the lines read the same second. `-1` is a figure this platform does not have.
     */
    external fun nativeVideoStatsSample(handle: Long): FloatArray?

    const val STAT_WINDOW_MS = 0
    const val STAT_RECEIVED_FPS = 1
    const val STAT_DECODED_FPS = 2
    const val STAT_PRESENTED_FPS = 3
    const val STAT_MBPS = 4
    const val STAT_TARGET_MBPS = 5
    const val STAT_E2E_P50_MS = 6
    const val STAT_E2E_P95_MS = 7
    /** The OS present pipeline's share, already inside the end-to-end figures. */
    const val STAT_OS_FLOOR_MS = 8
    const val STAT_HOST_MS = 9
    const val STAT_NET_MS = 10
    const val STAT_DECODE_MS = 11
    const val STAT_DISPLAY_MS = 12
    const val STAT_LOST = 13
    const val STAT_SKIPPED = 14
    const val STAT_FEC = 15
    const val STAT_RTT_MS = 16
    const val STAT_AUDIO_BUFFER_MS = 17
    const val STAT_AV_OFFSET_MS = 18
    const val STAT_JUDDER_PERMILLE = 19
    const val STAT_REFRESH_HZ = 20
    const val STAT_WIDTH = 21
    const val STAT_HEIGHT = 22
    const val STAT_RFIS_LAST_MIN = 23
    /** Frames behind the end-to-end figures (displayed, else decoded); 0 = none this window. */
    const val STAT_E2E_SAMPLES = 24
    const val STAT_COUNT = 25

    /**
     * Start host→client audio: decode (Opus, or PCM on the `0xD3` plane) → jitter ring → AAudio
     * (or an AudioTrack rung), all in Rust.
     * [lowLatencyMode] (the experimental toggle) additionally tags the stream usage=Game for the
     * HAL's game-audio routing. No-op if already started. Best-effort — a failure leaves video
     * streaming.
     *
     * [isTv] steers the AAudio open ladder: a TV never asks for Exclusive. Which output stereo
     * plays on is [nativeSetLowLatencyAudio]'s. Passed from `FEATURE_LEANBACK` (same source as
     * [nativeStartVideo]) because the native side's own `ro.build.characteristics` check is not
     * answered by every TV device.
     */
    external fun nativeStartAudio(handle: Long, lowLatencyMode: Boolean, isTv: Boolean)

    /**
     * Find out with silence, once per app start, whether the output really plays lossless surround
     * in more than 16 bits; sessions then open in what works. Returns at once. [channels] is the
     * setting, the rest as in [nativeStartAudio].
     */
    external fun nativeTestSurround(channels: Int, lowLatencyMode: Boolean, isTv: Boolean)

    /** Stop + join the audio thread and close AAudio, without closing the session. No-op on `0`. */
    external fun nativeStopAudio(handle: Long)

    /**
     * Whether this is a pad session whose host sends its sound when asked ([nativeRequestAudio]).
     * Settled at the handshake. False in a stream, toward an older host or on a `0` handle.
     */
    external fun nativeTakesAudioAsks(handle: Long): Boolean

    /**
     * Ask a pad session's host to send its sound, or with false to stop. Its own speakers keep
     * playing. Ask before [nativeStartAudio] and tell it to stop after [nativeStopAudio]: an ask
     * drops the packets an earlier playback left behind. False = nothing was asked, because the
     * host takes no ask or the session is over. UI-safe.
     */
    external fun nativeRequestAudio(handle: Long, wanted: Boolean): Boolean

    /**
     * Start mic uplink: AAudio input → Opus (48 kHz mono, 10 ms) → host (`send_mic` / 0xCB), all in
     * Rust. [echoCancel] opens the capture under the VoiceCommunication preset (the HAL's own echo
     * canceller / noise suppressor) and allocates an audio session id; the return value is that id
     * (`> 0`) so the caller can attach the Java [android.media.audiofx.AcousticEchoCanceler] /
     * [android.media.audiofx.NoiseSuppressor] as a backstop — `0` when none was allocated
     * (echoCancel off, the device refused the preset and the open fell back to the plain path, or
     * the mic failed entirely). No-op if already running (returns the running capture's id). The
     * caller MUST hold RECORD_AUDIO; otherwise the AAudio input stream fails to open and the rest
     * of the session keeps streaming.
     */
    external fun nativeStartMic(handle: Long, echoCancel: Boolean): Int

    /**
     * Stop + join the mic thread and close the AAudio input stream. No-op on `0`. Leaves the
     * session's mute state ([nativeSetMicMuted]) alone — a surface recreate stops and restarts the
     * mic, and a user who muted must stay muted through it.
     */
    external fun nativeStopMic(handle: Long)

    /**
     * Mute/unmute the mic uplink mid-stream. Muting does NOT stop the capture: the AAudio input
     * stream, the input preset it settled on and its primed buffers stay as they are, and the
     * encode loop drops each 10 ms frame instead of encoding + sending it — so room audio is never
     * encoded and nothing goes on the wire, while a toggle costs an atomic store and takes effect
     * on the next 10 ms boundary (a stop/start would re-run the preset fallback ladder and re-prime
     * buffers every time).
     *
     * Sticky for the SESSION — the flag lives on the handle, not on the capture — so the mic
     * restart a surface recreate performs comes back muted, with no window for an unmuted frame to
     * escape. A fresh handle starts unmuted; the app sets the mute the player last left before it
     * starts the mic. Nothing here is persisted. No-op on `0`. Cheap (one atomic store); UI-safe.
     *
     * One honest consequence of keeping the stream open: the platform's own recording indicator
     * stays lit while muted, because the mic really is still open. What stops is the encode and the
     * send — no captured audio leaves the process.
     */
    external fun nativeSetMicMuted(handle: Long, muted: Boolean)

    /**
     * Silence this device's speakers. Local: nothing reaches the host, so a second client joined
     * to the same display keeps hearing the game. Audio keeps arriving and keeps decoding — only
     * what is queued for playback is zeroed — so the decoder holds its state and unmute lands in
     * step instead of re-priming the ring. Per session, never persisted. No-op on `0`.
     */
    external fun nativeSetStreamMuted(handle: Long, muted: Boolean)

    /**
     * Why this session is silent: `1` this device, `2` the host's own per-session mute, `3` both,
     * `0` audible. Name the reason in the overlay from this — a local unmute leaves an operator
     * mute standing. `0` on a `0` handle.
     */
    external fun nativeAudioMute(handle: Long): Int

    /**
     * Start tier-A DualSense pad audio: render the host's `0xD1` streams on the pad's own
     * 4-channel USB audio device.
     *
     * [fd] is an open [android.hardware.usb.UsbDeviceConnection]'s file descriptor. Native code
     * **borrows** it — it claims the pad's audio interface through usbfs (which leaves any HID
     * claim on the same device alone) and never closes the descriptor. The caller must keep the
     * connection open until [nativeStopPadAudio] returns.
     *
     * This also declares the pad's render capability to the host; without it no `0xD1` is sent.
     *
     * Returns false when there is nothing to render. A kernel that refuses the interface claim is
     * NOT reported here — the renderer discovers that on its own thread and the session simply
     * carries on without tier A, because some OEM kernels refuse and no app-side fix exists.
     */
    external fun nativeStartPadAudio(
        handle: Long,
        pad: Int,
        fd: Int,
        haptics: Boolean,
        speaker: Boolean,
    ): Boolean

    /**
     * Start pad audio for a Bluetooth DualSense on wire pad [pad]: its native renderer hands every
     * output report to [link]'s `write`. Declares the pad's render capability as [nativeStartPadAudio] does,
     * and [nativeStopPadAudio] ends it. False when there is nothing to render or another pad's
     * renderer runs.
     */
    external fun nativeStartPadAudioBt(
        handle: Long,
        pad: Int,
        link: DsBtPad,
        haptics: Boolean,
        speaker: Boolean,
    ): Boolean

    /** Whether [nativeHidHostSend] works on this Android. Looks the platform's method up once. */
    external fun nativeHidHostReady(): Boolean

    /**
     * Write one Bluetooth output report, [hex] encoded, to [device] through [host], the
     * `BluetoothHidHost` proxy. False when the platform refuses it; a report lost on the radio
     * still answers true. Only where [nativeHidHostReady] said so.
     */
    external fun nativeHidHostSend(
        host: android.bluetooth.BluetoothProfile,
        device: android.bluetooth.BluetoothDevice,
        hex: String,
    ): Boolean

    /**
     * Set wire pad [pad]'s speaker volume, [percent] 0..100 (100 = unscaled). Takes effect on the
     * next decoded frame, so it may be called before [nativeStartPadAudio] and while it runs.
     */
    external fun nativeSetPadSpeakerVolume(pad: Int, percent: Int)

    /**
     * Stop [pad]'s audio and join its render thread, and hand the pad back to wire rumble. Another
     * pad's renderer keeps running.
     *
     * Returns only once the thread is joined — so the `UsbDeviceConnection` may be closed as soon
     * as this returns, and not before.
     */
    external fun nativeStopPadAudio(handle: Long, pad: Int)

    /**
     * Drive the pad with a test tone through the real render path — no host, no session.
     *
     * [fd] must come from a connection **nothing else is driving transfers on**: two engines on
     * one usbfs descriptor reap each other's completions. Blocks for roughly [seconds]; run it off
     * the main thread. Returns sample frames written, or negative on failure.
     */
    external fun nativePadAudioSelfTest(fd: Int, seconds: Int, hz: Int): Int

    /**
     * Open a wired DualSense for the console's cues. False when its audio stream does not open. The
     * connection behind [fd] is this call's alone and stays open until [nativePadCuesClose]
     * returns. [FeelPlayer]'s thread is the one caller of this and the next three.
     */
    external fun nativePadCuesOpen(fd: Int): Boolean

    /**
     * Open a Bluetooth DualSense for the console's cues, whose reports go out through [pad]. It
     * writes nothing until a cue plays.
     */
    external fun nativePadCuesOpenBt(pad: DsBtPad): Boolean

    /**
     * Play the cue named [key] ([Feel.key]) on that pad in place of the one still playing: on its
     * voice coils with [coils], on its speaker at [speakerPercent]. With neither, the pad falls
     * silent. False when nothing plays it: no pad is open, or it has gone.
     */
    external fun nativePadCue(key: String, coils: Boolean, speakerPercent: Int): Boolean

    /** Close that pad and join the thread that drives it. */
    external fun nativePadCuesClose()

    /**
     * Is a mic capture actually RUNNING — i.e. did [nativeStartMic] open a stream, and has
     * [nativeStopMic] not been called since? Offer the in-stream mute control on THIS rather than
     * on the user's setting: a device that refused every AAudio input rung (or a missing
     * RECORD_AUDIO grant) then shows no control instead of a lie about a mic being heard. `false`
     * on a `0` handle. Cheap; UI-safe.
     */
    external fun nativeMicActive(handle: Long): Boolean

    // ---- Input: Kotlin captures, Rust forwards to the host (send_input) ----

    /** Relative mouse move; dx/dy are device-pixel deltas (screen +y down). */
    external fun nativeSendPointerMove(handle: Long, dx: Int, dy: Int)

    /** A mouse's own counts, captured at [timeUs] on the event clock: the host's pointer
     *  speed and acceleration apply where it has a mouse of its own. */
    external fun nativeSendMouseCounts(handle: Long, dx: Int, dy: Int, timeUs: Long)

    /**
     * Absolute mouse position — the host moves the cursor to (x, y) in a [surfaceWidth]×[surfaceHeight]
     * pixel space (it normalizes against that size and maps into the output region). Touch
     * "direct pointing": the cursor jumps to the finger. Parity with the Apple client's absolute touch.
     */
    external fun nativeSendPointerAbs(handle: Long, x: Int, y: Int, surfaceWidth: Int, surfaceHeight: Int)

    /** One mouse-button transition. button: 1=left 2=middle 3=right 4=X1 5=X2. */
    external fun nativeSendPointerButton(handle: Long, button: Int, down: Boolean)

    /** A click the client makes up: the press, then a release that core holds back (`TAP_HOLD`). */
    external fun nativeSendPointerClick(handle: Long, button: Int)

    /**
     * One normalized scroll step (`InputKind::Scroll`). [axis]: 0=vertical 1=horizontal. [delta]:
     * signed Q24.8 in the source's unit — 120-per-detent for Wheel/Unknown, DIP for the rest.
     * [source]/[phase] are the wire bytes; Rust drops a malformed pair before anything is sent.
     */
    external fun nativeSendNormalizedScroll(handle: Long, axis: Int, delta: Int, source: Int, phase: Int)

    /** Live natural-scroll toggle, applied once at the core's outbound seam. False on a dead session. */
    external fun nativeSetInvertScroll(handle: Long, invert: Boolean): Boolean

    /** The default network or its addresses changed: the host follows a roam within a round trip. */
    external fun nativePathChanged(handle: Long): Boolean

    /**
     * Whether this stream holds the screen awake right now: always with [keepAwake] (the "Keep
     * screen awake" setting) on, else only while the player's input is recent, so the device's
     * own timeout runs over a game left alone.
     *
     * Answered natively, off `punktfunk_core::client::holds_screen_awake`: every input this
     * client forwards passes through the session, which is the one clock for "recent". Poll it
     * every few seconds. `true` when the session handle is dead.
     */
    external fun nativeHoldsScreenAwake(handle: Long, keepAwake: Boolean): Boolean

    /**
     * One REAL touchscreen transition (the touch-passthrough input mode). [kind]: 0=down 1=move
     * 2=up. [id] distinguishes fingers and is reusable after up; coordinates are pixels on the
     * client's touch surface — the host rescales against [surfaceWidth]×[surfaceHeight] and
     * injects a real touch contact. On up only [id] matters.
     */
    external fun nativeSendTouch(
        handle: Long,
        id: Int,
        kind: Int,
        x: Int,
        y: Int,
        surfaceWidth: Int,
        surfaceHeight: Int,
    )

    /** One key transition. vk: Windows VK (0 = dropped by Rust). flags: [TAP_RELEASE] on a made-up press's release, [KEY_BY_CHARACTER], or 0. */
    external fun nativeSendKey(handle: Long, vk: Int, down: Boolean, flags: Int)

    /** `punktfunk_core::input::TAP_RELEASE`: the release of a press the client made up. */
    const val TAP_RELEASE = 0x4000_0000

    /**
     * `punktfunk_core::input::KEY_BY_CHARACTER`: the key stands for the character it types on a US
     * board, and the host presses the one that types it on its own layout.
     */
    const val KEY_BY_CHARACTER = 0x2000_0000

    /**
     * Moves each time the host changes what the session may do; then read the pen, touch, text,
     * cursor and touchpad getters again. Read it before them. `0` until the first change.
     */
    external fun nativeCapsSeq(handle: Long): Int

    /**
     * Whether the host advertised full-fidelity stylus injection (`HOST_CAP_PEN`) — the gate
     * for splitting stylus pointers out of the touch path onto the pen plane. False on `0`.
     */
    external fun nativeHostSupportsPen(handle: Long): Boolean

    /** Whether the host forwards its cursor instead of compositing it (`HOST_CAP_CURSOR`). */
    external fun nativeCursorChannel(handle: Long): Boolean

    /**
     * The newest host cursor state as `[serial, flags, x, y]`, the hotspot in frame pixels;
     * flags bit 0 = visible. Waits up to 100 ms; `null` when none came.
     */
    external fun nativeNextCursorState(handle: Long): IntArray?

    /**
     * One queued host cursor shape as `[serial, w, h, hotX, hotY, pixels…]`, the pixels
     * unpremultiplied ARGB. Never waits; `null` when none is queued.
     */
    external fun nativeNextCursorShape(handle: Long): IntArray?

    /** `true`: this client draws the pointer and the host leaves it out of the picture. */
    external fun nativeSetCursorRender(handle: Long, clientDraws: Boolean)

    /**
     * Whether the host advertised touch injection (`HOST_CAP2_TOUCH`). Without it a passthrough
     * contact lands nowhere, so the stream runs the trackpad model instead and says so. False on
     * `0` and toward an older host.
     */
    external fun nativeHostSupportsTouch(handle: Long): Boolean

    /**
     * Whether the host presents a touchpad of its own (`FEATURE_TOUCHPAD`): a touch surface then
     * sends its contacts through [nativeTouchpadSurface] instead of mouse motion and scroll
     * (design/touchpad-passthrough.md §4). Live: false while [nativeSetInvertScroll] is on, so
     * read it after that flag is set and again whenever it changes. False on `0`.
     */
    external fun nativeHostPresentsTouchpad(handle: Long): Boolean

    /**
     * Whether the host OS clicks on a tap on that touchpad (`FEATURE_TOUCHPAD_TAPS`). When it
     * does, a touchscreen sends no clicks of its own; when not, it keeps clicking and core takes
     * its taps back from the host. False on `0`.
     */
    external fun nativeHostTapsClick(handle: Long): Boolean

    /**
     * Every touch down on a touch surface now: the first [count] of [ids] (platform ids, stable
     * while down) with [xs]/[ys] in 0..1 of the surface, origin top-left. Core forwards up to
     * [maxContacts]; more, or [keep] (a local gesture owns them), takes a forwarded gesture back.
     * [retractTaps]: this source clicks on taps itself. [widthDmm]×[heightDmm] is the surface in
     * tenths of a millimetre (`0` unknown); [timeUs] the touches' capture time on the uptime
     * clock. Call on every change and once with no touches when the source appears or goes.
     * Answers [SURFACE_FORWARDED], [SURFACE_KEPT] (the gesture is the caller's) or
     * [SURFACE_REFUSED]: no frames land now, so the source takes the path it has without them.
     */
    external fun nativeTouchpadSurface(
        handle: Long,
        ids: LongArray,
        xs: FloatArray,
        ys: FloatArray,
        count: Int,
        maxContacts: Int,
        button: Boolean,
        keep: Boolean,
        retractTaps: Boolean,
        widthDmm: Int,
        heightDmm: Int,
        timeUs: Long,
    ): Int

    /** [nativeTouchpadSurface]: core refused the update; also a gone session or a bad call. */
    const val SURFACE_REFUSED = 0

    /** [nativeTouchpadSurface]: core took the update and the gesture is the caller's. */
    const val SURFACE_KEPT = 1

    /** [nativeTouchpadSurface]: core took the update and forwarded it. */
    const val SURFACE_FORWARDED = 2

    /**
     * One stylus batch of STATE-FULL samples (the pen plane; design/pen-tablet-input.md §2, §3):
     * [count] × 10 floats, oldest first — `[state, tool, x, y, pressure, distance, tilt_deg,
     * azimuth_deg, roll_deg, dt_us]`. `state` = the wire in-range/touching/barrel bits; `tool`
     * 0=pen 1=eraser; x/y/pressure/distance normalized 0..1; distance/tilt/azimuth/roll < 0 =
     * unknown. Send only when [nativeHostSupportsPen]; repeat the last sample ≤100 ms while the
     * pen is in range (the host force-releases a silent stroke after 200 ms).
     */
    external fun nativeSendPen(handle: Long, samples: FloatArray, count: Int)

    /**
     * Whether the host advertised committed-text injection (`HOST_CAP_TEXT_INPUT`) — its inject
     * backend can type Unicode text directly. Picks the real IME `InputConnection` (autocorrect,
     * gesture typing, non-Latin scripts) over the TYPE_NULL raw-key fallback. False on `0`.
     */
    external fun nativeTextInputSupported(handle: Long): Boolean

    /**
     * Committed IME text → one `TextInput` wire event per Unicode scalar, in order. Control
     * characters are skipped natively (Enter/Backspace ride [nativeSendKey]). Only meaningful
     * when [nativeTextInputSupported] returned true — older hosts ignore the events.
     */
    external fun nativeSendText(handle: Long, text: String)

    // ---- Shared clipboard (text v1): Kotlin drives ClipboardManager, Rust the protocol ----
    // Opt-in per session (nativeClipControl). Local copies are announced as lazy offers; bytes
    // cross only when the host pastes (a "fetch:" event answered by nativeClipServeText). Host
    // copies arrive as "offer:" events, fetched eagerly into the system clipboard.

    /**
     * The management-API port the host reported in this session's `Welcome` — where its game
     * library is served — or 0 if it advertised none (older host, or no management API).
     *
     * Persist it on the host record: unlike the mDNS `mgmt` TXT, this arrives over the connection
     * we have already authenticated, so it is what makes a host that moved off 47990 browsable
     * over a VPN, a routed subnet, or when it was added by address.
     */
    external fun nativeHostMgmtPort(handle: Long): Int

    /** Whether the host advertised a working shared-clipboard service (HOST_CAP_CLIPBOARD). */
    external fun nativeClipSupported(handle: Long): Boolean

    /** Session-level clipboard opt-in/out; nothing happens until enabled=true crosses. */
    external fun nativeClipControl(handle: Long, enabled: Boolean)

    /** Announce "this device's clipboard now holds text". [seq]: monotonic, newest wins. */
    external fun nativeClipOfferText(handle: Long, seq: Int)

    /** Pull the text of the host's offer [seq] → transfer id echoed on "data:"/"error:", or -1. */
    external fun nativeClipFetchText(handle: Long, seq: Int): Int

    /** Answer a "fetch:" event with the clipboard's current text (the host is pasting). */
    external fun nativeClipServeText(handle: Long, reqId: Int, text: String)

    /** Abort a clipboard transfer by id (either direction). */
    external fun nativeClipCancel(handle: Long, id: Int)

    /**
     * Block ≤250 ms for the next clipboard event, as a compact string: `state:<0|1>` ·
     * `offer:<seq>:<hasText>` · `fetch:<reqId>` · `data:<xferId>:<text>` · `cancel:<id>` ·
     * `error:<id>:<code>` · `closed` (session gone) — null on timeout. Dedicated poll thread.
     */
    external fun nativeNextClip(handle: Long): String?

    // ---- File sends: the app opens what a person picked, the core sends it ----

    /** `0` when this session may send files, else the `FILE_*` status that says why not. */
    external fun nativeFileGate(handle: Long): Int

    /**
     * Send the files of [picked], a line `<fd>:<name>` each. The descriptors are the native
     * side's from here on, whatever it returns: the send's id, or -1 when none started.
     */
    external fun nativeSendFiles(handle: Long, picked: String): Int

    /** Stop the send [send]. Its `ended` line follows; files that landed stay. */
    external fun nativeCancelFiles(handle: Long, send: Int)

    /**
     * The next event of this session's sends, or null when there is none. Never blocks.
     * `progress:<send>:<sent>:<total>` · `ended:<send>:<end>:<items>:<n>:<first><folder>`,
     * where `<n>` counts the chars of `<first>`.
     */
    external fun nativeNextFile(handle: Long): String?

    // ---- Gamepad: each controller forwarded on its own wire pad index (0..15, low byte of flags) ----
    // The pad index is assigned per Android device by GamepadRouter. The core folds the
    // per-transition events into seq'd GamepadState snapshots keyed on this index and owns the
    // per-pad seq.

    /** One gamepad button transition on wire pad [pad] (0..15). bit: a [Gamepad].BTN_* bit. down: press/release. */
    external fun nativeSendGamepadButton(handle: Long, bit: Int, down: Boolean, pad: Int)

    /** One gamepad axis update on wire pad [pad] (0..15). axisId: [Gamepad].AXIS_* (0..5). value: stick i16 (+y=up) / trigger 0..255. */
    external fun nativeSendGamepadAxis(handle: Long, axisId: Int, value: Int, pad: Int)

    /**
     * The controller-mouse mode the wire pads in [target] (bit = pad index) share: 0 off, 1 touchpad
     * (the pad plays, its touchpads drive the pointer), 2 full (the whole pad is a mouse). A mixed
     * set reads as off.
     */
    external fun nativePadMouseMode(handle: Long, target: Int): Int

    /**
     * Step the pads in [target] to the next controller-mouse mode (off, touchpad, full) and return
     * it. -1 when the session is gone or the host did not grant pointer input.
     */
    external fun nativeCyclePadMouse(handle: Long, target: Int): Int

    /**
     * Declare the controller KIND presented on wire pad [pad] (0..15) so the host builds a matching
     * virtual device (mixed types across pads). pref: a [Gamepad].PREF_* wire byte. Send ONCE when a
     * pad opens, BEFORE any of its input; an older host ignores it, and a pad that never declared
     * gets the handshake's session-default kind.
     */
    external fun nativeSendGamepadArrival(handle: Long, pref: Int, pad: Int)

    /** Signal wire pad [pad] (0..15) was unplugged so the host tears its virtual device down. The core stamps the seq + re-sends. */
    external fun nativeSendGamepadRemove(handle: Long, pad: Int)

    /**
     * Whether motion sent for a pad that declared [declaredPref] (the [Gamepad].PREF_* byte passed
     * to [nativeSendGamepadArrival]) can actually reach the game, or would be decoded and dropped
     * by a host backend without a motion plane — the X-Box classes have no gyro in their HID
     * contract.
     *
     * Answered natively, off `punktfunk_core::config::pad_motion_reaches`, rather than
     * reconstructed here from the session's requested/resolved prefs. The rule is subtler than it
     * looks (the host builds each pad from its OWN declaration and folds what it cannot build, so
     * neither the declaration nor the session echo answers it alone) and every way of getting it
     * wrong is silent, so it lives in one place with one set of tests.
     *
     * Ask ONCE when a pad opens, not per sample. `true` when the session handle is dead — "don't
     * suppress" is the safe answer whenever we cannot tell.
     */
    external fun nativePadMotionReaches(handle: Long, declaredPref: Int): Boolean

    /**
     * Whether the host's device for a pad that declared [declaredPref] has a Quick Access button,
     * so a synthetic Quick Access tap presses [Gamepad.BTN_MISC1] there and Steam's chord
     * everywhere else ([Gamepad.quickAccessPresses]). A negative [declaredPref] is a pad that
     * never declared: the session default answers for it.
     *
     * Answered natively, off `punktfunk_core::config::pad_has_quick_access`, for the reason
     * [nativePadMotionReaches] is. `false` when the session handle is dead.
     */
    external fun nativePadHasQuickAccess(handle: Long, declaredPref: Int): Boolean

    /**
     * The console's outline for a GamepadPref wire byte's pad family, as 24-unit SVG path data,
     * stroked at 1.5. Empty for Automatic, which keeps its generic gamepad icon.
     */
    external fun nativePadMark(pref: Int): String

    /**
     * One event into the process's player-number table, as a JSON object; the board back, as JSON
     * (`pf_client_core::players::table` names both). [PlayerNumbers] is the one caller.
     */
    external fun nativePlayers(event: String): String

    /**
     * A `punktfunk://` link's fields as JSON, or why it was refused
     * ([io.unom.punktfunk.kit.link.DeepLinks.read]); null when [url] is no valid text.
     */
    external fun nativeParseLink(url: String): String?

    /**
     * One raw HID input report from a client-captured controller (the as-is Steam Controller 2
     * passthrough), forwarded verbatim on the rich-input plane. [buf] is a DIRECT ByteBuffer whose
     * first [len] bytes are the report, id byte first (0x42/0x45/0x47 state, 0x43 battery, …);
     * len is clamped to `HID_REPORT_MAX`. Called from the capture thread at the controller's own
     * report rate.
     */
    external fun nativeSendPadHidReport(handle: Long, pad: Int, buf: java.nio.ByteBuffer, len: Int)

    /** Keep all of the player's input off the host while a cover hides the stream. Controllers
     *  stay connected, at rest; a new session starts unmasked. */
    external fun nativeSetInputMasked(handle: Long, masked: Boolean)

    /** What core holds back of a Steam Controller 2's raw reports on [pad]: an OR of
     *  [GamepadRouter.SC2_GATE_MASKED] and its siblings, latest wins. */
    external fun nativeSetSc2Gate(handle: Long, pad: Int, gate: Int)

    /** The [index]th feature query a Steam Controller 2's identity is read with; null past the
     *  last. [puck] adds the dongle's own queries. */
    external fun nativeSc2IdentityRequest(puck: Boolean, index: Int): ByteArray?

    /** The [index]th feature query a 2015 Steam Controller's identity is read with, report id 0
     *  first; null past the last. */
    external fun nativeSc1IdentityRequest(index: Int): ByteArray?

    /** A fresh state for one 2015 Steam Controller's Bluetooth input, for [nativeSc1BleInput]. */
    external fun nativeSc1BleState(): ByteArray

    /** One segment of a 2015 Steam Controller's Bluetooth input, `[0x03, header, 18 bytes]`: the
     *  64-byte wired frame when it completed a state message, else null. [state] changes in place. */
    external fun nativeSc1BleInput(state: ByteArray, segment: ByteArray): ByteArray?

    /** A wired feature frame for a 2015 Steam Controller, report id 0 first, as its Bluetooth
     *  segments back to back. */
    external fun nativeSc1BleSegments(frame: ByteArray): ByteArray

    /** The segments read back for one 2015 Steam Controller feature query, in order: the reply,
     *  report id 0 first, once the last is in, else null. */
    external fun nativeSc1BleReply(segments: ByteArray): ByteArray?

    /** A captured Steam Controller 2's identity for wire pad [pad]: its Puck [slot] (0 off a
     *  Puck), its USB serial and its replies, packed `[len][request][len][reply]…`. The host
     *  builds the virtual pad from it. */
    external fun nativeSendPadIdentity(handle: Long, pad: Int, slot: Int, serial: String, replies: ByteArray)

    /**
     * One touchpad contact from a client-captured controller (the Sony USB capture), forwarded on
     * the rich-input plane (`RichInput::Touchpad`). [finger] is the contact slot (0/1); [x]/[y]
     * are normalized 0..65535 in SCREEN convention (+y down — the wire's fixed meaning); active
     * false lifts the finger. Send on change only — the host holds per-slot state.
     */
    external fun nativeSendPadTouch(handle: Long, pad: Int, finger: Int, active: Boolean, x: Int, y: Int)

    /**
     * One motion-sensor sample from a client-captured controller (`RichInput::Motion`): gyro
     * pitch/yaw/roll + accel, each a raw signed-16 value in the pad's own units — the host passes
     * them straight into the virtual DualSense report. Called at the pad's report rate.
     */
    external fun nativeSendPadMotion(
        handle: Long,
        pad: Int,
        gyroPitch: Int,
        gyroYaw: Int,
        gyroRoll: Int,
        accelX: Int,
        accelY: Int,
        accelZ: Int,
    )

    /**
     * A client-captured controller's own [battery] in percent and its [PadStatus] flags
     * (`RichInput::PadStatus`), which the host's virtual pad reports as its own. Send on change
     * and again every 15 s: a datagram can be lost ([PadStatusGate]).
     */
    external fun nativeSendPadStatus(handle: Long, pad: Int, battery: Int, flags: Int)

    // ---- Host→client gamepad feedback: Rust pulls block ~100ms, Kotlin renders (see GamepadFeedback) ----

    /**
     * Block up to ~100 ms for the next rumble update. Returns a packed positive long: bits 49..52 =
     * wire pad index (0..15), bits 32..47 = backstop_ms (the one-shot duration), bits 16..31 = low,
     * bits 0..15 = high (each amplitude 0..0xFFFF; 0/0 = stop), or -1 on timeout / session closed.
     * Kotlin routes the update to the controller holding that pad index. Call from a dedicated
     * poll thread. The layout is `pack_rumble` in `clients/android/native/src/feedback.rs`.
     */
    external fun nativeNextRumble(handle: Long): Long

    /**
     * Block up to ~100 ms for the next HID-output event, written into [buf] (a direct ByteBuffer,
     * capacity >= 128) as `[pad][kind][fields…]` (leading pad = the wire pad index to route to):
     * Led=pad 01 r g b, PlayerLeds=pad 02 bits, Trigger=pad 03 which effect…, raw as-is
     * passthrough report=pad 05 kind report-bytes (kind 0 = output report, 1 = feature report),
     * MicLed=pad 07 mode.
     * Returns the byte count, or -1 on timeout / session closed.
     */
    external fun nativeNextHidout(handle: Long, buf: java.nio.ByteBuffer): Int

    // ---- The Skia console UI (crates/client/pf-console-ui over EGL/GLES — clients/android/native/src/console) ----

    // The console shell the Linux and Windows clients show, drawn by native onto a SurfaceView.
    // Kotlin feeds its models as JSON in their serde shape (`pf-console-ui/src/model.rs`,
    // `pf-client-core/src/trust.rs`). Every call is main-thread-safe and cheap except
    // [nativeConsoleNextEvent], which blocks until the console raises something and belongs on
    // its own thread, and [nativeConsoleSurfaceDestroyed], which waits for the render thread.

    /**
     * Whether this `.so` carries the console host at all. Every shipping ABI does today (the
     * armeabi-v7a Skia archive is self-hosted — see `kit/build.gradle.kts`); ask first anyway, so
     * a build that drops the host on some ABI falls back to the touch UI instead of an
     * UnsatisfiedLinkError.
     */
    external fun nativeConsoleAvailable(): Boolean

    /**
     * Word the Rust side's text in the first of [tags] that Punktfunk ships: a JSON array of
     * BCP-47 tags, most preferred first. `nativeConsoleCreate` does this from its `languages`; the app
     * calls this at process start, for the text read with no console.
     */
    external fun nativeSetLanguages(tags: String)

    /**
     * Build the console: [optionsJson] = `{device_name, gpu_cache_bytes, settings: <trust::Settings>,
     * presets: [{id, name, overrides}], known_hosts: <KnownHosts>, entry: {} | {"library":
     * <HostRow>}, …}`; `CreateOptions` in `crates/client/pf-console-ui/src/bridge.rs` lists the
     * rest. Returns a handle (its render thread parked until a surface arrives), or `0` on a bad
     * options document. EGL/Skia failures arrive later as a `{"dead": …}` event. [assets] holds
     * the menu's sound fonts.
     */
    external fun nativeConsoleCreate(
        optionsJson: String,
        assets: android.content.res.AssetManager,
    ): Long

    /** The SurfaceView's surface is up. */
    external fun nativeConsoleSurfaceCreated(handle: Long, surface: android.view.Surface)

    /** The surface's size changed. */
    external fun nativeConsoleSurfaceChanged(handle: Long)

    /** BLOCKS until the render thread has let go of the surface — call from `surfaceDestroyed`. */
    external fun nativeConsoleSurfaceDestroyed(handle: Long)

    /** Safe-area insets in surface pixels + the design-unit scale (`0` = the shell's own formula). */
    external fun nativeConsoleSetViewport(
        handle: Long,
        left: Float,
        top: Float,
        right: Float,
        bottom: Float,
        scale: Float,
    )

    /**
     * The raw pad, whenever it changes: [buttons] bit i = a, b, x, y, l1, r1, ☰, ⧉ held; [lx]/[ly] the
     * left stick in wire units (±32767, +y down); [dpad] bit i = up, down, left, right held; [lt]/[rt]
     * how far down L2 and R2 are, 0..32767. Native runs the shared menu synthesizer over it (dead
     * zone, repeat, hysteresis). [kind] is the family of the pad that pressed last, by whose
     * letters the console reads the buttons; -1 while unknown.
     */
    external fun nativeConsolePadSample(
        handle: Long,
        buttons: Int,
        lx: Int,
        ly: Int,
        dpad: Int,
        lt: Int,
        rt: Int,
        kind: Int,
    )

    /**
     * A discrete menu event: 0..3 move up/down/left/right, 4 confirm, 5 back, 6 secondary (Y),
     * 7 tertiary (X), 8 jump back (L1), 9 jump forward (R1), 10/11 a remote's OK down/up (acts on
     * release; held, it opens the card's menu), 12 ☰, 13 ⧉, 14 page back (L2), 15 page forward (R2).
     * For input that is already an event on this side (a TV remote's D-pad keys, the touch legend).
     */
    external fun nativeConsoleMenu(handle: Long, event: Int)

    /**
     * Pointer input in surface pixels: [kind] 0 move, 1 primary down (a mouse — acts at once),
     * 2 primary up, 3 secondary down (= Back), 4 wheel ([dy] steps, + = up), 5 cancel, 6 primary
     * down from a finger or stylus on the glass (the shell defers it so a swipe scrolls).
     */
    external fun nativeConsolePointer(handle: Long, kind: Int, x: Float, y: Float, dy: Float)

    /**
     * A hardware key the console understands: 0..3 left/right/up/down, 4 return, 5 space,
     * 6 escape, 7 backspace, 8 page up, 9 page down, 10 tab, 11 Y, 12 X.
     */
    external fun nativeConsoleKey(handle: Long, key: Int, shift: Boolean, repeat: Boolean)

    /** Typed characters while the console reports `{"editing": true}`. */
    external fun nativeConsoleText(handle: Long, text: String)

    /**
     * Where the session the console asked for stands: 0 connecting, 1 streaming, 2 failed([message]),
     * 3 ended ([message] = the abnormal reason, or "" for a clean end), 4 reconnecting([message]),
     * 6 awaiting the host operator's approval. A refusal the host typed goes as
     * [ConsolePush.DIAL_END].
     */
    external fun nativeConsoleSessionPhase(handle: Long, phase: Int, message: String)

    /**
     * Whether the console's launch hold is up: the session it launched waits for its `ShowStream`
     * action. False for a launch the shell raised no hold for, such as a desktop's.
     */
    external fun nativeConsoleHoldsLaunch(handle: Long): Boolean

    /**
     * The password the console's prompt holds for the `Launch` it just raised, moved out of the
     * console: null when it holds none. [stays] gets its "Stay signed in" switch at index 0. The
     * console's copy is wiped as this returns; the caller wipes the array once its dial returns.
     */
    external fun nativeConsoleTakeUnlock(handle: Long, stays: BooleanArray): ByteArray?

    /**
     * One model update for the console: [kind] a [ConsolePush] code, [json] the JSON that kind
     * takes (`Push` in `crates/client/pf-console-ui/src/bridge.rs` names each shape). A bad kind or
     * bad JSON is a logged no-op.
     */
    external fun nativeConsolePush(handle: Long, kind: Int, json: String)

    /** The [nativeConsolePush] kinds, as `codes.push` in `clients/shared/console-bridge-vectors.json` lists them. */
    object ConsolePush {
        const val HOSTS = 0
        const val PAIR = 1
        const val WAKE = 2
        const val NOTICE = 3
        const val SPEED = 4
        const val LIBRARY_BEGIN = 5
        const val LIBRARY_PHASE = 6
        const val LIBRARY_GAMES = 7
        const val LIBRARY_CACHED = 8
        const val LIBRARY_RUNNING = 9
        const val LIBRARY_STALE = 10
        const val SETTINGS = 11
        const val PRESETS = 12
        const val KNOWN_HOSTS = 13
        const val PADS = 14
        const val NAVIGATE = 15
        const val PROMPT = 16
        const val LICENSES = 17
        const val PAD_TEST = 18
        const val LIBRARY_DOWNLOADS = 19
        const val PROFILES = 20
        const val HIDDEN = 21
        const val HIDE = 22
        const val LAUNCH_REFUSED = 23
        const val DEVICE_CODE = 24
        const val DIAL_END = 25
        const val SEAT_WAKE = 26
        const val PAD_SESSION = 27
        const val FIRST_PICTURE = 28
    }

    /**
     * Block until the next event: `{"action": <OverlayAction>}`, `{"feel": <cue>}` ([Feel.from]
     * reads it), `{"editing": bool}`, `{"edit_text": <EditField>}`,
     * `{"announce": "<focused row>"}` (speak it), `{"settings": <Settings>}` (persist it),
     * `{"cmds": [<ConsoleCmd>]}` (run them), `{"pictures": [{"id", "kind"}]}` (answer each with
     * [nativeConsolePicture]), `{"gles": 2 | 3}`, `{"dead": "<why>"}`. `""` for an unknown handle.
     * Call from a thread of its own.
     */
    external fun nativeConsoleNextEvent(handle: Long): String

    /** The cue named [key] ([Feel.key]) for two voice coils: interleaved stereo PCM at [rate] Hz. */
    external fun nativeFeelCoils(key: String, rate: Int): ShortArray

    /**
     * The cue named [key] ([Feel.key]) as a Steam pad's pulse trains, five numbers each: the start
     * in ms, the side (0 left, 1 right, 2 both), µs on, µs off, the count.
     */
    external fun nativeFeelPulses(key: String): IntArray

    /** One title's poster, encoded (JPEG/PNG bytes). */
    external fun nativeConsoleLibraryArt(handle: Long, id: String, bytes: ByteArray)

    /**
     * The answer to one entry of a `pictures` event: title [id]'s picture of [kind] (`hero`,
     * `header` or `logo`), encoded, or empty [bytes] where there is none.
     */
    external fun nativeConsolePicture(handle: Long, id: String, kind: String, bytes: ByteArray)

    /** A profile's picture, encoded, under the URL `FetchAvatar` named. */
    external fun nativeConsoleAvatar(handle: Long, url: String, bytes: ByteArray)
}
