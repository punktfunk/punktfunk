---
title: Steam Deck
description: Add Punktfunk to your Steam Deck's Quick Access Menu, then find a host, pair and stream without leaving Game Mode.
---

Stream to your Steam Deck without leaving Game Mode, the full-screen Steam the Deck starts in. The
Punktfunk plugin for Decky adds a **Punktfunk** panel to the Quick Access Menu, the menu behind the
**…** button.

The plugin starts the [Punktfunk app for Linux](/docs/clients#linux-desktop-client-gtk4), so you
install both. In Desktop Mode, open the app itself. The plugin and the app use the same hosts and
the same settings.

## Before you start

1. Set up a [Punktfunk host](/docs/install) on your network: the PC your games run on.
2. On the Deck, switch to Desktop Mode: **Steam** button → **Power** → **Switch to Desktop**. Install
   [Decky Loader](https://decky.xyz/).
3. Still in Desktop Mode, open Konsole and install the Punktfunk app:

   ```sh
   flatpak install --user https://flatpak.unom.io/io.unom.punktfunk.flatpakref
   ```

## Install the plugin

1. Go back to Game Mode with **Return to Gaming Mode** on the desktop. Press the **…** button and
   open the **plug** icon (Decky).
2. Open the **gear** and turn on **Developer Mode**.
3. Open the **Developer** tab and choose **Install Plugin from URL**.
4. Paste `https://unom.io/pf-decky` and confirm.

The **Punktfunk** panel appears right away. For canary, the test builds, paste
`https://unom.io/pf-decky-canary` instead ([Release channels](/docs/channels)).

## Start your first stream

1. Press the **…** button and open the **Punktfunk** panel.
2. Under **Needs access**, tap your host and choose **Request access**. The Deck waits about three
   minutes for an answer.
3. On another device, open the host's [web console](/docs/web-console), go to **Devices** and click
   **Approve** beside the Deck. Type your console password to confirm. The host then moves to
   **Hosts** in the panel.
4. Tap the host. The stream opens in full screen.

To leave the stream, hold **L1 + R1 + Start + Select** for a second.

- **The host isn't listed?** Check that it runs and is on the same network, then tap **Refresh**. A
  host behind a VPN never shows up on its own: tap **Open Punktfunk** and
  [add it by its address](/docs/pairing#add-a-host-by-its-address).
- **You'd rather type a PIN?** Choose **Use a PIN instead…**
  ([Pair with a PIN](/docs/pairing#pair-with-a-pin)). A host you added by its address offers only
  this. Each PIN works for one try, so get a new one if pairing fails.
- **The sheet offers Connect?** That host lets new devices in without asking, and the stream starts
  right away.

## What the panel offers [#use-it]

Tap a host under **Hosts** to stream it. If the host sleeps and its row says **Offline · wakes on
connect**, the tap [wakes it](/docs/wake-on-lan) first. If Punktfunk also hosts games on this Deck,
the Deck has a row of its own. That row opens the app, where those games
[play on the Deck](/docs/play-on-this-device) with no stream.

**▾** beside a host opens its menu. The **☰** button does the same while the host is selected. A host
with nothing to choose has no **▾**. The menu can hold:

| In the menu | What it does |
|---|---|
| Profiles | Streams as that person, this time only. It shows when the host has two or more [profiles](/docs/profiles), and the check marks the one this Deck usually plays as. |
| Presets | Streams with a saved set of app settings. Make a [preset](/docs/presets-and-links) and pin it to the host in the Punktfunk app first. |
| **Screen** | Chooses how the Deck uses the host's monitors, from the next stream on: **Only screen**, **Main screen**, **Second screen** or one of the host's monitors ([Screen](/docs/client-settings#screen)). If you can't change it, the menu says why. |
| **Wake host** | Turns on a sleeping host |
| Power actions | Sleep, restart or shut down the host, if this Deck [is allowed to](/docs/host-power) |

**Open Punktfunk** opens the app's controller interface. There you add a host by its address, browse a
host's [library](/docs/game-library) and change [settings](/docs/client-settings). The
**Punktfunk** entry in your Steam library opens the same.

### Stream from Steam's Play button

On a game's page, press **▾** beside **Play**. The menu lists every host that has the game in its
library, with a small Punktfunk mark. Pick one, and **Play** becomes **Stream**. The game doesn't have
to be installed on the Deck. Pick **This device** to get Steam's own **Play** back. To turn this
menu off, use **Punktfunk in Steam's Play menu** in the panel.

### Controls while streaming

While a stream runs, the panel starts with a **Streaming** section.

- **Leave the stream:** hold [L1 + R1 + Start + Select](/docs/shortcuts#leaving-with-a-controller) for
  a second, or tap **Stop** in the panel. To use other buttons, go to **Open Punktfunk → Settings →
  Input → Shortcuts**.
- **End the game too:** if you started the stream from a game's page, the panel offers **End game**. It
  closes the game on the host, then the stream.
- **Open Steam's menus on the host:** the **Steam** and **…** buttons open the Deck's own menus. For the
  host's, tap **Steam menu on host** or **Quick access on host** in the panel, or
  [hold **Select**](/docs/shortcuts#the-guide-button-xbox--ps--steam-and-quick-access). To always send
  the real buttons to the host, go to **Open Punktfunk → Settings**, turn on **Show advanced** under
  **General**, then set **Guide button** under **Controllers** to **Send to host**.

### Change a game's controls

The host gets the whole Steam Deck controller, with paddles, both trackpads and gyro. So you change a
game's controls in Steam **on the host**: during the stream, open the host's Steam menu as above and
go to the game's controller settings.

On the Deck, leave the **Punktfunk** controller layout as it is. It lets the touchscreen work as real
touch. With another layout, touch stops working, and any key or mouse press in that layout reaches
the host as well.

Other handhelds with SteamOS, such as a Legion Go or ROG Ally, get the same layout. A touchpad on one
of them moves the host's mouse.

## Games in Steam

If Punktfunk also hosts games on this Deck, **Games in Steam** adds that host's games to your Steam
library. Game Mode then starts them with their own art and controller layout: see
[Play on this device](/docs/play-on-this-device#steams-game-mode). The section shows while the host
runs and Game Mode is on screen.

- **Add games:** turn on the switch of a launcher or of ROM Manager. Each of its games gets its own
  entry in Steam. The plugin adds a few games a second, so a big library takes minutes.
- **Find them:** each entry is in a Steam collection named after its platform, or after its launcher
  when it has no platform.
- **Get new games:** the plugin looks for them when the Deck starts, and at most every ten minutes
  when you open the panel.
- **Remove them:** turn the switch off to remove all of its games. When a single game has left the
  host's library, its entry stays until you tap **Remove**. The plugin removes only entries and
  collections it made.
- **Controller layouts:** Steam keeps one layout for each name, so two games with the same name share
  one. If you also stream a game with that name, the entry uses the stream's
  [Punktfunk layout](#change-a-games-controls), and the section says so.

The host's own [library](/docs/game-library#hide-games) hides these entries, so each game shows once.

## Updating

When the plugin or the app has an update, the panel shows **Update Punktfunk** at the top. Tap it. You
stay in Game Mode. To check right away, tap **Check for updates** under **About**.

If you installed the app another way than the Flatpak above, the panel can show a command instead. Run
it in Desktop Mode.

To move between [stable and canary](/docs/channels), tap **Switch to canary** or **Switch to stable**
under **About**. The plugin and the Flatpak app both switch. A Flatpak app on another channel than the
plugin moves to the plugin's channel first. An app installed another way stays on its channel.

The plugin follows the [channel](/docs/channels) you installed it from. If the button never appears,
install the plugin from the same URL again. Decky replaces the old one.

## Troubleshooting

If the problem is on the host, start at [Troubleshooting](/docs/troubleshooting).

### "Punktfunk isn't installed", or "Update the Punktfunk app"

The plugin found no Punktfunk app on the Deck, or one that is too old. To install it, see
[Before you start](#before-you-start). To update it, tap **Update Punktfunk** in the panel, or
[update it in Desktop Mode](/docs/update-client).

### Punktfunk goes back to Play within a second

Steam started it with Proton, the tool that runs Windows games. Update the plugin, which then replaces
its own entries. For an entry you added yourself, set its compatibility tool to **Default**, then
restart Steam.

### Grips, trackpads or gyro don't reach the host

If the stream shows a message about it, the app couldn't read the Deck's controls directly. Restart
the stream. If the message comes back, [send the logs](/docs/report-an-issue).

Without a message, the host gets the controls but the game doesn't use them. Open the game's
controller settings in Steam on the host and assign them. To see what the Deck sends, tap **Open
Punktfunk**, go to **Controllers** and choose **Test controller** below the Deck's own controls.

### Other problems

| What you see | What to do |
|---|---|
| A host is missing from a game's **▾** menu | The host must be paired and have the game in its library as a Steam game. Turn the host on, open the panel once, then open the game's page again. Check that **Punktfunk in Steam's Play menu** is on. |
| **Play** stays green after you picked a host | Open the game's page again. |
| The stream opens behind Steam | Start it from the panel, not by starting the app yourself. |
| The stream is stuck, black or won't close | Tap **Force-stop** under **Troubleshooting** in the panel, then start it again. |
| Hidden entries with game names pile up in Steam | Each game you streamed from its page has one. Tap **Remove game shortcuts** under **Troubleshooting**. |
| The **Punktfunk** entry is gone from your library | Tap **Recreate library shortcut** under **Troubleshooting**. |
| A game added by **Games in Steam** stops at once | The host on this Deck must run. In Desktop Mode, run `systemctl --user start punktfunk-host`. |
| **Games in Steam** is missing from the panel | Start the host on this Deck, then open the panel again. |

## Uninstalling

1. If you used **Games in Steam**, turn every switch off, and tap **Remove** if it shows.
2. Tap **Remove game shortcuts** under **Troubleshooting**.
3. Remove the plugin: **…** button → **plug** icon → **gear** → **Plugins** → **Punktfunk** →
   **Uninstall**.
4. In your Steam library, remove the two entries named **Punktfunk**. One of them is hidden. Choose
   **Manage → Remove non-Steam game from your library**.
5. To remove the app too, run this in Desktop Mode:

   ```sh
   flatpak uninstall --user --delete-data io.unom.punktfunk
   ```

   This also removes the Deck's saved hosts and pairings. An older version of the app, or an app you
   installed another way, keeps them in `~/.config/punktfunk`, in the files that start with
   `client-`. A host on this Deck keeps its own settings in the same folder, so delete only the
   `client-` files.
6. On the host, [unpair the Deck](/docs/pairing#managing-paired-devices).

The controller layouts stay in `~/.local/share/Steam/controller_base/templates/`. You can delete
`punktfunk.vdf` and the other `punktfunk_*.vdf` files there.
