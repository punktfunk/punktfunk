package io.unom.punktfunk.screenshots

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import io.unom.punktfunk.ConnectGrid
import io.unom.punktfunk.DesktopTile
import io.unom.punktfunk.HostActions
import io.unom.punktfunk.HostDetailScreen
import io.unom.punktfunk.HostPageActs
import io.unom.punktfunk.LibState
import io.unom.punktfunk.Shelf
import io.unom.punktfunk.ShelfChips
import io.unom.punktfunk.StreamPreset
import io.unom.punktfunk.TitleDetailSheet
import io.unom.punktfunk.TouchLibrary
import io.unom.punktfunk.TouchTabs
import io.unom.punktfunk.components.HostLine
import io.unom.punktfunk.kit.discovery.DiscoveredHost
import io.unom.punktfunk.kit.library.GameStats
import io.unom.punktfunk.kit.library.RunningGame
import io.unom.punktfunk.kit.library.byTitle
import io.unom.punktfunk.kit.security.ClientIdentity
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.models.Tab

// The touch shell's screens over mock data: the real composables, since each takes what it draws
// and hands back what was pressed.

private const val FP_LIVING = "a4b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9e4f5"
private const val FP_OFFICE = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0"

private val GAME = StreamPreset("p-game", "Game", accent = "#FF8A4C")
private val WORK = StreamPreset("p-work", "Work", accent = "#4CC2FF")
private val STARFALL_UP = RunningGame("steam:starfall", "Starfall Vale", "running", endable = true)

private val LIVING = KnownHost(
    "192.168.1.42", 9777, "Living Room PC", FP_LIVING, paired = true,
    mac = listOf("aa:bb:cc:dd:ee:ff"), os = "linux/fedora/bazzite", id = "living",
    presetId = GAME.id, pinnedPresetIds = listOf(WORK.id),
)
private val OFFICE = KnownHost(
    "192.168.1.50", 9777, "Office", FP_OFFICE, paired = true,
    mac = listOf("11:22:33:44:55:66"), os = "windows", id = "office",
)
private val LAPTOP = KnownHost("192.168.1.77", 9777, "Laptop", "", paired = false, os = "apple", id = "laptop")

private val DISCOVERED = listOf(
    DiscoveredHost("studio", "studio-deck", "192.168.1.61", 9777, pairingRequired = true, os = "linux/steamos"),
    DiscoveredHost("htpc", "HTPC", "192.168.1.70", 9777, os = "linux/ubuntu"),
)

/** [content] as the touch shell shows a tab: over the tab bar, or beside the rail on a tablet. */
@Composable
private fun InTabs(tab: Tab, content: @Composable () -> Unit) {
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        TouchTabs(tab, onTab = {}) { content() }
    }
}

/** The Hosts tab: a host with a game up and a bound preset, its pinned card, a host a connect wakes. */
@Composable
internal fun HostsScene() {
    InTabs(Tab.Connect) {
        ConnectGrid(
            savedHosts = listOf(LIVING, OFFICE, LAPTOP),
            discovered = DISCOVERED,
            discoveredUnsaved = DISCOVERED,
            reachable = setOf(LIVING.id, LAPTOP.id),
            presets = listOf(GAME, WORK),
            pinsFor = { kh -> listOf(WORK).filter { it.id in kh.pinnedPresetIds } },
            connecting = false,
            notice = null,
            status = null,
            lnpGranted = true,
            onAskLocalNetwork = {},
            onConnect = { _, _ -> },
            onConnectDiscovered = {},
            onDetails = {},
            onUseAsController = {},
            onWake = {},
            onSwitchProfile = {},
            screens = emptyMap(),
            running = mapOf(FP_LIVING to listOf(STARFALL_UP)),
            onResume = { _, _, _ -> },
            onCopyLink = { _, _ -> },
            onTogglePin = { _, _ -> },
            onBrowseLibrary = { _, _ -> },
            defaultHostId = LIVING.id,
            autoWake = true,
            onRescan = {},
            onAddHost = {},
        )
    }
}

