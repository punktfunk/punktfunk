package io.unom.punktfunk

import android.app.Presentation
import android.content.Context
import android.hardware.display.DisplayManager
import android.os.Build
import android.util.Log
import android.view.Display
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.Window
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import io.unom.punktfunk.kit.NativeBridge
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.setViewTreeLifecycleOwner
import androidx.lifecycle.setViewTreeViewModelStoreOwner
import androidx.savedstate.setViewTreeSavedStateRegistryOwner
import java.util.Locale
import kotlin.math.hypot
import kotlin.math.roundToInt

/*
 * Shape (b) of design/android-dual-screen.md: the second screen is its own `Display`, and the
 * companion panel goes there as a `Presentation` while the stream keeps the activity's display.
 */

/**
 * A screen you hold, not one you watch. A larger display never shows the controls: it takes the
 * picture, or Android mirrors this screen onto it ([watched]).
 */
private const val COMPANION_MAX_INCHES = 7f

/** The panel's physical diagonal, or infinity when the display reports no density to measure by. */
private fun Display.diagonalInches(context: Context): Float {
    val m = context.createDisplayContext(this).resources.displayMetrics
    if (m.xdpi <= 0f || m.ydpi <= 0f) return Float.POSITIVE_INFINITY
    return hypot(m.widthPixels / m.xdpi, m.heightPixels / m.ydpi)
}

/** No physical size behind the metrics: no dpi at all, or exactly Android's 160 dpi default. */
private fun Display.sizeless(context: Context): Boolean {
    val m = context.createDisplayContext(this).resources.displayMetrics
    return m.xdpi <= 0f || m.ydpi <= 0f || (m.densityDpi == 160 && m.xdpi == 160f && m.ydpi == 160f)
}

/**
 * The size rule (design §7): a measured diagonal of at most 7″ — or no measure at all while this
 * device's own display is a handheld's, since a USB-C DisplayPort panel whose EDID carries no
 * size gets the default density and reads as a 14″ monitor.
 */
internal fun companionFits(diagonalInches: Float, sizeless: Boolean, handheld: Boolean): Boolean =
    diagonalInches <= COMPANION_MAX_INCHES || (sizeless && handheld)

/**
 * The second screen of a pair: a public display, other than the default and [context]'s own, that
 * [companionFits], else one that is [watched].
 */
internal fun companionDisplay(context: Context, dm: DisplayManager): Display? {
    val ownDisplay = ContextCompat.getDisplayOrDefault(context)
    val others = dm.displays.filter { d ->
        d.displayId != Display.DEFAULT_DISPLAY && d.displayId != ownDisplay.displayId &&
            d.flags and Display.FLAG_PRIVATE == 0
    }
    return others.firstOrNull { held(context, it) } ?: others.firstOrNull { watched(context, it) }
}

/** [display] passes the size rule, seen from [context]'s own display. */
private fun held(context: Context, display: Display): Boolean {
    val handheld = ContextCompat.getDisplayOrDefault(context).diagonalInches(context) <= COMPANION_MAX_INCHES
    return companionFits(display.diagonalInches(context), display.sizeless(context), handheld)
}

/**
 * A screen you watch while this device is the controls: display glasses, a monitor, a cast
 * target. Android offers it for presentations and it is too large to hold. The picture reaches it
 * through the presenter's second layer, which needs API 29 and is never on ChromeOS. Never on a TV
 * box, whose own screen is the TV.
 */
internal fun watched(context: Context, display: Display): Boolean =
    display.flags and Display.FLAG_PRESENTATION != 0 && !held(context, display) &&
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && !isTvDevice(context) &&
        !context.packageManager.hasSystemFeature("org.chromium.arc")

/** The layout kept for [display] among those its kind of pair offers, else that pair's default. */
internal fun displayLayout(context: Context, display: Display): ScreenLayout {
    val offered = if (watched(context, display)) ScreenLayout.forWatched else ScreenLayout.forHeld
    return CompanionMemory.layout(context, display.name).takeIf { it in offered } ?: offered.first()
}

