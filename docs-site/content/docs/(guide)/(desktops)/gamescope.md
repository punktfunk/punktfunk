---
title: Steam / gamescope
description: Stream Steam's Game Mode from a gamescope box — how the host gets a gamescope, the patched build for HDR, and the limits.
---

Stream Steam's **Game Mode**: the gamescope session on Bazzite, SteamOS, Nobara or any distro that
runs one. Install the host first: [Bazzite](/docs/bazzite) or [SteamOS (Host)](/docs/steamos-host).

## What works

- Each client gets Game Mode at its own resolution and refresh rate (managed and bare spawn,
  [below](#how-the-host-gets-a-gamescope)).
- On a box with Game Mode (Bazzite, SteamOS, Nobara), the stream follows **Switch to Desktop** and
  back without a reconnect. On other boxes, turn on **Follow mode switches** in the console
  (`PUNKTFUNK_SESSION_WATCH=1`). Mouse mode, window resizing, the clipboard, the pen and the
  separate cursor follow the switch too. On the desktop the stream runs at 60 Hz unless KWin is
  6.6 or newer ([KDE](/docs/kde#known-limits)), and SteamOS 3.8 ships KWin 6.4. Game Mode keeps
  your client's refresh rate.
- Controllers, including a virtual Steam Deck controller when you are in the
  [`punktfunk` group](#the-punktfunk-group).
- With [`punktfunk-gamescope`](#hdr-on-gamescope): HDR, the real resolution and refresh rate in
  Steam, Steam's interface [sized for your device's screen](/docs/virtual-displays#persistent-scaling),
  the performance overlay, and your keyboard layout.

## The Game Mode tile

On a host that runs a gamescope session, such as SteamOS, Bazzite, Nobara or CachyOS with
gamescope-session, the library shows a **Game Mode** tile beside **Desktop**. It streams Steam's
gamepad interface on a screen of its own, at your device's resolution and refresh rate, the way a
[managed or bare-spawn session](#how-the-host-gets-a-gamescope) does. A box that has gamescope
installed but no gamescope session shows no tile.

## Play from a gamescope of your own

Run the Punktfunk app inside a gamescope you started yourself, such as a kiosk session on the box
that runs the host. The host's card reads **This device**, and a game you start from its library
opens in that gamescope, with no stream. The app lets go of your controllers while the game plays
and takes them back when it ends. See [Play on this device](/docs/play-on-this-device).

A gamescope that isn't Steam's Game Mode shows every window, so the game doesn't need a Steam
entry. In Steam's Game Mode, every game starts through Steam: see
[Steam's Game Mode](/docs/play-on-this-device#steams-game-mode).

## host.env

Nothing is required: the host finds gamescope from your live session. The gamescope settings in
[Configuration](/docs/configuration) only force a [mode](#how-the-host-gets-a-gamescope).

## Start the host

The [Bazzite](/docs/bazzite) and [SteamOS](/docs/steamos-host) guides enable the host for you. On
any other distro with a gamescope session:

```sh
systemctl --user enable --now punktfunk-host
```

Then open [the web console](/docs/web-console) to pair a client.

## Headless session

Managed and bare-spawn sessions already run gamescope with no screen. For a box that boots into
Game Mode with nobody at it, see
[A headless, always-on host](/docs/running-as-a-service#a-headless-always-on-host).

With no display connected, the host takes Game Mode over about ten minutes after it starts, before
any device connects. The first connect then finds Steam running and doesn't wait for it to
restart. A box that had a display connected in the last 30 days keeps its own Game Mode until a
device connects.

## How the host gets a gamescope

The host picks one of three modes per session and logs it:
`journalctl --user -u punktfunk-host | grep 'gamescope sub-mode'`.

| Mode | When | What happens |
|---|---|---|
| **Managed** | Default on a box with a gamescope session (Bazzite, SteamOS, Nobara). To force it, turn on **Force managed mode** in the console (`PUNKTFUNK_GAMESCOPE_MANAGED=1`). | The host takes over Game Mode and starts it again with no screen, at the client's resolution and refresh rate. A Steam running on the desktop is shut down to free it. The box's own screen goes dark; the box gets its session back after you disconnect. |
| **Attach** | A gamescope already runs on a box without a gamescope session, or `host.env` sets `PUNKTFUNK_GAMESCOPE_ATTACH=1`. | The host streams the running gamescope and never stops it. On a box with a monitor, the client sees that monitor at its resolution instead of getting a screen of its own. Only a headless box on its own autologin session restarts at the client's resolution. |
| **Bare spawn** | No gamescope session and none running, or a [dedicated game session](/docs/virtual-displays#dedicated-game-sessions). | The host starts its own gamescope with no screen, at the client's mode, running the launched game. A Steam title [closes the Steam on the desktop](/docs/virtual-displays#dedicated-game-sessions) first. |

### Nobara and other autologin display managers

When a display manager logs straight into Game Mode, the managed takeover pauses that session for
the stream instead of stopping it. The display manager keeps running, and **Switch to Desktop**
still works while you stream. A reboot clears the pause.

If the box's screen is still dark 25 seconds after the host hands the box back, the host restarts
the session, then the display manager. Restarting the display manager needs the
[`punktfunk` group](#the-punktfunk-group). If both fail, the host runs
`PUNKTFUNK_RECOVER_SESSION_CMD`, if you set one.

### The `punktfunk` group

Join the `punktfunk` group on any box you stream Game Mode from, then restart the computer:

```sh
sudo usermod -aG punktfunk "$USER"
```

Without it, the virtual Steam Deck controller arrives as an Xbox 360 controller, and the host
can't restart a display manager that fails to come back. The package creates the group with no
members. Its members can attach emulated USB devices, so join it only on a machine you trust. The
guided installer adds you by default; `--no-punktfunk-group` skips that.

## Stream the screen the box is already driving

To stream Game Mode exactly as the TV shows it, open **Displays** in the console and click
**Stream this monitor** on that screen, or set `PUNKTFUNK_CAPTURE_MONITOR=HDMI-A-1` (the names come
from `punktfunk-host list-monitors`). Nothing is stopped or restarted, and the screen keeps its own
resolution. A headless gamescope has no screen to list. See
[Stream a real monitor instead](/docs/stream-a-monitor).

With **Your monitors while streaming** set to **Turn off**, managed and bare-spawn sessions switch
the box's screen off for the stream and back on afterwards. On a GNOME desktop the host can't
switch it off, and the log says so. An attached session streams that screen, so it stays on.

## HDR on gamescope

A stock gamescope captures 8-bit SDR: it tone-maps HDR games down, correctly, before the host sees
them. A 10-bit HDR stream needs `punktfunk-gamescope`, which is gamescope with Punktfunk's capture
patches. The host packages install it under its own name and leave the system gamescope in place.

| System | How to get it |
|---|---|
| Bazzite, Fedora Atomic | In the Punktfunk sysext: `punktfunk-sysext update`. |
| Fedora, Nobara, other RPM systems | Installed with the host. If it's missing: `sudo dnf install punktfunk-gamescope`. |
| Debian 13, Ubuntu 26.04 | Installed with the host. If it's missing: `sudo apt install punktfunk-gamescope`. |
| Ubuntu 24.04 | Not available: its wayland is too old. Build from source or upgrade. |
| Arch | Installed with the host. |
| SteamOS | Built by the Steam Deck installer (`scripts/steamdeck/install.sh`, `update.sh`). |
| NixOS | `services.punktfunk.host.gamescopeHdr` (on by default). |
| Anything else | `bash packaging/gamescope/build-punktfunk-gamescope.sh` in the source tree. |

**Restart the host after installing it:** the host checks the gamescope binary once, at startup.
The log then says `using the punktfunk build (10-bit HDR capture available)` instead of
`gamescope has no +pfhdr marker`.

HDR is on by default once the build is installed. Turn off **Game Mode HDR** in the console
(`PUNKTFUNK_GAMESCOPE_HDR=0`) to force SDR. `PUNKTFUNK_GAMESCOPE_BIN` picks one binary; when it is
unset, the host prefers `punktfunk-gamescope` over `gamescope`.

The build only reaches sessions the host starts: managed and bare spawn. An attached session runs
the distro's gamescope, so it streams SDR and the host draws the pointer. The rest of the HDR
chain, and what to check when a stream comes out SDR, is on [HDR](/docs/hdr#linux--gamescope).

## Known limits

- **It needs gamescope 3.16.22 or newer**: with older versions, capture can freeze against
  PipeWire 1.6 or newer. The Steam overlay (Quick Access Menu) needs **3.16.23**. The host logs the
  version it found.
- **On a stock gamescope, Steam shows one refresh rate and no resolutions** (60 Hz if the launch
  lost its flag). Games that pace themselves to the display stay at that rate, though the stream
  runs at the client's rate. `punktfunk-gamescope` reports the real mode, and with it
  **Extra refresh rates** in the console (`PUNKTFUNK_GAMESCOPE_REFRESH_RATES=60,90,120`) adds
  rates to Steam's menu.
- **The performance overlay** (mangoapp) reaches the stream only with `punktfunk-gamescope`.
  A gamescope the host starts runs it, hidden at first, when mangoapp is installed. In Steam's
  Big Picture on a box with Game Mode (Steam Deck, Bazzite's Deck image), turn it on from the Quick
  Access Menu. Outside Big Picture, Steam's desktop window included, press MangoHud's toggle key
  (Right Shift+F12, or `toggle_hud` in your MangoHud.conf). MangoHud 0.8.4 and older miss a quick
  tap, so hold the keys.
- **The Quick Access Menu's performance section** (overlay levels, frame cap, VRR switch) is there
  on a box with Game Mode. On a desktop box the menu has Steam's own frame counter instead. To get
  the section there, put `-steamos3` in a title's
  [launch command](/docs/game-library#adding-a-game-by-hand), such as
  `steam -steamos3 steam://open/bigpicture`. Steam then changes its update channel for the stream,
  so it can reinstall itself, and some games can download again, each time you switch.
- **Steam's desktop window** fills the screen only with gamescope 3.17.1 or newer and **Startup
  splash** on in the console (`PUNKTFUNK_GAMESCOPE_SPLASH`, on by default). Otherwise it keeps the
  size it last had on the box's desktop. Its close button hides it while Steam keeps running, and
  the stream shows the splash: open the **Steam** tile again to bring it back. On a stock gamescope
  its menus can close as soon as they open.
- **The keyboard types US layout** on a stock gamescope, whatever the box uses.
- **The pointer costs a full-frame pass** on a stock gamescope, because the host draws it.
  `punktfunk-gamescope` paints it itself.
- **Touch is a single-finger pointer**: taps and drags work, pinch doesn't. The trackpad and pointer
  [touch modes](/docs/input#touch-modes) are unaffected.
- **The mouse stays captured**, whichever [mouse mode](/docs/input#mouse-modes) you picked. On a
  box with Game Mode, your mode applies after **Switch to Desktop**.
- **The [clipboard](/docs/clipboard) carries text only**: gamescope keeps one plain-text
  clipboard.

To stream the Plasma desktop of a Steam box instead, see [KDE Plasma](/docs/kde).

## Troubleshooting

### The host log says "the session did not start at the mode we asked for"

A file in `/etc/gamescope-session-plus/sessions.d/` overrides `GAMESCOPE_BIN` or sets
`GAMESCOPECMD`. Remove that line.

### The box's screen stays dark after a stream

The host couldn't hand the box back. Join the [`punktfunk` group](#the-punktfunk-group), or set
`PUNKTFUNK_RECOVER_SESSION_CMD`. To get the screen back now, run
`sudo systemctl restart display-manager.service`.

### The stream is black on connect, or stuck at the box's resolution

The host streamed the box's own screen at that screen's mode instead of starting a session at
your device's mode. Check `journalctl --user -u punktfunk-host | grep 'gamescope sub-mode'`.

1. If a screen under **Displays** reads **Streamed to devices**, click that button to clear it.
2. If `~/.config/punktfunk/host.env` sets `PUNKTFUNK_GAMESCOPE_ATTACH`, delete that line, and any
   `PUNKTFUNK_GAMESCOPE_NODE` line, then `systemctl --user restart punktfunk-host`.
3. If the log says `managed takeover unavailable`, the reason is on the same line.
