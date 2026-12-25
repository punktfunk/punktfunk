---
title: When a game ends
description: Choose what the host does when a launched game exits, when its session ends and when you launch another, and how keep-alive decides it on gamescope.
---

Choose whether a stream ends with its game, and whether a game closes when you disconnect.

## When a game ends, and when a session does

On Linux, Windows and macOS hosts, these settings are in the web console under **Host →
Session**. They act only on a game the host launched for the session, never on one you started
yourself.

| Setting | Options (default first) |
|---|---|
| **When the game exits** | **End the stream**: the client returns to its library · **Keep streaming** |
| **When the stream ends** | **Leave it running** · **Close it on Stop**: stopping the stream closes the game, a dropped connection doesn't · **Always close it**: a dropped connection closes it too, after the reconnect window |
| **When you launch another game** | **Leave it running** · **Close it first**: only this device's earlier launch |
| **Reconnect window** (shown with **Always close it**) | 300 s (10 s to 24 h). Reconnecting cancels it; **Home** shows the countdown and **End now**. |

Closing asks the game to quit like its window's close button, and forces it after 10 seconds.
Unsaved progress is lost, which is why nothing closes by default. You can still close a game
yourself: see [Ending a game](/docs/game-library#ending-a-game).

[Keep-alive](/docs/virtual-displays#keep-alive) is how long the *screen* outlives a disconnect;
the reconnect window is how long the *game* does.

### On gamescope, keep-alive decides

A game in its own gamescope (a [dedicated session](/docs/virtual-displays#dedicated-game-sessions),
or a Steam Deck or Bazzite couch box) runs exactly as long as its screen:

| You disconnect by | The game |
|---|---|
| **Stop** on the client or in the console | ends with the screen at once, even on **Leave it running** |
| a dropped connection | ends when the keep-alive window runs out |
| the host going to sleep | counts as a dropped connection; the time asleep counts against the window |

With **Keep until released** the screen outlives every disconnect, Stop included, so the game keeps
running; **When the stream ends** can still close it. To leave a game running on a gamescope box,
keep its screen until released. On a desktop session (KWin, GNOME, Sway) the settings above apply
as written.

Beside a desktop, with **Leave it running**, a game launched while another one still runs on the
kept screen starts next to it. A screen started for a Steam game lasts as long as Steam. Any other
screen ends with the game it was started for, and the newer game ends with it. If the newer one there
is a Steam game, other than a non-Steam shortcut, the stream stays open after it exits.

Hooks can react to `game.running` and `game.exited`: see [Automation](/docs/automation).

## At the desk

A game started on the host's own screen with [Play on this device](/docs/play-on-this-device) has
no session, so **When the game exits**, **When the stream ends** and the **Reconnect window** don't
act on it. It runs until it exits or someone ends it: see
[Ending a game](/docs/game-library#ending-a-game).

**When you launch another game** acts among the desk's own games. **Close it first** closes the
desk's earlier game when you start another there, and never a game streamed to a device.