/** The screen the picture goes to: the second screen whose layout puts it there, else [own]. */
internal fun pictureDisplay(context: Context, own: Display): Display {
    val dm = context.getSystemService(DisplayManager::class.java) ?: return own
    return companionDisplay(context, dm)?.takeIf { displayLayout(context, it).pictureOnSecond } ?: own
}

/** True while the pair's kept layout spans the picture across a second display and this one. */
internal fun pictureSpanned(context: Context): Boolean {
    val dm = context.getSystemService(DisplayManager::class.java) ?: return false
    return companionDisplay(context, dm)?.let { displayLayout(context, it) == ScreenLayout.SPANNED } == true
}

/** True when a stream that starts now puts its picture on a screen you watch. */
internal fun pictureOnWatched(context: Context): Boolean {
    val dm = context.getSystemService(DisplayManager::class.java) ?: return false
    return companionDisplay(context, dm)?.let { displayLayout(context, it) == ScreenLayout.ON_WATCHED } == true
}

/**
 * The second picture window (design §4): a `SurfaceView` the presenter's second layer composites
 * into — the picture on a second display, or its lower half there or below a hinge. Attached
 * and detached as the surface comes and goes; the decoder never restarts for it.
 */
@Composable
internal fun PictureSurface(handle: Long, modifier: Modifier = Modifier) {
    AndroidView(
        modifier = modifier,
        factory = { ctx ->
            SurfaceView(ctx).apply {
                holder.addCallback(object : SurfaceHolder.Callback {
                    override fun surfaceCreated(holder: SurfaceHolder) {
                        NativeBridge.nativePictureWindow(handle, holder.surface, this@apply.width, this@apply.height)
                    }

                    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
                        NativeBridge.nativePictureSurfaceSize(handle, this@apply.width, this@apply.height)
                    }

                    override fun surfaceDestroyed(holder: SurfaceHolder) {
                        NativeBridge.nativePictureWindow(handle, null, 0, 0)
                    }
                })
            }
        },
    )
}

/**
 * Every display as one `pf.display` line for the bundle: what a dual-screen device reports, and
 * the refresh rates its mode table offers at the current resolution, exactly: 59.94 is not 60.
 * `sink=` names the TV or receiver at the other end of the cable (maker's PNP ID, name, year).
 */
internal fun describeDisplays(context: Context, dm: DisplayManager): String {
    val presentation = dm.getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION).map { it.displayId }
    return dm.displays.joinToString(" | ") { d ->
        val m = context.createDisplayContext(d).resources.displayMetrics
        val hz = d.sameResolutionModes().map { it.refreshRate }.distinct().sorted()
            .joinToString("/") { String.format(Locale.ROOT, "%.3f", it) }
        "id=${d.displayId} \"${d.name}\" ${m.widthPixels}x${m.heightPixels} dpi=${m.densityDpi} " +
            "xdpi=${m.xdpi.roundToInt()} in=${String.format(Locale.ROOT, "%.1f", d.diagonalInches(context))} " +
            "sizeless=${d.sizeless(context)} flags=0x${Integer.toHexString(d.flags)} " +
            "presentation=${d.displayId in presentation} hz=$hz${d.sinkName()}"
    }
}

/** ` sink=…` from the display's EDID; empty below API 31 and where the display reports none. */
private fun Display.sinkName(): String {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return ""
    val sink = deviceProductInfo ?: return ""
    val year = sink.modelYear.takeIf { it > 0 } ?: sink.manufactureYear
    return " sink=${sink.manufacturerPnpId} \"${sink.name}\" $year"
}

/** The companion display while one is attached; follows displays arriving and leaving. */
@Composable
internal fun rememberCompanionDisplay(): Display? {
    val context = LocalContext.current
    val dm = remember(context) { context.getSystemService(DisplayManager::class.java) } ?: return null
    var display by remember(dm) { mutableStateOf(companionDisplay(context, dm)) }
    DisposableEffect(dm) {
        val listener = object : DisplayManager.DisplayListener {
            override fun onDisplayAdded(displayId: Int) { display = companionDisplay(context, dm) }
            override fun onDisplayRemoved(displayId: Int) { display = companionDisplay(context, dm) }
            override fun onDisplayChanged(displayId: Int) {}
        }
        dm.registerDisplayListener(listener, null)
        onDispose { dm.unregisterDisplayListener(listener) }
    }
    return display
}

