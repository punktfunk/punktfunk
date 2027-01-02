package io.unom.punktfunk

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.ContentTransform
import androidx.compose.animation.AnimatedContentTransitionScope
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Icon
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import android.Manifest
import android.os.Build
import android.os.SystemClock
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.compose.ui.res.stringResource
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.discovery.HostDiscovery
import io.unom.punktfunk.kit.link.DeepLinkResult
import io.unom.punktfunk.kit.link.DeepLinks
import io.unom.punktfunk.kit.link.HostResolution
import io.unom.punktfunk.kit.link.StartScreen
import io.unom.punktfunk.kit.link.host
import io.unom.punktfunk.kit.RedialBudget
import io.unom.punktfunk.kit.SessionEndClass
import io.unom.punktfunk.kit.security.KnownHostStore
import io.unom.punktfunk.console.SkiaConsole
import io.unom.punktfunk.console.SkiaConsoleShell
import io.unom.punktfunk.models.ActiveSession
import io.unom.punktfunk.models.LibraryReturn
import io.unom.punktfunk.models.Tab
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@Composable
fun App(forceGamepadUi: Boolean = false) {
    val context = LocalContext.current
    val activity = context as? MainActivity
    val settingsStore = remember { SettingsStore(context) }
    var settings by remember { mutableStateOf(settingsStore.load()) }
    // Native opens every output by this switch, the console's sounds included.
    LaunchedEffect(settings.lowLatencyAudio) { NativeBridge.nativeSetLowLatencyAudio(settings.lowLatencyAudio) }
    // The active session (null = not streaming), held for the process: a recreated activity shows
    // the same stream. It carries the settings the connect resolved.
    val session = SessionGate.owner.session
    val owner = SessionGate.owner
    var tab by remember { mutableStateOf(Tab.Connect) }
    // Set when a session ends because its game exited and it began as a library launch: the host
    // whose library the console shell should come back to. Held HERE because the shell's own
    // navigation state does not outlive the stream. Cleared once the shell has consumed it, so a
    // later manual Back out of the library is not undone by a stale value.
    var reopenLibrary by remember { mutableStateOf<LibraryReturn?>(null) }
    // The shelf the Library tab shows, as a [Shelf] id: a card's Browse library, Start in and a
    // game's exit set it; null is the shelf the tab last showed. Held here beside `tab`: a
    // `remember` inside the tab does not outlive the stream a launch off the shelf starts.
    var shelfId by remember { mutableStateOf<String?>(null) }
    fun showShelf(hostId: String, presetId: String?) {
        shelfId = Shelf.id(hostId, presetId).also { LibraryLayout.rememberShelf(context, it) }
        tab = Tab.Library
    }
    // Whether that shelf dials the host's desktop as it opens (`start_in = stream`). Only the
    // cold start sets it. A launch off the shelf, a picked shelf and a tab switch disarm it: a
    // shelf composed again would read it as a cold start and dial again.
    var touchAutoStream by remember { mutableStateOf(false) }

    // A stream's capture hides the pad it claims (a Sony pad's forced USB claim, the paused SC2
    // menu capture) until the stream screen is disposed, after its fade-out. Held from a console
    // launch until [PAD_RETURN_MS] past the session, so that gap keeps the console up.
    var padHeldByStream by remember { mutableStateOf(false) }
    LaunchedEffect(session, padHeldByStream) {
        if (session != null || !padHeldByStream) return@LaunchedEffect
        delay(PAD_RETURN_MS)
        padHeldByStream = false
    }

    // Console (gamepad) mode mirrors the Apple client: the setting AND (its mode says Always OR a
    // pad is attached OR this is a TV OR the dev force flag). Flips live as controllers
    // connect/disconnect — unless the mode is Always, where it simply stays.
    val tv = remember { isTvDevice(context) }
    val controllerConnected by rememberControllerConnected()
    // …AND the native console host is in this build (every shipping ABI today; the sysprop
    // `debug.punktfunk.console_backend=none` forces the touch UI for on-glass triage). Without a
    // console to draw, a controller drives the touch UI through Compose's own focus.
    val skiaConsole = remember { SkiaConsole.wanted() }
    // …AND it actually came up: a console whose native create failed or whose render thread died
    // ([SkiaConsole.healthy], observable) would front a SurfaceView nothing ever paints — a gray
    // screen with a working pad probe, which is worse than the touch UI it replaced.
    // …AND no join is up: its prompts are Compose, which the console's surface would keep the pad from.
    val joinFlow = remember { JoinFlow.shared(context) }
    val gamepadUi = skiaConsole && SkiaConsole.healthy && joinFlow.stage == null && gamepadUiActive(
        settings.gamepadUiEnabled, settings.gamepadUiMode, controllerConnected || padHeldByStream, tv,
        forceGamepadUi,
    )

    // The runtime grant both shells need before the network works, asked above them: the console
    // shell fronts a phone the moment a pad is attached, and an ask that lived only in the touch
    // screen never ran there. Android 17 blocks the browse, the probes and the dial without
    // ACCESS_LOCAL_NETWORK; NEARBY_WIFI_DEVICES (API 33+) is the multicast hedge some OEMs want.
    var lnpGranted by remember { mutableStateOf(hasLocalNetworkPermission(context)) }
    val discovery = remember { HostDiscovery.shared(context) }
    val localNetLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        lnpGranted = granted
        // A browse started before the grant has dead sockets. The touch grid shows a denial as
        // its banner; the console has only a notice.
        if (granted) {
            discovery.restart()
        } else if (gamepadUi) {
            SkiaConsole.notice(context.getString(R.string.android_lnp_denied_body))
        }
    }
    val nearbyLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { _ -> /* a hint only; the browse runs either way */ }
    LaunchedEffect(Unit) {
        if (!lnpGranted) {
            localNetLauncher.launch(Manifest.permission.ACCESS_LOCAL_NETWORK)
        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && !hasNearbyPermission(context)) {
            // On 37+ the two share a group, so the grant above already covers this one.
            nearbyLauncher.launch(Manifest.permission.NEARBY_WIFI_DEVICES)
        }
    }
    // A grant made in system settings neither kills nor notifies the app; the return does.
    DisposableEffect(Unit) {
        val lifecycle = activity?.lifecycle ?: return@DisposableEffect onDispose {}
        val obs = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME && !lnpGranted && hasLocalNetworkPermission(context)) {
                lnpGranted = true
                discovery.restart()
            }
        }
        lifecycle.addObserver(obs)
        onDispose { lifecycle.removeObserver(obs) }
    }

    // The key service's disclosure in normal use, never mid-stream: Play rejects one reachable
    // only from Settings. When it shows is [keyCapturePrompt]; a build without the service, never.
    var keyPrompt by remember {
        mutableStateOf(
            if (!KeyCaptureService.installed(context)) {
                KeyCapturePrompt.NONE
            } else {
                keyCapturePrompt(
                    tv = tv,
                    keyboard = hasPhysicalKeyboard(),
                    escAsBackKeyboard = hasEscAsBackKeyboard(),
                    sdk = Build.VERSION.SDK_INT,
                    answered = KeyCaptureService.disclosureAnswered(context),
                    escAnswered = KeyCaptureService.escPromptAnswered(context),
                )
            },
        )
    }
    if (keyPrompt != KeyCapturePrompt.NONE && session == null && !KeyCaptureService.running) {
        val escPrompt = keyPrompt == KeyCapturePrompt.ESC
        KeyCaptureDisclosure(escPrompt = escPrompt, onDismiss = {
            keyPrompt = KeyCapturePrompt.NONE
            KeyCaptureService.markDisclosureAnswered(context, escPrompt)
        })
    }

    // System bars have ONE owner: this effect, keyed on the resolved intent. The stream and the
    // console shell hide them (a swipe shows them transiently); the touch shell and a pad session
    // show them. A per-screen `onDispose { show(...) }` would run AFTER the incoming screen's hide,
    // because `AnimatedContent` below keeps the outgoing screen composed until its fade ends.
    val immersive = if (session != null) !session.padOnly else gamepadUi
    DisposableEffect(immersive) {
        val window = activity?.window ?: return@DisposableEffect onDispose {}
        val controller = WindowCompat.getInsetsController(window, window.decorView)
        if (immersive) {
            controller.systemBarsBehavior =
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            controller.hide(WindowInsetsCompat.Type.systemBars())
        } else {
            controller.show(WindowInsetsCompat.Type.systemBars())
        }
        onDispose {}
    }
    // Orientation has the same one owner, for the same reason. A hinge across the stream lets
    // go, so a clamshell half-folded on a table stands upright and takes the tabletop split. A
    // pad session has no picture to hold a phone sideways for, and neither has a stream whose
    // picture is on a screen you watch: known as it starts, then kept current by the stream.
    val hinge = rememberFoldHinge()
    var controlsOnly by remember(session?.handle) {
        mutableStateOf(session?.settings?.secondScreen == true && pictureOnWatched(context))
    }
    HoldLandscape("shell", if (session != null) hinge == null && !session.padOnly && !controlsOnly else gamepadUi)

    // A link may not preempt a live session, so one that reaches the streaming activity is refused
    // here. Pointing at the host already being streamed is the one exception: the intent has
    // brought the app forward, and there is nothing more to do. A pad session streams no host, so
    // it refuses every link.
    val pendingLink = activity?.pendingDeepLink
    // An invite's join screen is above both shells, so neither sees such a link.
    val invited = remember(pendingLink) {
        pendingLink?.let(DeepLinks::parse)?.let { it as? DeepLinkResult.Parsed }?.link?.takeIf { it.invite != null }
    }
    val shellLink = pendingLink.takeIf { invited == null }
    LaunchedEffect(pendingLink, session) {
        val url = pendingLink ?: return@LaunchedEffect
        if (invited != null && session == null) {
            activity.pendingDeepLink = null
            joinFlow.ask(invited)
            return@LaunchedEffect
        }
        // Not streaming: the Hosts tab routes it, so a link that finds another tab up shows it.
        val live = session ?: run {
            tab = Tab.Connect
            return@LaunchedEffect
        }
        activity.pendingDeepLink = null
        val parsed = DeepLinks.parse(url) as? DeepLinkResult.Parsed ?: return@LaunchedEffect
        val target = DeepLinks.resolveHost(parsed.link, KnownHostStore(context).all())
        val sameHost = target is HostResolution.Record && target.host.id == live.hostId
        if (live.padOnly || !sameHost) {
            Toast.makeText(context, sessionRunningLine(context, live.hostId, live.padOnly), Toast.LENGTH_LONG).show()
        }
    }

    // Where a bare launch opens (design/default-host.md). `LaunchedEffect(Unit)` runs once per
    // composition of App: a cold start, not a foregrounding, a finished stream or a return from
    // Settings. Never with a link waiting — explicit intent wins — and never while the console
    // shell is up, which resolves the same policy for itself in `SkiaConsole.ensure`.
    LaunchedEffect(Unit) {
        if (gamepadUi || pendingLink != null || session != null) return@LaunchedEffect
        val hosts = KnownHostStore(context).all()
        val start = StartScreen.resolve(settings.startIn, settings.defaultHost, hosts)
        val host = start.host ?: return@LaunchedEffect
        // Stream is the library plus a connect, not a fourth screen: the shelf goes up either
        // way, so a cancelled or refused dial lands there rather than back on the host grid.
        showShelf(host.id, null)
        touchAutoStream = start is StartScreen.Stream
    }

    // The touch shell's half of "come back to the library this game was launched from" — the console
    // shell consumes the same intent on its way in (see SkiaConsoleShell). Gated on which shell is up so
    // exactly one of the two ever claims it, and cleared here so a later manual Back stays backed
    // out. A host forgotten while the game ran simply leaves us on the host grid.
    LaunchedEffect(reopenLibrary, gamepadUi) {
        if (gamepadUi) return@LaunchedEffect
        val (id, pinId) = reopenLibrary ?: return@LaunchedEffect
        KnownHostStore(context).all().firstOrNull { it.id == id }?.let { kh ->
            // A pin unpinned while the game was running is no longer a shelf: fall back to the
            // host's own, rather than a card that no longer exists.
            showShelf(kh.id, pinId?.takeIf { it in kh.pinnedPresetIds })
        }
        reopenLibrary = null
    }

    // A lost session dials the same host again after the waits [RedialBudget] gives; the host
    // resumes the session it still holds. The connect modal stays up between dials and Cancel
    // stops them. A refusal or a spent budget ends it with a toast. A redial carries no unlock:
    // a locked profile the host no longer admits goes to the key unlock or the password prompt.
    val redialScope = rememberCoroutineScope()
    var redialing by remember { mutableStateOf<Pair<String, Job>?>(null) }
    // The budget of the redial chain in progress. A loss of a redialed session keeps it; any other
    // loss starts a new one, which frees the old.
    var redialBudget by remember { mutableStateOf<RedialBudget?>(null) }
    DisposableEffect(Unit) { onDispose { redialBudget?.close() } }
    // One dial at a time: a join takes over from the redial.
    LaunchedEffect(joinFlow.stage != null) {
        if (joinFlow.stage != null) {
            redialing?.second?.cancel()
            redialing = null
        }
    }
    val redialServices = remember { HostServices(KnownHostStore(context), JniHostNative(context)) }
    var redialUnlock by remember { mutableStateOf<PasswordAsk?>(null) }
    suspend fun redialOnce(spec: DialSpec, name: String): HostServices.Dialed {
        val record = redialServices.store.resolve(spec.pinHex, spec.host, spec.port)
        val hooks = record?.takeIf { spec.promptsUnlock }?.let { r ->
            touchUnlockHooks(context, spec.identity, r, ask = { ask ->
                redialUnlock = ask
                try {
                    ask.answer.await()
                } finally {
                    redialUnlock = null
                }
            })
        }
        val row = spec.profile?.let { savedRow(it, record?.asProfile) }
        return dialUnlocked(hooks, spec.pinHex, row) { unlock -> redialServices.dial(spec, record, name, unlock = unlock) }
    }
    // The stream that leaving the app ended and when, until the player comes back ([resume]).
    // Not on a TV: Home is how a player leaves a stream there.
    var leftStream by remember { mutableStateOf<Pair<ActiveSession, Long>?>(null) }
    fun leave(ended: ActiveSession) {
        if (!tv) leftStream = ended to SystemClock.elapsedRealtime()
    }
    fun redial(dropped: DialSpec, name: String, budget: RedialBudget, lost: ActiveSession) {
        // A yes to a takeover was for the connect it answered.
        val spec = dropped.copy(takeOver = false)
        val job = redialScope.launch {
            while (true) {
                val wait = budget.nextMs()
                if (wait == null) {
                    Toast.makeText(
                        context,
                        context.getString(R.string.android_redial_gave_up, name),
                        Toast.LENGTH_LONG,
                    ).show()
                    break
                }
                delay(wait)
                when (val dialed = redialOnce(spec, name)) {
                    is HostServices.Connected -> {
                        budget.streamed()
                        val next = dialed.session.copy(
                            redialed = true,
                            launchedFromLibrary = lost.launchedFromLibrary,
                            libraryPresetId = lost.libraryPresetId,
                        )
                        owner.open(next)
                        // The player left again during the dial: nobody watches this one.
                        if (activity?.lifecycle?.currentState?.isAtLeast(Lifecycle.State.STARTED) == false) {
                            owner.end(next.handle)
                            leave(lost)
                        }
                        break
                    }
                    is HostServices.Failed -> if (!dialed.passing) {
                        Toast.makeText(
                            context,
                            dialed.said.ifEmpty {
                                context.getString(ConnectErrors.connectMessage(dialed.token, requestAccess = false))
                            },
                            Toast.LENGTH_LONG,
                        ).show()
                        break
                    }
                    HostServices.Cancelled -> break
                }
            }
            redialing = null
        }
        redialing = name to job
    }
    // A woken host that answered before it could stream: one dial after [waitMs], which keeps
    // dialing while the host refuses inside its window. Past it, the host's refusal shows. A
    // redialed session's wake keeps the chain's [budget].
    fun redialWaking(spec: DialSpec, name: String, waitMs: Long, budget: RedialBudget?) {
        val job = redialScope.launch {
            delay(waitMs)
            when (val dialed = redialOnce(spec, name)) {
                is HostServices.Connected -> {
                    budget?.streamed()
                    owner.open(dialed.session.copy(redialed = budget != null))
                }
                is HostServices.Failed -> Toast.makeText(
                    context,
                    dialed.said.ifEmpty {
                        context.getString(ConnectErrors.connectMessage(dialed.token, requestAccess = false))
                    },
                    Toast.LENGTH_LONG,
                ).show()
                HostServices.Cancelled -> {}
            }
            redialing = null
        }
        redialing = name to job
    }
    // Back in the app: dial [left] again, once. A launch whose game quit meanwhile opens its shelf
    // instead, since dialing would start that game anew.
    fun resume(left: ActiveSession) {
        val spec = left.redial ?: return
        val record = left.hostId?.let { redialServices.store.byId(it) }
        // Only a paired host can be asked what still runs.
        if (spec.launch != null && (record == null || record.invite != null)) return
        val name = record?.name ?: spec.host
        val job = redialScope.launch {
            val lands = record?.let { r ->
                RedialBudget().use { asks -> comeback(context, spec, r, asks::nextMs) }
            } ?: Comeback.STREAM
            redialing = null
            when (lands) {
                Comeback.STREAM ->
                    redial(spec, name, RedialBudget().also { redialBudget?.close(); redialBudget = it }, left)
                Comeback.GAME_GONE -> if (left.launchedFromLibrary && record != null) {
                    reopenLibrary = LibraryReturn(record.id, left.libraryPresetId)
                }
                Comeback.NO_ANSWER -> Toast.makeText(
                    context, context.getString(R.string.android_redial_gave_up, name), Toast.LENGTH_LONG,
                ).show()
            }
        }
        redialing = name to job
    }
    DisposableEffect(Unit) {
        val lifecycle = activity?.lifecycle ?: return@DisposableEffect onDispose {}
        val obs = LifecycleEventObserver { _, event ->
            val (left, at) = leftStream.takeIf { event == Lifecycle.Event.ON_RESUME }
                ?: return@LifecycleEventObserver
            leftStream = null
            if (SystemClock.elapsedRealtime() - at > COMEBACK_LIMIT_MS) return@LifecycleEventObserver
            // A link that brought the app forward says where to go.
            if (owner.session == null && redialing == null && activity.pendingDeepLink == null) resume(left)
        }
        lifecycle.addObserver(obs)
        onDispose { lifecycle.removeObserver(obs) }
    }
    redialing?.takeIf { redialUnlock == null }?.let { (name, job) ->
        ConnectModal(ConnectPhase.Connecting(name), onCancel = { job.cancel(); redialing = null }, onRetry = {})
    }
    redialUnlock?.let { UnlockPromptDialog(it) }
    if (session == null) JoinPrompts(joinFlow)

    AnimatedContent(
        targetState = session,
        transitionSpec = {
            fadeIn() togetherWith fadeOut()
        },
        label = "StreamTransition"
    ) { active ->
        when {
            active?.padOnly == true -> PadSessionScreen(active) { end ->
                if (skiaConsole) SkiaConsole.sessionEnded(endedLine(context, active.handle, end))
                owner.end(active.handle)
            }
            active != null -> StreamScreen(
                active,
                hinge,
                onControlsOnly = { controlsOnly = it },
                wakeRedial = {
                    val waking = redialServices.wakeRedial(active)
                    if (waking != null) {
                        if (skiaConsole) SkiaConsole.sessionEnded(null)
                        owner.end(active.handle)
                        val name = active.hostId?.let { redialServices.store.byId(it)?.name } ?: waking.first.host
                        redialWaking(waking.first, name, waking.second, redialBudget.takeIf { active.redialed })
                    }
                    waking != null
                },
                onLeft = { leave(active) },
            ) { end ->
                // A game launched from a library exiting is a normal finish, and the player is
                // almost certainly after the next title — so send them back to that library rather
                // than all the way out to host selection. The console shell's own screen state does
                // not survive the stream (StreamScreen replaces it in the composition, discarding
                // its `remember`s), so the intent is hoisted here and handed back on the way in.
                reopenLibrary =
                    if (end == SessionEndClass.GAME_EXITED && active.launchedFromLibrary) {
                        active.hostId?.let { LibraryReturn(it, active.libraryPresetId) }
                    } else {
                        null
                    }
                val redialSpec = active.redial.takeIf { end == SessionEndClass.LOST }
                // The console keeps its stack across the stream and wants to know how the session
                // ended — a clean end is no toast, an abnormal one says why (the desktop shell's
                // exact contract). A redial says it itself.
                if (skiaConsole) {
                    SkiaConsole.sessionEnded(endedLine(context, active.handle, end).takeIf { redialSpec == null })
                }
                owner.end(active.handle)
                if (redialSpec != null) {
                    val name = active.hostId?.let { redialServices.store.byId(it)?.name } ?: redialSpec.host
                    val budget = redialBudget.takeIf { active.redialed }
                        ?: RedialBudget().also { redialBudget?.close(); redialBudget = it }
                    redial(redialSpec, name, budget, active)
                }
            }
            // The console: the same Skia shell the Linux/Windows session binary shows, drawn by
            // native onto a SurfaceView (design/android-skia-console-port.md). `gamepadUi` already
            // folds in whether the native host is present on this build.
            gamepadUi -> SkiaConsoleShell(
                settings = settings,
                onSettingsChange = { settings = it; settingsStore.save(it) },
                onConnected = { padHeldByStream = true; owner.open(it) },
                deepLink = shellLink,
                onDeepLinkHandled = { activity?.pendingDeepLink = null },
                reopenLibrary = reopenLibrary,
                onReopenLibraryHandled = { reopenLibrary = null },
            )
            else -> TouchTabs(tab, onTab = { tab = it; touchAutoStream = false }) { targetTab ->
                when (targetTab) {
                    Tab.Connect -> ConnectScreen(
                        settings = settings,
                        onConnected = { owner.open(it) },
                        onSettingsChange = { settings = it; settingsStore.save(it) },
                        deepLink = shellLink,
                        onDeepLinkHandled = { activity?.pendingDeepLink = null },
                        onLinkTyped = { activity?.pendingDeepLink = it },
                        // A card's Browse library: the Library tab, on that card's shelf.
                        onOpenLibrary = { kh, pinId -> showShelf(kh.id, pinId) },
                        lnpGranted = lnpGranted,
                        onAskLocalNetwork = {
                            localNetLauncher.launch(Manifest.permission.ACCESS_LOCAL_NETWORK)
                        },
                    )
                    Tab.Library -> LibraryTab(
                        settings = settings,
                        shelfId = shelfId,
                        onShelf = { id ->
                            shelfId = id
                            LibraryLayout.rememberShelf(context, id)
                            touchAutoStream = false
                        },
                        autoStream = touchAutoStream,
                        lnpGranted = lnpGranted,
                        onLaunched = { touchAutoStream = false; owner.open(it) },
                        onShowHosts = { tab = Tab.Connect },
                    )
                    Tab.Settings -> SettingsScreen(
                        initial = settings,
                        onChange = { settings = it; settingsStore.save(it) },
                        onBack = { tab = Tab.Connect },
                    )
                }
            }
        }
    }
}

