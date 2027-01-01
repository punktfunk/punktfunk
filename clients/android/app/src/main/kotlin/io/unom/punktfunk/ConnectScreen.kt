package io.unom.punktfunk

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.withStarted
import io.unom.punktfunk.components.HostLine
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.discovery.DiscoveredHost
import io.unom.punktfunk.kit.library.LibraryClient
import io.unom.punktfunk.kit.library.RunningGame
import io.unom.punktfunk.kit.library.nowPlaying
import io.unom.punktfunk.kit.link.DeepLinks
import io.unom.punktfunk.kit.link.StartScreen
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.models.ActiveSession
import io.unom.punktfunk.models.PendingTrust
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * How long a host's advertised actions stay fresh before this screen asks again — the desktop's
 * `pf_client_core::host_actions::TTL`. "Release kept screens" comes and goes with the screens a
 * stream leaves behind.
 */
private const val HOST_ACTIONS_TTL_MS = 20_000L

/**
 * The Hosts tab: discovery, trust and the dial itself.
 *
 * The engine is a [ConnectController], remembered here for the screen's life: the dial and its
 * wake fallback, trust, request access and the `punktfunk://` router, with the state they share.
 * This function runs the effects that feed it (the browse, the probe sweep, host actions, what
 * each host has up and whether it lists several profiles) and the acts only this screen has.
 * What is drawn lives beside it: [ConnectGrid], the host page ([HostDetailScreen]) in the grid's
 * place while one is open, and
 * [ConnectPrompts] over both. Each takes what it displays and hands back what was pressed.
 */
