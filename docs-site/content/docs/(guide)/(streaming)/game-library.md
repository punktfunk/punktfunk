---
title: Your game library
description: Fill the host's game library from your launchers, add a game by hand, set how a game streams, and launch a title from a client, Moonlight, a link or the command line.
---

Fill the host's game library once, and every client, Moonlight and the web console can launch
from it.

## Add your launchers

The library fills from [plugins](/docs/plugins), one per launcher. A fresh host has no games until
you add one:

1. Open the web console's **Library** page.
2. On its **Sources** tab, in **Game sources**, under **Add a source**, click each launcher you
   use. **Detected** marks the ones found on this host.

Each plugin reads its launcher's own files on the host, with no account or API key.
[Plugins](/docs/plugins) lists them all and what each one covers.

Every title gets a stable id, such as `steam:570`. To see what the host found without a client, run
`punktfunk-host library` on the host; it prints the library as JSON.

If a source reads **… can't read N of its folders**, click that line and **Allow** the folders.
A source marked **Stopped** has a plugin that isn't running: see
[Plugins → Troubleshooting](/docs/plugins#troubleshooting).

## Hide games

- **A whole source:** click its button in **Game sources**. Its titles disappear from every client
  and Moonlight and can't be launched; nothing is deleted. Click again to bring them back.
- **One title:** **Hide from your devices** on its poster. The console keeps it, marked **Hidden**,
  so you can **Show on your devices again**.
- **Games added to Steam:** when the Decky plugin adds a game to Steam
  ([Games in Steam](/docs/steam-deck#games-in-steam)), the library hides that Steam entry, so each
  game shows once, under its own source.
- **For good:** uninstall the source's plugin.

## A game's page

Click a poster to open its page: **Information**, **Media** and **Launch**, plus a tab for each
plugin that keeps something per game. A title a plugin syncs is read-only there, and the page
names the source that keeps its details: change it in the launcher and the plugin syncs it again.

## Adding a game by hand

For anything no plugin knows, such as an emulator, a DRM-free build or a tool:

1. On **Library**, click **Add custom game**.
2. On **Information**, enter a **Name**.
3. Optionally, on **Launch**, enter a **Launch command**: what the host runs for this title. Without
   one, the entry is a poster with nothing to launch.
4. Click **Add**. The page stays open on the new entry.

Saving a command, or an entry with prep commands, asks for your **Console password**. To change
the entry later, open its page and **Save**; **Delete** is there too. Everything but the name is
optional:

| Tab | Field | What it does |
|---|---|---|
| **Information** | Platform, description, developer, publisher, release year, players, region, genres, tags | Free text. A poster shows the platform unless it is `PC`. |
| **Information** | **Age rating** | A PEGI, ESRB or USK rating, picked from the board's list. |
| **Media** | **Portrait**, **Hero**, **Header**, **Logo** | The title's art, previewed as you type. See [Cover art](#cover-art). |
| **Media** | **Brand mark** | Drawn on a launcher tile that has no cover art. |
| **Launch** | **This entry opens a launcher** | Puts it in the **Launchers** row above your games. |
| **Launch** | **Executable path**, **Install folder** or **Process name** | How the host recognizes the running game. Without one it can't see the game exit, end it on disconnect or count play time. |
| **Launch** | **Who hears this game** | On a [shared display](/docs/virtual-displays): **Everyone**, **Only the device that owns the display**, **Only devices that joined the display** or **Only the device that launched the game**. |

Hand-added entries live in `library.json` in the host config directory (`~/.config/punktfunk/`
on Linux and macOS, `%ProgramData%\punktfunk\` on Windows), readable by the host user only.
Steps that run before a title and undo after it go in that file: see
[Per-app prep/undo](/docs/automation#per-app-prepundo).

### Cover art

Enter an `http://` or `https://` URL, or the path of an image file on the host. A URL previews
right away; a path previews after you save.

- **A URL:** the host downloads it the first time a client asks, keeps it, and serves it to every
  client from then on. A redirect, a file over 16 MiB or a file that isn't an image goes to
  the client as a plain URL instead.
- **A path:** it must be inside a folder the host may read art from. `PUNKTFUNK_LIBRARY_ART_ROOTS`
  in [Configuration](/docs/configuration) sets those folders. Network (UNC) paths are refused.

`punktfunk-host library art --clear` empties the host's cover store. Plugin titles bring their own
art; a source below fills what they lack.

### Filling missing art and details

Install an Art & Metadata source to give every game covers and details, whichever source listed
it:
**SteamGridDB** (covers, heroes, logos; needs a free API key), **Libretro** (box art and details
for ROMs), **IGDB** (descriptions, credits, genres and covers; needs a free Twitch app) and
**GameDB** (covers and details, no key). They appear under **Library** → **Sources** → **Art &
Metadata**. Which hosts each runs on is in [Plugins](/docs/plugins).

- A source fills only what a game is missing. The first source in the list wins; reorder with the
  arrows.
- **Use for every game** lets that source's art replace a game's own covers too. Details still
  only fill gaps.
- On a game's page, **Media** says where each image came from. Select a slot to see every
  source's images for it and pick one, or paste your own URL. **Reset** goes back to the
  automatic image.
- **Game match** on that tab names the game each source took the title for. **Wrong game?**
  searches the source for another, and every slot then offers that game's images.
- **Information** marks a field a source filled. On your own entries it shows as a hint until you
  type your own.

Your picks survive the plugin's next sync. Turning a source off or removing it takes its art and
details away again.

## Age ratings

A game can carry the ratings PEGI, ESRB and USK gave it. A game's details show them. On your own
entries you pick them yourself; for the rest they come from these plugins, once each is up to date:

| Plugin | Which games get a rating |
|---|---|
| **Steam**, **GOG**, **Xbox**, **Amazon Games** | The ones the store has a rating for. |
| **Heroic**, **Lutris** | Titles from GOG and Amazon, and a few from Epic. |
| **Playnite** | The ones rated in Playnite. Needs its Punktfunk Sync extension 0.8.0 or newer. |
| **Hydra** | Steam games whose page you opened in Hydra. |
| **ROM Manager** | Titles from a RomM server that has ratings. |
| **IGDB**, **Libretro** | Games from any plugin that they know, ROMs for Libretro. |

The other plugins' stores give no rating, so IGDB is the way to rate an Epic or Battle.net library.

As soon as one game has a rating, the library in the console and in every app gets an age filter:
**Up to PEGI 12** shows the games rated up to that. A game rated only by another board counts by
its age, and a game with no rating is left out. The filter is for looking only and resets when you
leave. To limit what a child's profile can open, see
[Limit a profile by age rating](/docs/profiles#limit-a-profile-by-age-rating).

## Launching a game

The host must be [paired](/docs/pairing).

Every library has a **Desktop** tile that streams the host and launches nothing.

A game you started from this device and left running stands above it, in a **Running** row. Pick it
to go back into the game. The host card's menu offers the same as **Resume**, followed by the
game's name.

| From | How |
|---|---|
| Linux, Windows | **Library** in the window, or a host card's menu → **Browse library** |
| Mac | **Library** in the window's sidebar |
| iPhone, iPad, Apple TV, Android (touch) | The **Library** tab |
| Controller home (TV, Steam Deck, a client with a controller) | The **Games** tab, or the host's options (**Y**) → **Browse games** |
| Steam Deck | **Open Punktfunk** in the Decky panel, then the controller home. See [Steam Deck](/docs/steam-deck). |
| Moonlight | Turn on GameStream ([Moonlight](/docs/moonlight)). Titles appear in Moonlight's app list beside **Desktop**; titles with no launch command are left out. |
| A link | `punktfunk://connect/couch-pc?launch=steam:570`. See [Presets and links](/docs/presets-and-links). |
| Command line | `punktfunk library couch-pc` lists ids; `punktfunk launch couch-pc --game steam:570` streams one. See [the `punktfunk` CLI](/docs/clients#scripting-the-punktfunk-cli). |

On the PC that runs the host, a launch plays there with no stream: see
[Play on this device](/docs/play-on-this-device).

Where the game opens (your desktop, a gamescope session, or a headless session of its own) is
display policy: see [Dedicated game sessions](/docs/virtual-displays#dedicated-game-sessions).
Whether quitting the game ends the session, and the reverse, is under
[When a game ends](/docs/when-a-game-ends).

## Stream settings for a game

Set how a game streams once on the host, and every device that launches it follows. On the game's
page, **Launch** → **Stream** has **Use**, **Resolution**, **Refresh rate**, **HDR** and
**Controller**, each **Device decides** until you change it. **Use** picks **Custom**, a shared
override or **New shared override…**. A change saves right away, even on a title a plugin syncs.

A value you set wins over the device's own pick, within what the device can show. The resolution
stays within what it decodes, and at or below its screen unless **Also on smaller screens** is
ticked. The refresh rate stays at or below the screen's; HDR **On** reaches only an HDR screen.
**Custom…** under **Resolution** takes any height from 360 to 4320 lines, and under **Refresh
rate** any rate from 24 to 240 Hz.
The width follows the screen's shape: a 16:10 laptop under **1080p** streams 1728×1080.

### Shared overrides

A shared override is a named set of these rows, such as *1080p60 DualSense*. Editing it changes
every game that uses it.

- **Make one** with **New shared override…**, or in **Shared overrides** on the **Library** page.
- **Several games:** **Select games** on **Library**, tick them, then **Use shared override…**.
- **A whole source:** its **Settings** in **Game sources** has the same group, **Stream settings
  for every Lutris game**. A game's own setting wins over it, **Device decides** included; **Use** →
  **Same as Lutris** follows the source again.
- **Delete one** in **Shared overrides**. Its games go back to their source's settings, or to
  **Device decides**.

For example, set a demanding game's **Resolution** to **4K**, and give three couch games a shared
override *1080p60 DualSense*. A 4K TV plays the first in 4K and a 1440p monitor in 1440p; a Steam
Deck plays the three at 1280×800 and 60 Hz. Moving them to 1440p later is one edit.

### When the settings apply

They apply when a device connects to launch the game, from a Punktfunk library, a link or
`punktfunk launch`. A game started inside a running stream, on its desktop, in Steam or from the
library, keeps that stream's settings until the next such connect. Moonlight takes any
lower resolution, refresh rate or HDR **Off**, and scales the smaller picture up itself. Every
controller of a Moonlight stream becomes the game's **Controller**, whatever it is in your hands.
A game played on the PC that runs the host has no stream and uses none of
them.

Each app says what the host set: see [Presets and links](/docs/presets-and-links#using-a-preset).
An app that doesn't read them (an older version, or one that hasn't loaded the library yet) still
gets the controller and any lower resolution, refresh rate or HDR **Off**; the host never raises
what a device asked for. The host keeps them in `library-overrides.json` beside `library.json`.
Seats use the box's overrides, which you set on your own **Library** page.

## Ending a game

**End game** closes a title on the host. A device can end a game it launched, while a stream
plays it or after the stream has ended. It can't end a game another device started or one you
started yourself on the host. From the PC that runs the host, it can also end a game started
there with [Play on this device](/docs/play-on-this-device).

| Where | How |
|---|---|
| While streaming | **End game** on the [quick-action dial](/docs/shortcuts#the-quick-action-dial)'s sheet. The stream ends with it. |
| A library | Hold or right-click the running title → **End game** |
| Controller home | The title's options → **End game** |
| Steam Deck | **End game** under **Streaming** in the Decky panel, for a stream started from a game's page |
| Command line | `punktfunk end-game couch-pc --game steam:570` |

The host asks the game to quit like its window's close button and forces it after 10 seconds.
Unsaved progress is lost, so every client asks first. The web console's **Home** lists games still
running after their stream ended as **Nobody streaming**, with **End now**.

## Play stats

Each launch from Punktfunk records the time and adds one to the title's launch count. Play time
grows while the host sees the game running with a session attached, or at the desk with
[Play on this device](/docs/play-on-this-device). A launcher tile gets no play time, and neither
does a custom entry with no executable path, install folder or process name.

A Punktfunk session also credits its profile: the title's numbers count every launch, and each
profile keeps its own beside them. A game at the desk credits the owner profile. A Moonlight
session counts toward the title only.

The Apple, Android, Linux and Windows apps and the controller home sort by **Recent** and **Most
played**, and keep a **Recently played** row.

The numbers live in `library-stats.json` in the host config directory. Delete a title's line to
reset it.
