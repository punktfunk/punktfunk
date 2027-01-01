---
title: Your game library
description: Fill the host's game library from your launchers, start a game from any device, install games that aren't on the host yet, and set how a game streams.
---

Fill the host's game library once, then start its games from any app, Moonlight or a link.

## Add your launchers

A fresh host has no games. Each launcher has a [plugin](/docs/plugins) that lists its games:

1. Open the web console's **Library** page and its **Sources** tab.
2. In **Game sources**, under **Add a source**, click each launcher you use. **Detected** marks the
   ones found on this host.

A plugin reads its launcher's own files on the host and needs no account or API key.
[Plugins](/docs/plugins) lists them all. If a source reads **… can't read N of its folders**, click
that line and **Allow** the folders. If one reads **Stopped**, see
[Plugins → Troubleshooting](/docs/plugins#troubleshooting).

## Launching a game

[Pair](/docs/pairing) the device with the host first. Then open the library:

| From | How |
|---|---|
| Linux, Windows | **Library** in the window, or a host card's menu → **Browse library** |
| Mac | **Library** in the window's sidebar |
| iPhone, iPad, Apple TV, Android (touch) | The **Library** tab |
| Controller interface (TV, [Steam Deck](/docs/steam-deck), an app with a controller) | **Home**, or the **Games** tab for every game |
| Moonlight | Turn on GameStream ([Moonlight](/docs/moonlight)). Games appear in Moonlight's app list beside **Desktop**; an entry with no launch command is left out. |
| A link | `punktfunk://connect/couch-pc?launch=steam:570`. See [Punktfunk links](/docs/punktfunk-links). |
| Command line | `punktfunk library couch-pc` lists the games and their ids, such as `steam:570`; `punktfunk launch couch-pc --game steam:570` streams one. See [the `punktfunk` CLI](/docs/clients#scripting-the-punktfunk-cli). |

The **Desktop** tile streams the host and starts nothing. A game you started from this device and
left running stands at the top, in a **Running** row: pick it to go back into the game. The host
card's menu offers the same as **Resume**, followed by the game's name. When the app runs on the
same PC as the host, a game opens right there: see
[Play on this device](/docs/play-on-this-device).

### A Steam game closes Steam on the desktop

On a Linux host with gamescope, a game from the library opens on a screen of its own. Steam runs
only once per account, so a Steam game started this way closes the Steam on the host's desktop,
**together with a game or download that runs there**. If that Steam starts with your desktop, the
host opens it again afterwards. A PC in Steam's Game Mode keeps its Steam.

To keep the desktop's Steam open, set
[**Dedicated game sessions**](/docs/virtual-displays#dedicated-game-sessions) to **Auto**, or open
the **Desktop** tile and start the game there.

## Find a game

- **Favorites:** choose **Add to favorites** in a game's menu. Your favorites get a section of their
  own in that host's library, on this device.
- **Sort and group** orders the games by name, **Recent** or **Most played**, and splits them into
  groups by **Platform** or **Store**.
- **Customize** picks which sections the library shows, such as **Recently played** and
  **Launchers**, and in what order.

In the controller interface, **Games** has a search field at the top and a button for each filter:
**All**, **Favorites**, **Collections** and each store. **Sort**, **View** and **Age rating** stand
beside them. **Home rows** in the settings picks what **Home** shows. **X** on a game opens its page,
and **Y** its options.

## Games that aren't on the host yet

Some sources list games they still have to download. ROM Manager does this for the games on a
[RomM](https://romm.app) server. Such a tile shows the download size or **Not installed**. To see
only those games in the web console, change **All games** to **Not installed**.

Start the game on any device, and the host downloads it first and then starts it. You can leave
meanwhile: the download goes on. To download without playing, or to stop a download:

| You want to | In the web console, on the game's page | In the app, in the game's menu |
|---|---|---|
| Download it | **Install** | **Install** |
| Stop for now and keep what is there | **Pause**, then **Resume** | **Pause download**, then **Resume download** |
| Stop and delete what is there | **Cancel download** | — |
| Free the space of a downloaded game | **Remove download** | **Remove download** |

Removing a game leaves its saves on the host, and you can install it again. The game's page shows
the size, and the free space in the folder it goes to. **Downloads** at the top of the **Library**
page lists every download with its speed and the time left.

- A device needs **Launch games** to start a download, and **Manage host** to pause or remove one
  ([Access levels](/docs/access-levels#individual-grants)).
- If the app says that a game stopped downloading, start the game again.
- Hydra's games appear here while Hydra downloads them. Pause, cancel and remove those in Hydra.

## Ending a game

**End game** closes a game on the host, while it streams or after the stream has ended:

| Where | How |
|---|---|
| While streaming | **End game** in the [quick actions](/docs/shortcuts#the-quick-action-dial). The stream ends with it. |
| A library | Hold or right-click the running game → **End game** |
| Controller interface | The game's options → **End game** |
| Steam Deck | **End game** under **Streaming** in the Decky panel, for a stream started from a game's page |
| Web console | **Home** → **End now**, for a game marked **Nobody streaming** |
| Command line | `punktfunk end-game couch-pc --game steam:570` |

The host asks the game to quit, as its window's close button would, and forces it after 10 seconds.
On a Linux host with gamescope, a game the host [can't recognize](#adding-a-game-by-hand) closes at
once instead, together with the screen that was started for it.
Unsaved progress is lost, so every app asks first. A device can end only a game it started itself,
not one from another device or one you started at the host. Whether a game closes when you
disconnect is a setting: see [When a game ends](/docs/when-a-game-ends).

## Stream settings for a game

To stream one game at 4K and the rest at 1080p, choose where the setting should count:

- **On this device only:** use **Always stream with** in the app. See
  [Presets](/docs/presets-and-links#using-a-preset).
- **On every device:** open the game in the web console's **Library**, then **Launch** → **Stream**.

If both are set, the host's values win. On the host you can set **Resolution**, **Refresh rate**,
**HDR** and **Controller**. Each says **Device decides** until you change it.

- The host never asks more of a device than it can show. A game set to **4K** plays in 1440p on a
  1440p screen, unless **Also on smaller screens** is ticked. HDR **On** reaches only an HDR screen.
- The width follows the screen's shape: a 16:10 laptop under **1080p** streams 1728×1080.
- **Custom…** takes any height from 360 to 4320 lines, and any refresh rate from 24 to 240 Hz.

The settings count when a device connects to start that game. A game you start inside a running
stream keeps that stream's settings. Moonlight takes only a lower resolution or refresh rate, HDR
**Off** and the **Controller**, and so does a Punktfunk app that is too old to know these settings.

### Shared overrides

A named set of these settings, such as *1080p60 DualSense*, that several games use:

- **Make or delete one** in **Shared overrides** on the **Library** page.
- **Several games:** **Select games** on **Library**, tick them, then **Use shared override…**.
- **A whole launcher:** open the source's **Settings** in **Game sources**. A game's own setting wins
  over it, until you set the game's **Use** to **Same as** that launcher.

## Adding a game by hand

For anything no plugin knows, such as an emulator, a DRM-free game or a tool:

1. On **Library**, click **Add custom game** and enter a **Name**.
2. On **Launch**, enter a **Launch command**: what the host runs to start it.
3. Also on **Launch**, fill in **Executable path**, **Install folder** or **Process name**. One is
   enough. Without it the host can't see the game exit, close it for you or count its play time.
4. Click **Add**. A command needs your **Console password**.

Everything but the name is optional. To change an entry later, click its poster. A game from a
plugin is read-only there: change it in its launcher.

- **This entry opens a launcher** moves it to the **Launchers** row.
- **Who hears this game** matters when devices [share a screen](/docs/play-together).
- **Cover art**, on **Media**, is a web address or the path of an image file on the host, up to
  16 MiB. A path must be inside a folder that `PUNKTFUNK_LIBRARY_ART_ROOTS` allows
  ([Configuration](/docs/configuration)).
- **Commands before and after a game** go in `library.json` in the host's config folder
  (`~/.config/punktfunk/`, on Windows `%ProgramData%\punktfunk\`), which holds these entries: see
  [Per-app prep/undo](/docs/automation#per-app-prepundo).

### Filling missing art and details

Four plugins give every game covers and details, whichever launcher listed it: **SteamGridDB**
(covers and logos, needs a free API key), **Libretro** (box art and details for ROMs), **IGDB**
(covers, details and age ratings, needs a free Twitch app) and **GameDB** (covers and details, no
key). Add them under **Library** → **Sources** → **Art & Metadata**.

- Each fills only what a game is missing, and the first in the list wins. **Use for every game** lets
  its art replace a game's own covers too.
- They also fill the games that only another profile's desktop has.
- **Wrong picture?** Open the game → **Media** and pick another. If the plugin took the game for a
  different one, use **Wrong game?** under **Game match**. Your picks stay.

## Hide games

- **A whole launcher:** untick it in **Game sources**. Its games disappear from every app and
  Moonlight, and nothing is deleted.
- **One game:** **Hide from your devices** on its poster. The web console shows it as **Hidden**.
- **For one person only:** see [Each profile's library](/docs/profile-library).
- **Games the Steam Deck plugin adds to Steam** ([Games in Steam](/docs/steam-deck#games-in-steam))
  are hidden by themselves, so each game shows once.

## Age ratings

A game can carry its PEGI, ESRB and USK rating. As soon as one game has a rating, every library gets
an **Age rating** filter: **Up to PEGI 12** shows the games rated up to that, and leaves out games
with no rating. The filter resets when you leave. To limit what a child's profile can open, see
[Limit a profile by age rating](/docs/profile-library#limit-a-profile-by-age-rating).

| Plugin | Which games get a rating |
|---|---|
| **Steam**, **GOG**, **Xbox**, **Amazon Games** | The ones the store has a rating for |
| **Heroic**, **Lutris** | Titles from GOG and Amazon, and a few from Epic |
| **Playnite** | The ones rated in Playnite. Needs its Punktfunk Sync extension 0.8.0 or newer |
| **Hydra** | Steam games whose page you opened in Hydra |
| **ROM Manager** | Titles from a RomM server that has ratings |
| **IGDB**, **Libretro** | Games from any plugin that they know, ROMs for Libretro |

The other launchers give no rating, so add IGDB for an Epic or Battle.net library. On a game you
added by hand, pick the rating on **Information**.

## Play stats

The host counts each start from Punktfunk, and the time a game runs while a device streams it or
someone [plays at the desk](/docs/play-on-this-device). Launcher tiles get no play time. Each
[profile](/docs/profiles) also keeps its own numbers. A game's total adds up every profile's, those
with their own desktop too. A game at the desk counts for the owner, and a Moonlight stream for no
profile.