@Composable
fun ConnectScreen(
    settings: Settings,
    onConnected: (ActiveSession) -> Unit,
    // Writes the global settings back: a speed test landing in the defaults layer
    // (design/client-settings-profiles.md §5.3), and the default host set, cleared or forgotten.
    onSettingsChange: (Settings) -> Unit = {},
    // (host, pinned preset id): Browse library on a card or the host page. A pinned card opens
    // its own shelf, whose launches run with that preset; null is the host's own.
    onOpenLibrary: (KnownHost, String?) -> Unit = { _, _ -> },
    // A `punktfunk://` URL to route (design/client-deep-links.md §3). This screen owns it because
    // it owns the connect path — trust decisions, the local-network grant, wake-and-retry — and a
    // link must go through all of them, not around them.
    deepLink: String? = null,
    onDeepLinkHandled: () -> Unit = {},
    // A link pasted into the Add host sheet. App takes it, since an invite's join is above this screen.
    onLinkTyped: (String) -> Unit = {},
    // Whether ACCESS_LOCAL_NETWORK is held. App asks on entry and re-checks on resume, since the
    // console shell needs the grant too; this screen gates on it and re-asks from its banner.
    lnpGranted: Boolean,
    onAskLocalNetwork: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val settingsNow = rememberUpdatedState(settings)
    val lnpNow = rememberUpdatedState(lnpGranted)
    val onConnectedNow = rememberUpdatedState(onConnected)
    val ctl = remember { ConnectController(context, scope, settingsNow, lnpNow, onConnectedNow) }
    val knownHostStore = ctl.knownHostStore
    val presetStore = ctl.presetStore
    val discovery = ctl.discovery
    var host by remember { mutableStateOf("") }
    var hostName by remember { mutableStateOf("") }
    var port by remember { mutableStateOf("9777") }
    // The host streams at exactly this mode; "Native" settings resolve from the device display.
    val (w, h, hz) = settings.effectiveMode(context)

    // Back from the background the browse is idle, its re-query interval doubling: ask again, so
    // returning to the screen is enough. Not on first entry, where ON_RESUME fires right after
    // the effect below starts the browse.
    DisposableEffect(Unit) {
        val lifecycle = (context as? LifecycleOwner)?.lifecycle
        var wasPaused = false
        val obs = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_PAUSE -> wasPaused = true
                Lifecycle.Event.ON_RESUME -> {
                    if (wasPaused) discovery.rescan()
                    wasPaused = false
                }
                else -> {}
            }
        }
        lifecycle?.addObserver(obs)
        onDispose { lifecycle?.removeObserver(obs) }
    }
    DisposableEffect(Unit) {
        ctl.resumeBrowse()
        onDispose { ctl.pauseBrowse() }
    }

    // The preset catalog as the cards draw it, re-read on entry: Settings may have changed it.
    var presets by remember { mutableStateOf(presetStore.all()) }
    // Learn name, wake MAC(s), OS and mgmt port from live adverts for saved hosts (parity with
    // the desktop clients). Runs only when the discovered set changes; each prefs write is
    // guarded (no-op when unchanged), and the saved list refreshes only if something was learned.
    LaunchedEffect(ctl.discovered) {
        val discovered = ctl.discovered
        val learned = withContext(Dispatchers.IO) {
            var any = false
            // Matched the way the list de-dupes (fingerprint first), so a host advertising
            // from a new lease still teaches its record.
            val saved = knownHostStore.all()
            discovered.forEach { dh ->
                val kh = saved.firstOrNull { it.matches(dh) } ?: return@forEach
                if (knownHostStore.learnName(kh, dh.name)) any = true
                if (knownHostStore.learnMac(kh, dh.mac)) any = true
                // Same for the OS-identity chain, so the card's icon survives the host sleeping.
                if (dh.os.isNotEmpty() && kh.os != dh.os) {
                    knownHostStore.learnOs(kh, dh.os)
                    any = true
                }
                // And the mgmt port, so a host off DEFAULT_MGMT_PORT keeps its library once this
                // device can no longer see the advert (VPN, routed subnet, multicast-dead Wi-Fi).
                val mgmt = dh.mgmtPort
                if (mgmt != null && kh.mgmtPort != mgmt) {
                    knownHostStore.learnMgmtPort(kh, mgmt)
                    any = true
                }
            }
            any
        }
        if (learned) ctl.refreshHosts()
    }
    // The probe sweep behind [ConnectController.reachable]. An mDNS advert is not proof of life: a
    // suspending host sends no goodbye, and its cache entry lives 75 minutes. [HostServices.sweep]
    // probes every saved host at its live and saved address every ~12 s, and at once on a network
    // change; gated on LNP, since blocked UDP would only time out.
    var networkGen by remember { mutableIntStateOf(0) }
    DisposableEffect(Unit) {
        val onNetwork: () -> Unit = { networkGen++ }
        discovery.addNetworkListener(onNetwork)
        onDispose { discovery.removeNetworkListener(onNetwork) }
    }
    // Probe laps wait while the app is away: a stopped activity does not pause a coroutine.
    val appLifecycle = (context as? LifecycleOwner)?.lifecycle
    LaunchedEffect(ctl.savedHosts, lnpGranted, networkGen) {
        if (!lnpGranted) {
            ctl.reachable = emptySet()
            return@LaunchedEffect
        }
        while (true) {
            appLifecycle?.withStarted {}
            val saved = ctl.savedHosts
            val swept = withContext(Dispatchers.IO) {
                ctl.services.sweep(saved) { kh -> ctl.discovered.firstOrNull { kh.matches(it) } }
            }
            ctl.reachable = swept.reachable
            // A pinned host that answered somewhere else has moved, and the sweep followed it so
            // the dial and the library fetch go where it lives. The list refresh restarts this loop.
            if (swept.moved) {
                ctl.refreshHosts()
                return@LaunchedEffect
            }
            delay(12_000)
        }
    }
    LaunchedEffect(Unit) { ctl.loadIdentity() }
    // A saved host being edited (name / address / port / MAC).
    var editTarget by remember { mutableStateOf<KnownHost?>(null) }

    // What each paired host says this device may do TO it — sleep, restart, shut it down
    // (`design/host-actions.md` §7) — by fingerprint, with the moment we last asked.
    //
    // Learned on a slow TTL rather than when a menu opens: the row list has to be settled BEFORE
    // the menu draws, or rows would appear under a finger already on its way down, and two of
    // these rows end whatever is running on that machine. Empty for an older host (no such
    // route), an unreachable one, and any device without the grant — the menu simply has no
    // power rows then.
    var hostActions by remember { mutableStateOf<Map<String, List<HostActions.Action>>>(emptyMap()) }
    var hostActionsAt by remember { mutableStateOf<Map<String, Long>>(emptyMap()) }
    // The screens each paired host offers this device and its pick (`design/screen-pick.md`),
    // asked every lap: another device starting a stream moves `in_use_by`.
    var screens by remember { mutableStateOf<Map<String, DisplayTargets.Targets>>(emptyMap()) }
    fun recordScreens(fp: String, found: DisplayTargets.Targets?) {
        screens = if (found == null) screens - fp else screens + (fp to found)
    }
    // What each paired host has up, by fingerprint: a card's "Playing …" and Resume. Asked every lap.
    var running by remember { mutableStateOf<Map<String, List<RunningGame>>>(emptyMap()) }
    // The hosts that list two profiles or more, by fingerprint: where Switch profile is a choice.
    var multiProfile by remember { mutableStateOf<Set<String>>(emptySet()) }
    LaunchedEffect(ctl.savedHosts, ctl.identity) {
        val id = ctl.identity ?: return@LaunchedEffect
        while (true) {
            appLifecycle?.withStarted {}
            val now = android.os.SystemClock.elapsedRealtime()
            for (kh in ctl.savedHosts) {
                if (!kh.answers) continue
                if (!kh.isOnline(ctl.reachable)) {
                    running = running - kh.fpHex
                    lastRunning.remove(kh.fpHex)
                    continue
                }
                recordScreens(
                    kh.fpHex,
                    withContext(Dispatchers.IO) {
                        DisplayTargets.fetch(id, kh.address, kh.effectiveMgmtPort, kh.pins, kh.port)
                    },
                )
                val up = withContext(Dispatchers.IO) {
                    LibraryClient.fetchRunning(
                        kh.address, kh.effectiveMgmtPort, id, kh.pins, kh.port,
                    )
                }
                running = running + (kh.fpHex to up)
                lastRunning[kh.fpHex] = up
                if (now - (hostActionsAt[kh.fpHex] ?: 0L) < HOST_ACTIONS_TTL_MS) continue
                // Stamp BEFORE the request, so a slow host cannot make every lap ask again.
                hostActionsAt = hostActionsAt + (kh.fpHex to now)
                val found = withContext(Dispatchers.IO) {
                    HostActions.list(id, kh.address, kh.effectiveMgmtPort, kh.pins, kh.port)
                }
                hostActions = hostActions + (kh.fpHex to found)
                // A failed answer keeps what the host listed before.
                when (val listing = withContext(Dispatchers.IO) {
                    HostProfiles.fetch(id, kh.address, kh.effectiveMgmtPort, kh.pins, kh.port)
                }) {
                    is ProfilesAnswer.Listed ->
                        multiProfile = if (listing.rows.size > 1) multiProfile + kh.fpHex else multiProfile - kh.fpHex
                    ProfilesAnswer.NoProfiles -> multiProfile = multiProfile - kh.fpHex
                    is ProfilesAnswer.Failed -> {}
                }
            }
            delay(30_000)
        }
    }
    // The Switch profile picker a host menu opened; its answer is null while the host is asked.
    var switching by remember { mutableStateOf<Pair<KnownHost, ProfilesAnswer?>?>(null) }
    // A destructive host action awaiting its confirmation (restart / shut down).
    var confirmAction by remember { mutableStateOf<Pair<KnownHost, HostActions.Action>?>(null) }

    // Discovered hosts not already saved — a saved host (paired or TOFU) belongs in "Saved hosts",
    // not also in "Discovered", so we hide the overlap (matched by fingerprint when both carry it, so
    // it survives a DHCP address change; else by address:port). Mirrors the Apple client.
    val discoveredUnsaved = ctl.discovered.filter { dh -> ctl.savedHosts.none { it.matches(dh) } }

    // A speed test in flight: which host+preset it is measuring, and how far it has got. The
    // measurement is over a real connect, so it takes the same `connecting` gate every dial does.
    var speedTest by remember { mutableStateOf<HostCardEntry?>(null) }
    var speedTestPhase by remember { mutableStateOf<SpeedTestPhase>(SpeedTestPhase.Connecting) }

    fun startSpeedTest(entry: HostCardEntry) {
        val id = ctl.requireIdentity() ?: return
        // The magic packet isn't the only thing LNP blocks: without the grant this would EPERM its
        // way to a timeout and report a dead link on a perfectly good one.
        if (!lnpGranted) {
            ctl.lnpPrompt = true
            return
        }
        speedTest = entry
        speedTestPhase = SpeedTestPhase.Connecting
        ctl.notice = null
        ctl.connecting = true
        ctl.pauseBrowse() // a browse running through the burst would measure itself
        scope.launch {
            runSpeedTest(
                ctl.services, id, entry.host.address, entry.host.port, entry.host.fpHex, context.resources,
            ) { p ->
                // A dismissed dialog abandons the run; don't drag it back onto the screen.
                if (speedTest != null) speedTestPhase = p
            }
            ctl.connecting = false
            ctl.resumeBrowse()
        }
    }

    fun togglePin(kh: KnownHost, preset: StreamPreset) {
        HostRecords.togglePin(knownHostStore, kh, preset.id)
        ctl.refreshHosts()
    }

    // "Copy link" — the self-emitted form (design/client-deep-links.md §4): the host's STABLE id
    // first, with `host=` and `fp=` alongside, so it survives an address change and degrades to a
    // confirmation sheet when the record is gone. A PINNED card copies its own preset; a host card
    // copies none and keeps honouring the host's binding, like a tap on it.
    fun copyLink(kh: KnownHost, pin: StreamPreset?) {
        val url = DeepLinks.forHost(kh, preset = pin?.id).toUrl()
        val copied = putLinkOnClipboard(context, url)
        val message = linkCopyMessage(copied)?.let { context.getString(it) } ?: return
        // A success dressed as an error banner is a small lie: the notice line for a copy, the
        // status line for a failure.
        if (copied) ctl.notice = message else ctl.status = message
    }

    // Host actions (`design/host-actions.md` §7) — sleep, restart or shut the host down. The
    // menu rows come from what the HOST said it lets this device do, so a device without the
    // Host-power grant is offered none; a destructive one still asks first, because losing what
    // is running on that machine is not something a mis-tap should be able to do.
    fun runHostAction(kh: KnownHost, a: HostActions.Action) {
        val id = ctl.requireIdentity() ?: return
        val name = kh.name.ifBlank { kh.address }
        val action = a.text(context.resources)
        ctl.notice = context.getString(R.string.hostcard_action_asking, action, name)
        ctl.status = null
        // Whatever the host said about itself is about to be wrong: ask again next sweep.
        hostActionsAt = hostActionsAt - kh.fpHex
        scope.launch {
            ctl.notice = withContext(Dispatchers.IO) {
                HostActions.invoke(
                    id, kh.address, kh.effectiveMgmtPort, kh.pins, name, a.id, action, kh.port,
                )
            }.words(context.resources)
        }
    }

    fun hostAction(kh: KnownHost, a: HostActions.Action) {
        when {
            // The host already said it cannot do this right now — say why, rather than send a
            // request we know it will refuse.
            !a.available ->
                ctl.notice = a.reason(context.resources).ifEmpty {
                    context.getString(R.string.hostcard_action_unavailable_body, a.text(context.resources))
                }
            a.danger -> confirmAction = kh to a
            else -> runHostAction(kh, a)
        }
    }

    // A Screen row: write its pick on the host, then show what the host answers. The checked
    // row and a greyed one carry no pick and write nothing.
    fun pickScreen(kh: KnownHost, row: DisplayTargets.ScreenRow) {
        val pick = row.pick ?: return
        val id = ctl.requireIdentity() ?: return
        val res = context.resources
        ctl.status = null
        scope.launch {
            val (refused, found) = withContext(Dispatchers.IO) {
                DisplayTargets.setPick(
                    id, kh.address, kh.effectiveMgmtPort, kh.pins, pick, row.label, kh.port,
                ) to DisplayTargets.fetch(id, kh.address, kh.effectiveMgmtPort, kh.pins, kh.port)
            }
            recordScreens(kh.fpHex, found)
            refused?.let { ctl.status = it.words(res) }
        }
    }

    // Switch profile: ask the host, show the picker. A pick saves; it does not connect.
    fun switchProfile(kh: KnownHost) {
        val id = ctl.requireIdentity() ?: return
        switching = kh to null
        scope.launch {
            val answer = withContext(Dispatchers.IO) {
                HostProfiles.fetch(id, kh.address, kh.effectiveMgmtPort, kh.pins, kh.port)
            }
            if (switching?.first?.id == kh.id) switching = kh to answer
        }
    }

    // "Send logs to host" — [SendLogs], the same upload the console's host menu runs. The outcome
    // is a notice either way (success and failure both name the host), because the row's whole job
    // is to tell a reporter whether the bundle actually landed.
    fun sendLogs(kh: KnownHost) {
        val id = ctl.requireIdentity() ?: return
        ctl.notice = context.getString(R.string.hostcard_sending_logs, kh.name.ifBlank { kh.address })
        ctl.status = null
        scope.launch {
            val message = withContext(Dispatchers.IO) { SendLogs.toHost(context, id, kh) }
            ctl.notice = message
        }
    }

    // A `punktfunk://` link, routed once the identity has landed: the effect reruns when it does.
    LaunchedEffect(deepLink, ctl.identity, ctl.savedHosts) {
        val url = deepLink ?: return@LaunchedEffect
        if (ctl.identity == null) return@LaunchedEffect
        onDeepLinkHandled()
        ctl.openLink(url)
    }

    var showManualSheet by remember { mutableStateOf(false) }

    fun forgetHost(kh: KnownHost) {
        HostRecords.forget(context, knownHostStore, kh, settings)?.let(onSettingsChange)
        ctl.refreshHosts()
    }

    /** Point the start-screen setting at [kh], or clear it. The caller persists. */
    fun setDefaultHost(kh: KnownHost, on: Boolean) {
        onSettingsChange(settings.copy(defaultHost = if (on) kh.id else null))
    }

    // The host whose page is open, by record id: the page draws the live record, and a host
    // removed from under it falls back to the grid.
    var detailId by rememberSaveable { mutableStateOf<String?>(null) }
    val detail = detailId?.let { id -> ctl.savedHosts.firstOrNull { it.id == id } }
    val defaultHostId = StartScreen.defaultHost(settings.defaultHost, ctl.savedHosts).host?.id
    fun lineOf(kh: KnownHost) = HostLine.of(
        pinned = kh.fpHex.isNotEmpty(),
        online = kh.isOnline(ctl.reachable),
        connecting = false,
        playing = running[kh.fpHex]?.nowPlaying(),
        wakes = settings.autoWakeEnabled && kh.mac.isNotEmpty(),
        inviteEnded = kh.invite?.ended,
    )

    // A join saves its host, replaces an invite or marks one as ended.
    val joinFlow = remember { JoinFlow.shared(context) }
    LaunchedEffect(joinFlow.stage) { ctl.refreshHosts() }

    if (detail != null) {
        val kh = detail
        val online = kh.isOnline(ctl.reachable)
        // Every write below reads the record again: the page may have changed it since it drew.
        fun write(edit: (KnownHost) -> Unit) {
            knownHostStore.byId(kh.id)?.let(edit)
            ctl.refreshHosts()
        }
        HostDetailScreen(
            host = kh,
            os = ctl.discovered.firstOrNull { kh.matches(it) && it.os.isNotEmpty() }?.os ?: kh.os,
            status = lineOf(kh),
            notice = ctl.notice,
            failure = ctl.status,
            isDefault = defaultHostId == kh.id,
            presets = presets,
            power = hostActions[kh.fpHex].orEmpty(),
            screens = screens[kh.fpHex],
            busy = ctl.connecting,
            acts = HostPageActs(
                back = { detailId = null },
                connect = { ctl.connect(kh.address, kh.port, saved = kh) },
                // The fetch authenticates with the pinned identity, so only a paired host browses.
                browse = if (kh.answers) ({ onOpenLibrary(kh, null) }) else null,
                switchProfile = if (kh.canSwitchProfile(multiProfile)) ({ switchProfile(kh) }) else null,
                bind = { id -> write { HostRecords.bindPreset(knownHostStore, it, id, null) } },
                togglePin = { id -> write { HostRecords.togglePin(knownHostStore, it, id) } },
                pickScreen = { row -> pickScreen(kh, row) },
                edit = { editTarget = kh },
                giveAddress = { typed ->
                    write {
                        val (addr, port) = DeepLinks.typedHost(typed, it.port)
                        if (addr.isNotEmpty()) knownHostStore.save(it.given(addr, port))
                    }
                },
                useAddress = { row -> write { knownHostStore.save(it.movedTo(row.address, row.port)) } },
                removeAddress = { row -> write { knownHostStore.save(it.withoutAddress(row.address, row.port)) } },
                setClipboard = { on -> write { HostRecords.setClipboard(knownHostStore, it, on) } },
                setKeepAddress = { on -> write { HostRecords.setKeepAddress(knownHostStore, it, on) } },
                speedTest = { startSpeedTest(HostCardEntry(kh, null)) },
                copyLink = { copyLink(kh, null) },
                pair = {
                    ctl.pendingTrust = PendingTrust(
                        kh.address, kh.port, kh.name, kh.fpHex.ifEmpty { null }, PendingTrust.Kind.PAIR,
                    )
                },
                unpair = { write { HostRecords.unpair(knownHostStore, it) } },
                setDefault = { on -> setDefaultHost(kh, on) },
                wake = if (kh.mac.isNotEmpty() && !online) ({ ctl.wakeHost(kh) }) else null,
                power = { a -> hostAction(kh, a) },
                // The upload authenticates with the streaming cert: a paired host that answers.
                // As `logring::can_send`: a paired identity, to a host that answers.
                sendLogs = if (kh.paired && online) ({ sendLogs(kh) }) else null,
                remove = {
                    detailId = null
                    forgetHost(kh)
                },
            ),
        )
    } else {
        ConnectGrid(
            savedHosts = ctl.savedHosts,
            discovered = ctl.discovered,
            discoveredUnsaved = discoveredUnsaved,
            reachable = ctl.reachable,
            presets = presets,
            pinsFor = presetStore::pinsFor,
            connecting = ctl.connecting,
            notice = ctl.notice,
            status = ctl.status,
            lnpGranted = lnpGranted,
            onAskLocalNetwork = { ctl.lnpPrompt = true },
            onConnect = { kh, oneOff -> ctl.connect(kh.address, kh.port, oneOffPreset = oneOff, saved = kh) },
            onConnectDiscovered = { dh -> ctl.connect(dh.host, dh.port, dh) },
            onDetails = { kh -> detailId = kh.id },
            onWake = { kh -> ctl.wakeHost(kh) },
            onUseAsController = { kh -> ctl.useAsController(kh) },
            onSwitchProfile = { kh -> switchProfile(kh) },
            multiProfile = multiProfile,
            screens = screens,
            running = running,
            onResume = { kh, pin, id ->
                ctl.connect(kh.address, kh.port, oneOffPreset = pin?.id, launch = id, saved = kh)
            },
            onCopyLink = { kh, pin -> copyLink(kh, pin) },
            onTogglePin = { kh, p -> togglePin(kh, p) },
            onBrowseLibrary = { kh, pin -> onOpenLibrary(kh, pin?.id) },
            defaultHostId = defaultHostId,
            autoWake = settings.autoWakeEnabled,
            onRescan = { discovery.rescan() },
            onAddHost = { showManualSheet = true },
        )
    }

    // Add Host is not in ConnectPrompts: its form fields are remembered HERE, so a half-typed
    // address survives the sheet being dismissed and reopened.
    if (showManualSheet) {
        AddHostSheet(
            hostName = hostName,
            onHostNameChange = { hostName = it },
            host = host,
            onHostChange = { host = it },
            port = port,
            onPortChange = { port = it },
            connecting = ctl.connecting,
            modeLabel = "$w×$h@$hz",
            onDismiss = { showManualSheet = false },
            onConnect = { h2, p, n -> ctl.connect(h2, p, manualName = n) },
            onLink = {
                host = ""
                onLinkTyped(it)
            },
        )
    }

    // Which layer a measurement would land in. Resolved here, not in the prompt: it is a question
    // for the preset store, and the Apply button and the caption above it must agree on the answer.
    val speedTestTarget = speedTest?.let { SpeedTestTarget.resolve(it.host, it.pin?.id, presetStore) }
    // Prefill a not-yet-learned MAC from the host's live advert, mirroring Apple's
    // `discovery.hosts.first { host.matches($0) }?.macAddresses`.
    val editSuggestedMacs =
        editTarget?.let { kh -> ctl.discovered.firstOrNull { kh.matches(it) }?.mac } ?: emptyList()

    ctl.profileAsk?.let { ask ->
        ProfilePickerDialog(
            hostName = ask.host.name.ifBlank { ask.host.address },
            answer = ProfilesAnswer.Listed(ask.listed),
            saved = ask.host.asProfile,
            gone = ask.gone,
            art = rememberProfileArt(ask.host),
            onPick = { ask.answer.complete(it) },
            onDismiss = { ask.answer.complete(null) },
        )
    }
    ctl.takeoverAsk?.let { ask ->
        TakeoverDialog(ask.question) { yes ->
            ctl.takeoverAsk = null
            ask.answer.complete(yes)
        }
    }
    ctl.seatWait?.let { w ->
        SeatWaitDialog(w, onCancel = { w.cancelled.complete(Unit); ctl.seatWait = null })
    }
    ctl.unlockAsk?.let { UnlockPromptDialog(it) }
    switching?.let { (kh, answer) ->
        ProfilePickerDialog(
            hostName = kh.name.ifBlank { kh.address },
            answer = answer,
            saved = kh.remembered,
            gone = null,
            art = rememberProfileArt(kh),
            onPick = { pick ->
                HostRecords.savePick(knownHostStore, kh, pick)
                ctl.refreshHosts()
                switching = null
            },
            onDismiss = { switching = null },
            onAskEveryTime = {
                HostRecords.savePick(knownHostStore, kh, null)
                ctl.refreshHosts()
                switching = null
            },
        )
    }

    // A destructive host action's confirmation. Kept here rather than in ConnectPrompts because
    // it is a one-question dialog owned by the row that raised it — the same place the row's
    // handler lives.
    confirmAction?.let { (kh, a) ->
        HostActionConfirmDialog(
            hostName = kh.name.ifBlank { kh.address },
            action = a,
            onConfirm = { confirmAction = null; runHostAction(kh, a) },
            onDismiss = { confirmAction = null },
        )
    }

    // Everything that floats above whichever home was drawn, in one place and in one order — see
    // ConnectPrompts.kt. It decides nothing: each action below lands back in the controller.
    ConnectPrompts(
        identity = ctl.identity,
        services = ctl.services,
        pendingTrust = ctl.pendingTrust,
        onPendingTrustChange = { ctl.pendingTrust = it },
        onTrustNew = ctl::trustNew,
        onPaired = ctl::paired,
        onRequestAccess = ctl::requestAccess,
        pendingLinkConnect = ctl.pendingLinkConnect,
        onConfirmLinkConnect = ctl::confirmLinkConnect,
        onDismissLinkConnect = { ctl.pendingLinkConnect = null },
        awaitingHostName = ctl.awaitingHostName,
        awaitingCode = ctl.awaitingCode,
        onCancelApproval = ctl::cancelApproval,
        speedTest = speedTest,
        speedTestTarget = speedTestTarget,
        speedTestPhase = speedTestPhase,
        onApplySpeedTest = { toPreset ->
            val done = speedTestPhase as? SpeedTestPhase.Done
            if (done != null && speedTestTarget != null) {
                val wrote = applySpeedTestResult(
                    done.recommendedKbps, speedTestTarget, toPreset, presetStore, settings,
                    onSettingsChange,
                )
                presets = presetStore.all()
                ctl.notice = speedTestApplied(wrote, mbitRate(done.recommendedMbps)).words(context.resources)
            }
            speedTest = null
        },
        onDismissSpeedTest = { speedTest = null },
        editTarget = editTarget,
        editSuggestedMacs = editSuggestedMacs,
        onSaveHost = { updated ->
            knownHostStore.save(updated)
            ctl.refreshHosts()
            editTarget = null
        },
        onDismissEdit = { editTarget = null },
        lnpPrompt = ctl.lnpPrompt,
        onAllowLocalNetwork = {
            ctl.lnpPrompt = false
            onAskLocalNetwork()
        },
        onOpenSystemSettings = {
            ctl.lnpPrompt = false
            context.startActivity(
                Intent(
                    android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                    Uri.fromParts("package", context.packageName, null),
                ),
            )
        },
        onDismissLnpPrompt = { ctl.lnpPrompt = false },
        connectingHostName = ctl.connectingHostName,
        waker = ctl.waker,
        onCancelConnect = ctl::cancelConnect,
        startingProfile = ctl.startingProfile,
    )
}

