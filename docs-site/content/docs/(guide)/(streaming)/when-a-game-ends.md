---
title: When a game ends
description: Choose what the host does when a launched game exits, when its session ends and when you launch another, and how a game in its own gamescope keeps its screen.
---

Choose whether a stream ends with its game, and whether a game closes when you disconnect.

## When a game ends, and when a session does

On Linux, Windows and macOS hosts, these settings are in the web console under **Host →
Session**. They act only on a game the host launched for the session, never on one you started
yourself. On gamescope, **When the stream ends** also acts on a Steam game you
[started inside Big Picture](#on-gamescope-a-game-left-running-keeps-its-screen).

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

### Switch apps on a phone or tablet [#switch-apps-on-a-phone-or-tablet]

Leaving the app on an iPhone, iPad, Apple Vision Pro, Android phone or tablet ends the stream,
unless **Stream in background** is on. The host treats it as a dropped connection. When you come
back within 30 minutes, the app connects again by itself:

- A game you launched goes on where it was. If it quit in the meantime, the app doesn't start it
  again; it goes back to the library you launched it from.
- **Cancel** stops the app from connecting.
- A stream you ended yourself stays ended.

### On gamescope, a game left running keeps its screen

A game in its own gamescope (a [dedicated session](/docs/virtual-displays#dedicated-game-sessions))
ends when its screen goes. So the screen stays for as long as a game you leave running does:

| You disconnect by | **Leave it running** | **Close it on Stop** | **Always close it** |
|---|---|---|---|
| **Stop** on the client or in the console, or **Sleep host** | the game and its screen stay | both end at once | both end at once |
| a dropped connection, or the host going to sleep by itself | the game and its screen stay | the game and its screen stay | both end when keep-alive or the reconnect window runs out |

Once the game is over, the screen goes too. One that was started for Steam stays for the **Keep
for** time first, or for 10 seconds after a **Stop** or when that time is shorter. **Screens** lists
the screen as **Kept until released** while the game runs; **Release** there closes the screen and
the game.

- **Monitors**: under **Turn off** they come back on while nobody streams the game, at once after a
  **Stop** and after the **Keep for** time (at least 10 seconds) when the connection dropped. They go
  dark again when you return to it.
- **Steam Game Mode**: a box that was in it returns to it on **Stop**, which closes the game. After a
  dropped connection the game stays, and Game Mode comes back once it is over.
- **Devices that may no longer play here**: the game closes when you unpair its device, when a
  guest's time is up, and when the profile it plays as is removed or locked to it.

The host has to see the game:

- a Steam game in that gamescope, also one you started inside Big Picture,
- any other game a paired device launched from the library. One the host
  [can't recognize](/docs/game-library#adding-a-game-by-hand) counts until its program closes, but
  only in a gamescope that was started for it.

A Steam game that is still loading or updating doesn't count, nor does Big Picture with no game or a
launcher you open. Then keep-alive alone decides: **Stop** ends the screen at once, and a dropped
connection ends it when the **Keep for** time runs out. The same holds when the host streams Steam
Game Mode itself.

While a Steam game you left runs, Steam runs on that screen only. A Steam title you start at the PC
opens there as well, so click **Release** first.

Some connects end a game you left, because its screen can't be used again: a Steam launch from
another profile, a connect that needs Steam Game Mode, and another resolution or refresh rate on a
gamescope that can't change them.

With **Keep until released** none of this applies: the screen, a game in it and your dark monitors
stay until you release the screen. On a desktop session (KWin, GNOME, Sway) the settings above apply
as written.

Beside a desktop, with **Leave it running**, a game launched while another one still runs on the
kept screen starts next to it. A screen started for a Steam game lasts as long as Steam. Any other
screen ends with the game it was started for, and the newer game ends with it.

Hooks can react to `game.running` and `game.exited`: see [Automation](/docs/automation).

## At the desk

A game started on the host's own screen with [Play on this device](/docs/play-on-this-device) has
no session, so **When the game exits**, **When the stream ends** and the **Reconnect window** don't
act on it. It runs until it exits or someone ends it: see
[Ending a game](/docs/game-library#ending-a-game).

**When you launch another game** acts among the desk's own games. **Close it first** closes the
desk's earlier game when you start another there, and never a game streamed to a device.
