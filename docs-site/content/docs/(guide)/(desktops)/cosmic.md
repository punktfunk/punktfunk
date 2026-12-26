---
title: COSMIC and Pop!_OS
description: Stream games from a Pop!_OS or other COSMIC PC, what doesn't work there, and how to set it up.
---

Stream games from a PC that runs COSMIC, the desktop of Pop!_OS. Its games stream; the desktop
itself can't, because COSMIC has no way to create a virtual display.

## What works

| You start | On COSMIC |
|---|---|
| A game from the host's [library](/docs/game-library) | ✅ On a screen of its own, at your device's resolution and refresh rate |
| **Steam Big Picture** from the library | ✅ The same way |
| The host itself, or its **Desktop** tile | ❌ |
| [A real monitor](/docs/stream-a-monitor) | ❌ |

The host runs each game in a [gamescope](/docs/gamescope) of its own, the program that Steam's Game Mode
runs in. A Steam game closes the Steam on your desktop first, so open that again after the stream.

## Set up Pop!_OS

1. Use **Pop!_OS 26.04 or newer**. There is no gamescope package for 24.04.
2. Install the host with the steps for [Ubuntu](/docs/ubuntu). They install gamescope too.
3. [Add your launchers](/docs/game-library#add-your-launchers) in the console. **Steam** brings its
   games and the **Steam Big Picture** tile.
4. [Pair your device](/docs/pairing), open the host's library on it and start a game.
   [Launching a game](/docs/game-library#launching-a-game) says where each app keeps the library.
   On a Steam Deck, start with **Open Punktfunk** in the Decky panel.

For COSMIC on another distro, install the host from [its own page](/docs/install), then do steps 3
and 4.

Keep [Dedicated game sessions](/docs/virtual-displays#dedicated-game-sessions) on **Dedicated**, the
default. **Auto** opens games on your desktop, which COSMIC can't stream.

## Stream the whole desktop

Install a second desktop beside COSMIC, [KDE Plasma](/docs/kde) or [GNOME](/docs/gnome), and pick it
on the login screen. The host streams the desktop you're logged in to.

## Troubleshooting

### "Couldn't stream the host's desktop — it runs COSMIC"

You connected to the host itself, which opens its desktop. Open the host's library and start a game
or **Steam Big Picture** instead.

### "Couldn't stream from this host — it runs COSMIC"

gamescope is missing, so games can't stream either. On Pop!_OS 26.04, install it and restart the
host:

```sh
sudo apt install punktfunk-gamescope
systemctl --user restart punktfunk-host
```

On another distro, see [how to get it](/docs/gamescope#hdr-on-gamescope).
