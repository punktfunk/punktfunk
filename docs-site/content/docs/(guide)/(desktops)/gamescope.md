---
title: Steam Game Mode
description: Stream Steam's Game Mode from Bazzite, SteamOS or another Linux PC, get HDR, and fix it when it doesn't work.
---

Game Mode is Steam's full-screen interface for a controller on Bazzite, SteamOS, Nobara and similar
systems. It runs in **gamescope**, a program that gives a game a display of its own. The host can
stream both: the whole Game Mode, or on any Linux desktop
[one game in a gamescope of its own](/docs/virtual-displays#dedicated-game-sessions).

You need **gamescope 3.16.22 or newer**, or 3.16.23 for Steam's Quick Access Menu. HDR needs
[Punktfunk's build of it](#hdr-on-gamescope), which most host packages install.

## What works

- Each device gets Game Mode at its own resolution and refresh rate.
- The library on your device shows a **Game Mode** tile beside **Desktop**, if the PC has a Game Mode.
- When you choose **Switch to Desktop**, the stream shows the desktop, and it goes back with you.
  On the desktop, streams above 60 Hz need Plasma 6.6 or newer. SteamOS 3.8 has Plasma 6.4.
- Controllers work. A Steam Deck controller stays one if you join the
  [`punktfunk` group](#the-punktfunk-group).

## Set it up [#start-the-host]

1. Install the host with the guide for [Bazzite](/docs/bazzite) or [SteamOS](/docs/steamos-host).
   They also start it. On another system, follow [its own guide](/docs/install), then run:

   ```sh
   systemctl --user enable --now punktfunk-host
   ```

2. Join the [`punktfunk` group](#the-punktfunk-group) and restart the computer.
3. Open the [web console](/docs/web-console) and [pair a device](/docs/pairing).

You don't have to change `host.env`, the host's settings file. For a PC without a monitor, see
[A headless, always-on host](/docs/running-as-a-service#a-headless-always-on-host).

### The `punktfunk` group

```sh
sudo usermod -aG punktfunk "$USER"
```

Without this group, a Steam Deck controller arrives as an Xbox 360 controller, and the host can't
restart the login screen when Game Mode doesn't come back after a stream. Members can connect virtual
USB devices to the PC, so join only on a PC you trust. The [guided installer](/docs/install) adds you
unless you pass `--no-punktfunk-group`.

## What happens when you connect [#how-the-host-gets-a-gamescope]

The host picks one of three ways to show a stream. To see which one it picked, run
`journalctl --user -u punktfunk-host | grep 'gamescope sub-mode'`.

| In the log | When | What happens |
|---|---|---|
| **Managed** | The PC has a Game Mode. | The host closes Game Mode, and any Steam on the desktop, and starts Game Mode again at your device's resolution. The PC's own screen goes dark until you disconnect. |
| **Spawn** | The PC has no Game Mode, or you started a game from the library. | The host opens a gamescope of its own for the game. |
| **Attach** | gamescope is already running, and the PC has no Game Mode of its own. | The host streams that gamescope as it is, at its own resolution, and never closes it. The stream is SDR. |

On a PC with a Game Mode, you can make the host pick the first one every time: turn on **Force managed
mode** under **Host** → **Game Mode** in the web console.

**A PC with no display connected:** the host starts Game Mode this way itself, about ten minutes after
it starts and before any device connects. The first connect then finds Steam running and doesn't wait
for it to restart. A PC that had a display connected in the last 30 days keeps its own Game Mode until
a device connects.

**Your other monitors:** with **Your monitors while streaming** on
[**Turn off**](/docs/virtual-displays#topology), the host also turns them off for the stream. It can't
do that on a GNOME desktop.

**To see Game Mode exactly as your TV shows it**, stream the TV itself: on the console's **Displays**
page, click **Stream this monitor** beside it. The PC's screen then stays on, and nothing restarts. See
[Stream a real monitor](/docs/stream-a-monitor).

## HDR on gamescope

HDR needs `punktfunk-gamescope`, Punktfunk's build of gamescope. It installs beside your system's
gamescope and doesn't replace it.

| System | How to get it |
|---|---|
| Bazzite, Fedora Atomic | Part of the host. To update it: `punktfunk-sysext update` |
| Fedora, Nobara | Comes with the host. If it's missing: `sudo dnf install punktfunk-gamescope` |
| Debian 13, Ubuntu 26.04 | Comes with the host. If it's missing: `sudo apt install punktfunk-gamescope` |
| Arch | Comes with the host |
| SteamOS | The [host's installer](/docs/steamos-host) builds it |
| NixOS | On by default: `services.punktfunk.host.gamescopeHdr` |
| openSUSE, anything else | In Punktfunk's source code, run `bash packaging/gamescope/build-punktfunk-gamescope.sh` |

If you added it yourself, restart the host. The host uses it for every Game Mode and game that it
starts, but not for a gamescope that was already running. It gives you more than HDR:

| | `punktfunk-gamescope` | Your system's gamescope |
|---|---|---|
| HDR | Yes | No. HDR games stream in SDR. |
| Resolutions and refresh rates in Steam | Those of your device | One refresh rate and no resolutions |
| Resizing the app's window during a stream, with [Match window](/docs/client-settings#video) on | The game takes the new size and keeps running | The stream keeps the size it started with |
| Size of Steam's interface | [Fits your device's screen](/docs/virtual-displays#persistent-scaling) | The same on every device |
| Performance overlay | In the stream | Missing in the stream |
| Keyboard layout | The host's layout | Always US |
| Mouse pointer | No extra work | Takes extra time on the graphics card |

What else HDR needs, and what to check when a stream is SDR, is on [HDR](/docs/hdr#linux--gamescope).

## Settings

These are under **Host** → **Game Mode** in the web console. Most of them are advanced settings. A
change applies from the next stream.

| Setting | Default | What it does |
|---|---|---|
| **Game Mode HDR** | On | Turn it off to stream Game Mode in SDR always. |
| **VR game on the host's screen** | Off | While you stream a VR game, Game Mode also shows it on the PC's TV or monitor. |
| **Mouse speed** | 100 % | How fast a mouse moves the pointer and the camera. It takes effect at once. See [Pointer speed](/docs/input#pointer-speed). |
| **Adaptive sync** | On | Game Mode shows each frame as soon as the game draws it. It needs `punktfunk-gamescope`. |
| **Extra refresh rates** | None | Adds rates to Steam's menu, such as `60, 90, 120`. It needs `punktfunk-gamescope`. |
| **Startup splash** | On | Shows a picture while a game starts. |
| **Per-session isolation** | On | Gives each stream its own input and sound, when the host opens a gamescope for it. |
| **Grab the cursor** | Off | Locks the mouse pointer in the game. Menus that need a free pointer can stop working. |
| **Use Punktfunk's gamescope** | Auto | Runs Game Mode in `punktfunk-gamescope`. **Auto** does this only when needed. |
| **Follow mode switches** | Auto | Keeps the stream when the PC switches between Game Mode and the desktop. **Auto** turns it on if the PC has a Game Mode. |
| **Game frame limit** (under **Video**) | 0, no limit | Limits how fast the game draws, not the stream. |

## Known limits

- **Two devices at once:** a PC has only one Game Mode. When a second device with another resolution
  connects, the host restarts Game Mode at that device's resolution, which interrupts the first stream.
  To play on two devices together, choose
  [**Shares the screen**](/docs/virtual-displays#a-second-device-connects).
- **Touch:** only one finger works, as the pointer: [touch modes](/docs/input#touch-modes).
- **Mouse:** it always stays inside the stream, whichever [mouse mode](/docs/input#mouse-modes) you
  chose. Your choice counts again on the desktop.
- **Clipboard:** it carries [text only](/docs/clipboard).
- **Steam's normal window** (the **Steam** tile) fills the screen only with gamescope 3.17.1 or newer
  and **Startup splash** on. Its close button hides it, and you then see the splash. Open the **Steam**
  tile again to bring it back.
- **The performance overlay** needs MangoHud on the host. In Game Mode, turn it on in the Quick Access
  Menu. Elsewhere, press Right Shift+F12. If nothing happens, hold the keys a little longer.
- **The Quick Access Menu's performance page** exists only on a PC with a Game Mode. Adding `-steamos3`
  to a [launch command](/docs/game-library#adding-a-game-by-hand) brings it to other PCs, but Steam can
  then update itself and download some games again each time you switch.

## Play from a gamescope of your own

You can run the Punktfunk app on the host itself, inside a gamescope that you started. The host is then
called **This device** in the app, and games open right there, without a stream. See
[Play on this device](/docs/play-on-this-device).

## Troubleshooting

### The PC's screen stays dark after a stream

Game Mode didn't come back. The host tries again after 25 seconds, and then restarts the login screen.
It can do that only if you are in the [`punktfunk` group](#the-punktfunk-group). To get the screen back
now, run:

```sh
sudo systemctl restart display-manager.service
```

If it keeps happening, set `PUNKTFUNK_RECOVER_SESSION_CMD` in [`host.env`](/docs/configuration) to a
command that starts your session. The host runs it when everything else failed.

### The stream is black, or has the resolution of the PC's own screen [#the-stream-is-black-on-connect-or-stuck-at-the-boxs-resolution]

The host streamed the PC's own screen instead of a display for your device.

1. In the console, open **Displays**. If a screen says **Streamed to devices**, click that button.
2. Open `~/.config/punktfunk/host.env`. Delete any line that starts with `PUNKTFUNK_GAMESCOPE_ATTACH` or
   `PUNKTFUNK_GAMESCOPE_NODE`, then run `systemctl --user restart punktfunk-host`.
3. If the host's log says `managed takeover unavailable`, the same line gives the reason.

### The host log says "the session did not start at the mode we asked for"

A file in `/etc/gamescope-session-plus/sessions.d/` sets `GAMESCOPE_BIN` or `GAMESCOPECMD`. Remove that
line.