/**
 * [content] on [display], as a `Presentation` shown while the activity is started. Its window is
 * not focusable: a tap on a focusable window moves key focus to that display, and the handheld's
 * own buttons would stop reaching the stream. A [pictureHz] means the window holds the picture:
 * it stays lit while [lit], pins the panel to the stream's refresh and takes input unbuffered, as
 * [StreamWindow] does for the activity's window. [onRefused] runs when [display] takes no window,
 * as one unplugged a moment ago does.
 */
@Composable
internal fun CompanionOnDisplay(
    display: Display,
    pictureHz: Int? = null,
    lit: Boolean = true,
    onRefused: () -> Unit = {},
    content: @Composable () -> Unit,
) {
    val activity = LocalContext.current as? ComponentActivity ?: return
    val latest by rememberUpdatedState(content)
    val refused by rememberUpdatedState(onRefused)
    // The picture's window, while one is up. Any window with the flag keeps the whole device
    // awake, so this one follows the stream's own window ([StreamWindow.holdAwake]).
    var picture by remember { mutableStateOf<Pair<Window, View>?>(null) }
    LaunchedEffect(picture, lit) {
        picture?.let { (w, _) ->
            if (lit) {
                w.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            } else {
                w.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            }
        }
    }
    // A mode switch moves the window that is up to the new rate. Another window would blink.
    LaunchedEffect(picture, pictureHz) {
        picture?.let { (w, view) -> holdPicture(w, view, display, pictureHz ?: 0) }
    }
    // A Presentation cancels itself when its display's metrics change; the next one takes the new ones.
    var generation by remember { mutableIntStateOf(0) }
    DisposableEffect(activity, display.displayId, generation, pictureHz != null) {
        val p = object : Presentation(activity, display) {
            override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
                if (pictureHz != null) window?.decorView?.unbufferGesture(ev)
                return super.dispatchTouchEvent(ev)
            }
        }
        p.window?.addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE)
        // Its own window, so the app theme the activity's composition sits under is set again here.
        val view = ComposeView(p.context).apply {
            setViewTreeLifecycleOwner(activity)
            setViewTreeViewModelStoreOwner(activity)
            setViewTreeSavedStateRegistryOwner(activity)
            setContent { PunktfunkTheme { latest() } }
        }
        if (pictureHz != null) p.window?.let {
            holdPicture(it, view, display, pictureHz)
            picture = it to view
        }
        p.setContentView(view)
        var disposed = false
        p.setOnDismissListener { if (!disposed) generation++ }
        // Added while started, the observer sees ON_START at once: that is the first show.
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_START -> runCatching { p.show() }.onFailure {
                    Log.w("pf.display", "second display ${display.displayId} refused the window", it)
                    refused()
                }
                Lifecycle.Event.ON_STOP -> p.hide()
                else -> {}
            }
        }
        activity.lifecycle.addObserver(observer)
        onDispose {
            disposed = true
            picture = null
            activity.lifecycle.removeObserver(observer)
            p.dismiss()
        }
    }
}

/**
 * The picture's window: pinned to a [hz] stream's mode, input off the vsync batch. Dies with it.
 * `0` pins nothing: the lower half of a spanned picture keeps the panel's own rate. Whether it
 * stays lit is [CompanionOnDisplay]'s `lit`.
 */
private fun holdPicture(window: Window, view: View, display: Display, hz: Int) {
    if (hz > 0) display.streamModeFor(hz.toFloat())?.let { m ->
        window.attributes = window.attributes.apply { preferredDisplayModeId = m.modeId }
    }
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) view.requestUnbufferedDispatch(STREAM_UNBUFFERED_SOURCES)
    if (Build.VERSION.SDK_INT >= 35 && hz > 0) view.requestedFrameRate = hz.toFloat()
}