/** The host page of a paired host that answers, with presets and the power acts it grants. */
@Composable
internal fun HostPageScene() {
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        HostDetailScreen(
            host = LIVING,
            os = LIVING.os,
            status = HostLine.Playing("Starfall Vale"),
            notice = null,
            failure = null,
            isDefault = true,
            presets = listOf(GAME, WORK),
            power = listOf(
                HostActions.Action("power.sleep", "Sleep", danger = false, available = true, unavailableReason = ""),
                HostActions.Action("power.reboot", "Restart", danger = true, available = true, unavailableReason = ""),
            ),
            screens = null,
            busy = false,
            acts = HostPageActs(
                back = {}, connect = {}, browse = {}, switchProfile = null, bind = {}, togglePin = {},
                pickScreen = {}, edit = {}, giveAddress = {}, useAddress = {}, removeAddress = {},
                setClipboard = {}, setKeepAddress = {}, speedTest = {},
                copyLink = {}, pair = {}, unpair = {}, setDefault = {}, wake = null, power = {},
                sendLogs = {}, remove = {},
            ),
        )
    }
}

/** Minutes since each of the shelf's first seven titles was played, and hours played. */
private val PLAYED =
    listOf(180 to 41, 20 to 14, 22 * 60 to 18, 50 * 60 to 31, 75 * 60 to 63, 120 * 60 to 9, 170 * 60 to 6) +
        listOf(220 * 60 to 22, 290 * 60 to 4, 340 * 60 to 12)

/** The mock shelf with what the host records about playing it: ten played, one of them up. */
private fun playedGames() = shotGames().mapIndexed { i, game ->
    val hour = 3_600_000L
    val (ago, hours) = PLAYED.getOrNull(i) ?: return@mapIndexed game
    game.copy(stats = GameStats(System.currentTimeMillis() - ago * 60_000L, hours * hour, hour, 12))
}

/**
 * The Library tab on the Living Room PC's shelf, every section with something to show. [up] adds
 * the row of the title the host has up, which stands alone in its row.
 */
@Composable
internal fun TouchLibraryScene(up: Boolean = false) {
    val context = LocalContext.current
    val loader = remember { shotLibraryLoader(context) }
    val games = remember { playedGames() }
    val shelves = listOf(Shelf(LIVING), Shelf(LIVING, WORK), Shelf(OFFICE))
    InTabs(Tab.Library) {
        TouchLibrary(
            state = LibState.Ready(
                games, loader, ClientIdentity("", ""),
                running = listOfNotNull(STARFALL_UP.takeIf { up }).byTitle(),
            ),
            launching = false,
            onReload = {},
            onLaunch = { _, _ -> },
            onLink = { _, _ -> },
            favorites = setOf(
                "heroic:neon", "steam:tide", "steam:velvet", "gog:lamplighter", "steam:ferry", "heroic:salt",
                "steam:tin", "steam:orchard", "custom:moss", "steam:rivers",
            ),
            desktops = listOf(DesktopTile(LIVING, online = true), DesktopTile(OFFICE)),
            header = { ShelfChips(shelves, LIVING.id) {} },
        )
    }
}

/** A played favorite's details. */
@Composable
internal fun TitleDetailScene() {
    val context = LocalContext.current
    val loader = remember { shotLibraryLoader(context) }
    val game = remember {
        playedGames().first { it.id == "steam:starfall" }
            .copy(developer = "Hollowpine", releaseYear = 2024, genres = listOf("Adventure", "Exploration"))
    }
    TouchLibraryScene(up = true)
    TitleDetailSheet(
        game = game, loader = loader, resumable = true, favorite = true,
        onPlay = {}, onFavorite = {}, onLink = {}, onEndGame = null, onDismiss = {},
    )
}
