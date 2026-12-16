---
title: Play on this device
description: Play a host's games on the PC it runs on, with no stream — what you need, what the host's card shows, and how Steam's Game Mode, controllers and emulators fit in.
---

Start a game from the Punktfunk app on the PC that runs your host, and it plays on that PC's own
screen, with no stream. This is for a PC that already runs a host, such as one under the TV, and
that you also want to play on directly.

There is nothing to turn on. When the app runs on the same PC as a host it is paired with, it plays
that host's games right there. Every other host streams as usual.

## What you need

- A [host](/docs/install) running on this PC.
- On the same PC, [paired](/docs/pairing) with that host: the Linux or Windows app, its controller
  interface, or the [`punktfunk` command](/docs/clients#scripting-the-punktfunk-cli).
- **Launch games** in that app's [access](/docs/access-levels#individual-grants). **Full control**
  includes it.
- A screen to play on:

| Host | The screen it needs |
|---|---|
| Windows | Someone signed in at the PC. The game starts for them. |
| Linux desktop | A running desktop session the host supports, such as KDE Plasma, GNOME, Hyprland, sway or niri. |
| Linux, your own gamescope | The app running inside it: [gamescope](/docs/gamescope#play-from-a-gamescope-of-your-own). |
| Linux, Steam's Game Mode | [Steam's Game Mode](#steams-game-mode) on screen. |

Games play as the owner profile. A [seat](/docs/profiles) has no screen of its own, so a seat's
player always streams from another device. With
[Reachable without logging in](/docs/profiles#on-linux) on, you can still play at the PC while you
are signed in at it.

## Start a game

1. Open the app on that PC. The host's card reads **This device**.
2. Select the card to open its library, then start a game. A game that has to download first shows
   its progress.
3. The app shows **Starting the game…**. Once the game is up, the app steps aside: it draws nothing
   and lets go of your controllers, so the game gets them.

Going back from **Starting the game…** only leaves that screen; the game still starts. From a
terminal, `punktfunk launch <host> --game <id>` starts the game, and with `--exec` it waits until
the game ends.

## While it plays

Quit the game the way you always do. When it ends, the app shows that game again. If the host can't
start a game, the app says why: see [Troubleshooting](#troubleshooting).

If you switch back to the controller interface while the game runs, it shows **Playing on this
device** and **End game**. It takes your controllers while it is in front, and gives them back when
you switch away. The Linux and Windows apps show their library instead, with the game marked as
running.

**End game** closes the game like any other: [Ending a game](/docs/game-library#ending-a-game).
The web console's **Home** lists the game as **On the host's monitor**, with **End now**. A game
played this way ends only when you end that game by name. A command that ends every game nobody is
streaming, such as `punktfunk-host ctl end-game`, leaves it running.

Launches and play time count toward the game's [stats](/docs/game-library#play-stats) and the owner
profile. The host fires the same game events as for a stream, with the plane `local`
([Host events](/docs/host-events#a-game-at-the-desk)), and hooks and plugins that
[hold the launch](/docs/automation#hold-the-launch) hold it here too. Per-app prep steps don't
run. Of the [session settings](/docs/when-a-game-ends#at-the-desk), only **When you launch another
game** applies.

## What the card offers

The host's card reads **This device** while the host runs, and **Playing** followed by the game's
title while a game runs. It keeps the library, launchers, installs, **End game**, hiding a game,
host power, sending logs and links.

It leaves out everything that streams to the host or wakes it: no **Connect with…**, **Wake**,
presets, screen choice, clipboard or network speed test, and no **Desktop** tile.

## Another device streams

Punktfunk doesn't stop another device from streaming while you play at the PC. By default,
**Your monitors while streaming** turns the PC's monitors off for that stream, so the game you are
playing loses its screen. To share the PC, pick the **Desk PC** preset
([Virtual displays](/docs/virtual-displays#pick-a-preset)) or give each person a
[profile](/docs/profiles).

## Steam's Game Mode

In Game Mode every game starts through Steam, so Steam shows it and Steam Input keeps working.

- **A Steam game**, including non-Steam games you added to Steam yourself, is started by the Steam
  that is running.
- **Any other game** needs its own entry in Steam's library. The Decky plugin adds these entries
  from **Games in Steam** ([Steam Deck](/docs/steam-deck#games-in-steam)). Without an entry, the
  app says **This game isn't in Steam yet. Add its source to Steam in the Punktfunk panel.**

Such an entry runs under Steam with the game's name and art, and with its own Steam Input layout.
You can start it from the app, or from Steam's library with no Punktfunk on screen, and exiting it
from Steam ends it. The host still tracks it and counts its play time, so the host must be running
when you start an entry from Steam.

Steam keeps one controller layout per game name. Two games with the same name, such as one game on
two platforms, share a layout. A game with the same name as one you stream shares that stream's
Punktfunk layout, touch controls included. An entry gets no Punktfunk layout of its own: Steam's
default layout applies until you set your own.

## Controllers and emulators

The game reads your controllers directly. For an emulator, the host sets the players:

| Host | Emulator players |
|---|---|
| Linux | The controllers plugged into the PC by USB, in the order you plugged them in: the first is player 1. This works only when the host can name every controller the way the emulator does. If it can't name one, such as a Bluetooth controller or a Joy-Con, it sets no players and the emulator keeps its own. |
| Windows | None set. The emulator keeps its own. |

With a mix of controllers, such as a DualSense next to an Xbox controller, the order isn't
guaranteed. If your emulator assigns players by index, set them in the emulator. In a Steam entry
with Steam Input on, the game sees Steam's virtual controllers, which the host can't name, so it
sets no players and the emulator keeps its own. With Steam Input off for the entry, the players are
your physical controllers.

## Steam on a desktop

When Steam runs on a desktop, it applies its desktop layout to your controller whenever a game it
didn't start is in front, so that game can receive keys and clicks from the controller. A game the
host starts is one of those. Start the game from Steam instead, or turn off Steam's desktop layout
in its controller settings.

## Troubleshooting

### The card doesn't read This device

The app didn't find the host it is paired with running on this PC. Start the host and
[pair](/docs/pairing) this app with it. A host the app reaches only through a forwarded port
doesn't count: the app streams from it instead.

### This device isn't allowed to start games on this host.

The app's access lacks **Launch games**, or the owner profile is
[locked](/docs/profiles#lock-a-profile) and this device isn't on its list. Change the access with
**Devices** → **Edit access** in the web console, or add the device to the profile's list.

### This host has no screen of its own to play on.

A seat has none. Neither does a PC with **Reachable without logging in** on while nobody is signed
in at it. Sign in at the PC, or stream from another device.

### Nobody is signed in on this host. Sign in, then start the game again.

A Windows host starts games for the user signed in at the PC. Sign in there.

### No desktop is running on this host. Sign in, then start the game again.

A Linux host needs a running desktop session, or a gamescope. Sign in at the PC.

### This game isn't in Steam yet. Add its source to Steam in the Punktfunk panel.

Game Mode starts Steam games and the entries the Decky plugin added. Turn on the game's source
under **Games in Steam**.

### Update Punktfunk on this device to play here.

The host on this PC is older than the app. [Update](/docs/updating) it.

### This host runs on this device, so there's nothing to stream.

The app was asked to stream from the host on its own PC. Start a game from its library instead.