/**
 * One entry in the saved-hosts grid: a host's own card ([pin] null), or one of its pinned
 * host+preset cards. Pins are additive presentation state on the host record — never duplicated
 * host entries, which would fork pairing, trust and renames
 * (design/client-settings-profiles.md §5.2a).
 */
internal data class HostCardEntry(val host: KnownHost, val pin: StreamPreset?) {
    val key: String get() = "card-${host.id}-${pin?.id ?: "primary"}"
}

/**
 * Whether NEARBY_WIFI_DEVICES is held (API 33+; not applicable below). We request it opportunistically
 * as a multicast-reception hedge on OEMs that filter multicast without it, but discovery (raw mDNS via
 * the native core + MulticastLock) does not depend on it.
 */
internal fun hasNearbyPermission(context: Context): Boolean =
    Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
        ContextCompat.checkSelfPermission(context, Manifest.permission.NEARBY_WIFI_DEVICES) ==
        PackageManager.PERMISSION_GRANTED

/**
 * Whether ACCESS_LOCAL_NETWORK is held (API 37+; below, the permission doesn't exist and local
 * network access is implicit). Android 17's Local Network Protection blocks ALL local-network
 * traffic for apps targeting SDK 37 without this runtime grant: UDP sends fail with EPERM, so the
 * QUIC dial surfaces as a silent handshake timeout and the mDNS browse receives nothing. Unlike
 * [hasNearbyPermission] this is load-bearing — nothing on the connect screen works without it.
 */
