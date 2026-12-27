---
title: Play on this device
description: Play a host's games on the PC the host runs on, on that PC's own screen and with no stream.
---

You can play your games on the PC that runs the host, too. Open the Punktfunk app on that PC and start
a game. It plays on the PC's own screen, with no stream. This suits a PC under the TV that you also
stream from.

There is nothing to turn on. If the app and a host it is paired with run on the same PC, the app plays
that host's games right there. It still streams from every other host.

## What you need

- A [host](/docs/install) running on this PC.
- The Linux or Windows app on the same PC, [paired](/docs/pairing) with that host. The app's
  controller interface and the [`punktfunk` command](/docs/clients#scripting-the-punktfunk-cli) work
  too.
- **Launch games** in the app's [access](/docs/access-levels#individual-grants). **Full control**
  includes it.
- A screen to play on:

| Host | The screen it needs |
|---|---|
| Windows | Someone signed in at the PC. The game starts for them. |
| Linux desktop | You signed in to a desktop such as KDE Plasma, GNOME, Hyprland, sway or niri. |
| Linux, Steam's Game Mode | Game Mode on screen: see [Steam's Game Mode](#steams-game-mode). |
| Linux, your own gamescope | The app running inside it: see [gamescope](/docs/gamescope#play-from-a-gamescope-of-your-own). |

## Start a game

1. Open the app on that PC. The host's card says **This device**.
2. Select the card to open its library, then start a game. A game that has to download first shows
   its progress.
3. The app shows **Starting the game…**. Once the game is up, it gets the screen and your controllers.

You can go back while the app shows **Starting the game…**. The game still starts.

From a terminal, `punktfunk launch <host> --game <id>` starts a game. Add `--exec` and the command
waits until the game ends.

## While you play

Quit the game the way you always do. The app then shows its library again.

If you switch back to the app while the game runs, you can end the game there with **End game**. The
controller interface shows **Playing on this device** and takes your controllers while it is in front.
The game gets them back when you switch to it. The Linux and Windows apps show the library, with the
game marked as running.

The web console lists the game on **Home** as **On the host's monitor**, with **End now**. A command
that ends every game nobody is streaming, such as `punktfunk-host ctl end-game`, leaves this one
running.

What you play here counts for the person who owns the host: their [profile](/docs/profiles)'s library,
play time and [stats](/docs/game-library#play-stats). No other profile can play at the PC's own
screen. Everybody else streams from a device of their own.

Some host settings are only for streams:

| Setting | For a game on this device |
|---|---|
| **When you launch another game** | Applies ([When a game ends](/docs/when-a-game-ends#at-the-desk)) |
| **When the game exits**, **When the stream ends**, **Reconnect window** | Don't apply |
| Commands and plugins that react to games | Run as for a stream ([Host events](/docs/host-events#a-game-at-the-desk)) |
| **Prep commands** set for a single game | Don't run |

## What the card leaves out

The card says **This device**, or **Playing** and the game's name. It has no **Desktop** tile, no
**Connect with**, no **Wake host**, and no presets, screen choice or network speed test. All of these
need a stream.

## When another device streams

You can play at the PC while somebody else streams from it. By default the PC's monitors turn off when
a stream starts, so your game loses its screen. To keep them on, pick the **Desk PC**
[display preset](/docs/virtual-displays#pick-a-preset). To give each person a screen of their
own, see [Several people on one computer](/docs/several-people).

## Steam's Game Mode

In Game Mode, Steam starts every game.

- **Steam games** start from the Punktfunk app as they are. So do games you added to Steam yourself.
- **Other games** need an entry in Steam's library first. The Decky plugin adds one for each game:
  turn on their source under [**Games in Steam**](/docs/steam-deck#games-in-steam).

An entry has the game's name and art, and its own controller layout. Start it from the Punktfunk app
or from Steam's library. The host must be running either way.

Steam keeps one controller layout for each game name:

- An entry starts with Steam's default layout. Set your own in Steam.
- Two games with the same name share one layout, for example one game on two platforms.
- If you also stream a game with the same name, the entry uses the Punktfunk layout of that stream,
  with its touch controls.

## Controllers and emulators

The game reads your controllers directly. For an emulator, the host can also say which controller is
player 1, 2 and so on:

| Host | Emulator players |
|---|---|
| Linux | The controllers in the order you plugged them in. This works when every controller is on USB and is one of these: Xbox 360, Xbox One S, Xbox Elite 2, DualSense, DualSense Edge, the newer DualShock 4 or Switch Pro. |
| Windows | The emulator's own setting |

If one controller is on Bluetooth or isn't in the list, the emulator uses its own setting for all of
them. The same goes for an entry in Game Mode with Steam Input on. With different kinds of controllers
at once, the order isn't certain, so set the players in the emulator.

## Steam moves the mouse with my controller

On a desktop, Steam can turn your controller into a mouse and keyboard while a game it didn't start is
in front. The game then gets keys and clicks you didn't press. Start the game from Steam, or turn off
Steam's desktop layout in its controller settings.

## Troubleshooting

### The card doesn't say This device

The app doesn't see the host on this PC. Check that the host runs, and [pair](/docs/pairing) this app
with it.

### This device isn't allowed to start games on this host.

- **The app isn't allowed to launch games.** In the web console, open **Devices**, click the app's
  access and turn on **Launch games**.
- **The owner's profile is [locked](/docs/lock-a-profile)** and this device isn't on its list. Add it
  there.

### This host has no screen of its own to play on.

Nobody is signed in at the PC, and the host runs with
[**Reachable without logging in**](/docs/linux-seats). Sign in at the PC, or stream from another
device. A [seat](/docs/how-it-works#words-used-here) never has a screen of its own.

### Nobody is signed in on this host. Sign in, then start the game again.

A Windows host starts games for the person signed in at the PC. Sign in there.

### No desktop is running on this host. Sign in, then start the game again.

A Linux host needs a running desktop or gamescope. Sign in at the PC.

### This game isn't in Steam yet. Add its source to Steam in the Punktfunk panel.

In Game Mode, turn on the game's source under
[**Games in Steam**](/docs/steam-deck#games-in-steam) in the panel.

### Update Punktfunk on this device to play here.

The host on this PC is older than the app. [Update the host](/docs/updating).

### This host runs on this device, so there's nothing to stream.

Something asked the app to stream this PC's desktop to itself. Open the host's library and start a
game instead.
