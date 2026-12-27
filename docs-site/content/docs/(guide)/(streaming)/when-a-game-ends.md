---
title: When a game ends
description: What happens to your game and your screen when you quit the game, end the stream or lose the connection, and the settings that change it.
---

If you change nothing, your game keeps running on the host until you quit it, also while nobody
streams it:

| What you do | Your game | Your stream |
|---|---|---|
| Quit the game | It is over. | It ends, and the app goes back to its library. |
| End the stream | It keeps running on the host. | It is over. |
| Lose the connection, or [switch apps on a phone](#switch-apps-on-a-phone-or-tablet) | It keeps running on the host. | Connect again to play on. |

To go back to a game you left, pick it in the **Running** row at the top of that host's library. To
close it, use [**End game**](/docs/game-library#ending-a-game).

**A SteamOS, Bazzite or other PC in Steam's Game Mode is different.** When you end the stream, the PC
goes back to its own Game Mode, and that closes the game. Save before you end the stream.

## Change what happens [#when-a-game-ends-and-when-a-session-does]

The settings are in the web console under **Host → Session**. They act only on games the host
started for a stream, never on one you started yourself.

| Setting | Options (default first) |
|---|---|
| **When the game exits** | **End the stream**: the app returns to its library · **Keep streaming** |
| **When the stream ends** | **Leave it running** · **Close it on Stop**: the game closes when you end the stream, but not when the connection drops · **Always close it**: a dropped connection closes the game too, after the reconnect window |
| **When you launch another game** | **Leave it running** · **Close it first**: only a game this device started earlier |
| **Reconnect window** (shown with **Always close it**) | 300 s (10 s to 24 h): how long you have to reconnect before the game closes. **Home** shows the countdown and **End now**. |

- **Closing a game** works like its window's close button. A game that hasn't quit after 10 seconds
  is forced to. Unsaved progress is lost.
- **Disconnect, keep the game running** in the
  [quick actions](/docs/shortcuts#the-quick-action-dial) counts as a dropped connection here, so
  **Close it on Stop** leaves the game alone.
- **Give a game you added by hand** an executable path, an install folder or a process name, so that
  the host can tell when it exits and can close it
  ([Adding a game by hand](/docs/game-library#adding-a-game-by-hand)).
- **Scripts** can react to `game.running` and `game.exited`: see [Automation](/docs/automation).

How long the host keeps an empty *screen* after you disconnect is a separate setting:
[After a device disconnects](/docs/virtual-displays#keep-alive).

## Switch apps on a phone or tablet

Leaving the app on an iPhone, iPad, Apple Vision Pro, Android phone or tablet ends the stream,
unless **Stream in background** is on. The host treats it as a dropped connection. When you come
back within 30 minutes, the app connects again by itself:

- A game you launched goes on where it was. If it quit in the meantime, the app doesn't start it
  again; it goes back to the library you launched it from.
- **Cancel** stops the app from connecting.
- A stream you ended yourself stays ended.

## On a Linux host, a game keeps its own screen [#on-gamescope-a-game-left-running-keeps-its-screen]

On a Linux host with gamescope installed, a game from the library opens on a screen of its own that
only your device sees ([Dedicated game sessions](/docs/virtual-displays#dedicated-game-sessions)).
The game can't run without that screen, so the host keeps the screen for as long as the game you
left is running:

| | **Leave it running** | **Close it on Stop** | **Always close it** |
|---|---|---|---|
| You end the stream, or choose **Sleep host** | the game and its screen stay | both close at once | both close at once |
| The connection drops, or the host goes to sleep by itself | the game and its screen stay | the game and its screen stay | both close when the reconnect window or the **Keep for** time runs out |

What you notice at the PC while such a game runs:

- **Your monitors come back on**, if they are set to **Turn off** while you stream: at once when you
  ended the stream, and after the **Keep for** time (at least 10 seconds) when the connection
  dropped. They go dark again when you return to the game.
- **Steam opens on the game's screen, not on your desktop**, if the game is a Steam game. To use
  Steam at the PC, close the game first.
- **To close the game and its screen** from the web console, open **Displays**, find the screen under
  **Screens** (it reads **Kept until released**) and click **Release**.

When the game is over, its screen closes. A screen that was started for Steam stays for the **Keep
for** time first, at least 10 seconds. If you ended the stream, it is always 10 seconds.

### When the game closes anyway

- **The PC was in Steam's Game Mode.** It returns to Game Mode when you end the stream, and that
  closes the game. After a dropped connection the game stays, and Game Mode comes back once the game
  is over.
- **The device may no longer play here.** You unpaired it, a guest's time is up, or the profile it
  plays as was removed or locked.
- **The next stream can't use its screen.** Another profile starts a Steam game, a stream needs
  Steam's Game Mode, or a stream asks for another resolution or refresh rate and the gamescope can't
  change them.
- **The game was the second one on its screen.** With **Leave it running**, a game you launch while
  another still runs there starts next to it. If the first one isn't a Steam game, the screen closes
  when the first game ends, and the second game ends with it.

### When only the Keep for time counts

The host keeps a screen for a game it can see: a Steam game, also one you started inside Big
Picture, or any other game a paired device launched from the library. For anything else on that
screen, the **Keep for** time alone decides. Ending the stream closes the screen at once, and a
dropped connection closes it when the time runs out. That applies to:

- a Steam game that is still loading or updating
- Big Picture with no game running, or a launcher you opened
- Steam's Game Mode, when the host streams that itself

With **Keep until released**, none of this section applies: the screen, the game on it and your dark
monitors stay as they are until you release the screen. A game on your ordinary desktop (KDE
Plasma, GNOME, Sway) isn't affected either.

## At the desk

A game started on the host's own screen with [Play on this device](/docs/play-on-this-device) has
no stream, so **When the game exits**, **When the stream ends** and the **Reconnect window** don't
act on it. It runs until you quit it or [end it](/docs/game-library#ending-a-game).

**When you launch another game** acts among the games at the desk. **Close it first** closes the
desk's earlier game when you start another there, and never a game streamed to a device.