internal fun hasLocalNetworkPermission(context: Context): Boolean =
    Build.VERSION.SDK_INT < Build.VERSION_CODES.CINNAMON_BUN ||
        ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_LOCAL_NETWORK) ==
        PackageManager.PERMISSION_GRANTED

/**
 * True when a saved host and a discovered advert are the same machine. The fingerprints decide it
 * alone, by the name or by the ML-DSA-87 pin ([KnownHost.names]) — it survives a DHCP address
 * change, and it keeps the other OS of a dual-boot box (one lease, one MAC, a certificate each)
 * out of the record already saved for the first. Only when neither pair has both sides does the
 * address answer. Mirrors the Apple client's `StoredHost.matches` and the Rust
 * `discovery::same_host`; de-dupes "Discovered" against "Saved hosts".
 */
internal fun KnownHost.matches(dh: DiscoveredHost): Boolean =
    names(dh.fingerprint, dh.pq) ?: (address == dh.host && port == dh.port)

/**
 * True when a saved host is reachable RIGHT NOW: it answered the last QUIC probe. Deliberately NOT
 * "advertising on mDNS" — an advert is a cache entry a sleeping host keeps alive for up to 75
 * minutes, so reading it as presence would leave the pip green and Wake-on-LAN silent for exactly
 * the machine that needs waking. It also never covers a routed host (Tailscale/VPN), which answers
 * a dial it never advertised for.
 *
 * `internal`, not private: ConnectGrid draws the same pip. The console tests `id in reachable`
 * itself (ConsoleJson).
 */
internal fun KnownHost.isOnline(reachable: Set<String>): Boolean = id in reachable