/**
 * How long the console outlives a hidden pad after a stream: the fade-out, a USB re-enumeration
 * and a BLE SC2 re-capture. A pad unplugged mid-stream keeps the console this much longer.
 */
private const val PAD_RETURN_MS = 3_000L

/**
 * The touch shell's adaptive nav around [content]: a bottom bar on phones; on tablets / large
 * windows a side NavigationRail with its items centred vertically (the common Android tablet
 * idiom, mirroring iPad's side navigation). A short landscape phone keeps the bottom bar (the
 * rail needs height too).
 *
 * Internal (not private): the screenshot harness draws its scenes inside it.
 */
@Composable
internal fun TouchTabs(tab: Tab, onTab: (Tab) -> Unit, content: @Composable (Tab) -> Unit) {
    // Tabs slide along the axis the nav sits on: horizontally with the bottom bar (phone),
    // vertically with the side rail (tablet), so the motion tracks the direction you moved.
    val tabContent: @Composable (vertical: Boolean) -> Unit = { vertical ->
        AnimatedContent(
            targetState = tab,
            transitionSpec = { tabTransition(vertical) },
            label = "TabTransition",
        ) { content(it) }
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        if (maxWidth >= 600.dp && maxHeight >= 480.dp) {
            Row(Modifier.fillMaxSize()) {
                NavigationRail(Modifier.fillMaxHeight()) {
                    Spacer(Modifier.weight(1f)) // centre the rail items vertically
                    Tab.entries.forEach { t ->
                        NavigationRailItem(
                            selected = tab == t,
                            onClick = { onTab(t) },
                            icon = { Icon(t.icon, contentDescription = stringResource(t.label)) },
                            label = { Text(stringResource(t.label)) },
                        )
                    }
                    Spacer(Modifier.weight(1f))
                }
                // The rail handles its own insets; the content pane insets itself, since the
                // screens don't. Cutout included: a tablet in landscape puts its punch on
                // exactly this pane's leading edge.
                Box(Modifier.weight(1f).fillMaxHeight().safeArea()) { tabContent(true) }
            }
        } else {
            Scaffold(
                bottomBar = {
                    NavigationBar {
                        Tab.entries.forEach { t ->
                            NavigationBarItem(
                                selected = tab == t,
                                onClick = { onTab(t) },
                                icon = { Icon(t.icon, contentDescription = stringResource(t.label)) },
                                label = { Text(stringResource(t.label)) },
                            )
                        }
                    }
                },
            ) { innerPadding ->
                Box(Modifier.fillMaxSize().padding(innerPadding)) { tabContent(false) }
            }
        }
    }
}

/** Slide forward along the nav's axis, back the other way; fade either way. */
private fun AnimatedContentTransitionScope<Tab>.tabTransition(vertical: Boolean): ContentTransform {
    val forward = targetState.ordinal > initialState.ordinal
    return when {
        vertical && forward ->
            slideInVertically { it } + fadeIn() togetherWith slideOutVertically { -it } + fadeOut()
        vertical ->
            slideInVertically { -it } + fadeIn() togetherWith slideOutVertically { it } + fadeOut()
        forward ->
            slideInHorizontally { it } + fadeIn() togetherWith slideOutHorizontally { -it } + fadeOut()
        else ->
            slideInHorizontally { -it } + fadeIn() togetherWith slideOutHorizontally { it } + fadeOut()
    }
}
