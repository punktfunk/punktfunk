---
title: Steam / gamescope
description: Stream Steam Gaming Mode from a gamescope box — how the host gets a gamescope, the patched build for HDR, and the limits.
---

Stream Steam **Gaming Mode**: the gamescope session on Bazzite, SteamOS, Nobara or any distro that
runs one. Install the host first: [Bazzite](/docs/bazzite) or [SteamOS (Host)](/docs/steamos-host).

## What works

- Each client gets Gaming Mode at its own resolution and refresh rate (managed and bare spawn,
  [below](#how-the-host-gets-a-gamescope)).
- On a box with Steam Gaming Mode (Bazzite, SteamOS, Nobara) it follows **Switch to Desktop**
  and back mid-stream, with no reconnect. Elsewhere, turn on **Follow mode switches** in the
  console (`PUNKTFUNK_SESSION_WATCH=1`). The desktop streams at 60 Hz until its KWin reaches 6.6
  ([KDE](/docs/kde#known-limits)); SteamOS 3.8 ships 6.4. Gaming Mode keeps your client's refresh
  rate.
- Controllers, including a virtual Steam Deck pad when you are in the
  [`punktfunk` group](#the-punktfunk-group).
- With [`punktfunk-gamescope`](#hdr-on-gamescope): HDR, the real resolution and refresh rate in
  Steam, Steam's interface [sized for your device's screen](/docs/virtual-displays#persistent-scaling),
  the performance overlay, and your keyboard layout.

## The Game Mode tile

On a host that runs a gamescope session, such as SteamOS, Bazzite, Nobara or CachyOS with
gamescope-session, the library shows a **Game Mode** tile beside **Desktop**. It streams Steam's
gamepad interface on a screen of its own, at your device's resolution and refresh rate, the way a
[managed or bare-spawn session](#how-the-host-gets-a-gamescope) does. A desktop that only has
gamescope installed shows no tile.

## Play from a gamescope of your own

Run the Punktfunk app inside a gamescope you started yourself, such as a kiosk session on the box
that runs the host. The host's card reads **This device**, and a game you start from its library
opens in that gamescope with no stream. The app lets go of your controllers while the game plays
and is back on the title when it ends. See [Play on this device](/docs/play-on-this-device).

A gamescope that isn't Steam's Game Mode shows every window, so the game needs no Steam entry. In
Steam's Game Mode every game starts through Steam:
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
Gaming Mode with nobody at it, see
[A headless, always-on host](/docs/running-as-a-service#a-headless-always-on-host).

## How the host gets a gamescope

The host picks one of three modes per session and logs it:
`journalctl --user -u punktfunk-host | grep 'gamescope sub-mode'`.

| Mode | When | What happens |
|---|---|---|
| **Managed** | Default on a box with a gamescope session (Bazzite, SteamOS, Nobara). Force it with `PUNKTFUNK_GAMESCOPE_MANAGED=1`. | The host takes Gaming Mode over and relaunches it headless at the client's resolution and refresh. A Steam running on the desktop is shut down to free it. Your screens drop out; the box gets its session back after you disconnect. |
| **Attach** | A gamescope already runs on a box without a gamescope session, or `host.env` sets `PUNKTFUNK_GAMESCOPE_ATTACH=1`. | The host streams the running gamescope and never stops it. A box with a monitor serves a mirror of it at the monitor's resolution, not a display of the client's own; only a headless box on its own autologin session restarts at the client's resolution. |
| **Bare spawn** | No gamescope session and none running, or a [dedicated game session](/docs/virtual-displays#dedicated-game-sessions). | The host starts its own headless gamescope at the client's mode, running the launched game. Nothing on the box is touched. |

### Nobara and other autologin display managers

When a display manager autologs into Gaming Mode, the managed takeover idles that session for the
stream instead of stopping it. The display manager keeps running, and **Switch to Desktop** still
works while you stream. A reboot undoes it.

If nothing lights the box's screen 25 seconds after the host hands it back, the host restarts the
session, then the display manager. The display manager restart needs the
[`punktfunk` group](#the-punktfunk-group). If both fail, the host runs
`PUNKTFUNK_RECOVER_SESSION_CMD` when you set one.

### The `punktfunk` group

Join the `punktfunk` group on any box you stream Gaming Mode from, then restart the computer:

```sh
sudo usermod -aG punktfunk "$USER"
```

Without it the virtual Steam Deck pad arrives as an Xbox 360 controller, and the host can't restart
a display manager that fails to come back. The package creates the group empty: it can attach
emulated USB devices, so join it only on a machine you trust. The guided installer joins you by
default; `--no-punktfunk-group` opts out.

## Stream the screen the box is already driving

To stream Gaming Mode exactly as the TV shows it, pick that screen under **Displays** →
**Stream this monitor** in the console, or set `PUNKTFUNK_CAPTURE_MONITOR=HDMI-A-1` (names from
`punktfunk-host list-monitors`). Nothing is stopped or relaunched and no mode is imposed. A headless
gamescope has no screen to list. See
[Stream a real monitor instead](/docs/stream-a-monitor).

With **Your monitors while streaming** → **Turn off**, managed and bare-spawn sessions switch the
box's screen off for the stream and back on after. GNOME can't be asked to, and the log says so.
Attach streams that screen, so it stays on.

## HDR on gamescope

A stock gamescope captures 8-bit SDR: it tone-maps HDR games down, correctly, before the host sees
them. A 10-bit HDR stream needs `punktfunk-gamescope`, gamescope plus Punktfunk's capture
patches. The host packages install it under its own name; your Gaming Mode keeps the system
gamescope.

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

HDR is on by default once the build is present; **Game Mode HDR** in the console
(`PUNKTFUNK_GAMESCOPE_HDR=0`) forces SDR. `PUNKTFUNK_GAMESCOPE_BIN` picks one binary; unset, the
host prefers `punktfunk-gamescope` over `gamescope`.

The build only reaches sessions the host starts: managed and bare spawn. An attached session runs
the distro's gamescope, so it streams SDR and the host draws the pointer. The rest of the HDR
chain, and what to check when a stream comes out SDR, is on [HDR](/docs/hdr#linux--gamescope).

## Known limits

- **gamescope 3.16.22 or newer**; below it capture can deadlock against PipeWire 1.6. The Steam
  overlay (Quick Access Menu) needs **3.16.23**. The host logs the version it found.
- **On a stock gamescope, Steam shows one refresh rate and no resolutions** — 60 Hz if the launch
  lost its flag — and games that pace to the display hold there, though the stream runs at the
  client's rate. `punktfunk-gamescope` reports the real mode;
  `PUNKTFUNK_GAMESCOPE_REFRESH_RATES=60,90,120` adds rates to Steam's menu.
- **The performance overlay** (mangoapp) reaches the stream only with `punktfunk-gamescope`.
  A gamescope the host starts runs it when mangoapp is installed, hidden at first. In Steam,
  the Quick Access Menu shows it; elsewhere, MangoHud's toggle key does (Right Shift+F12, or
  `toggle_hud` in your MangoHud.conf). MangoHud 0.8.4 and older miss a quick tap: hold the keys.
- **The keyboard types US layout** on a stock gamescope, whatever the box uses.
- **The pointer costs a full-frame pass** on a stock gamescope, because the host draws it.
  `punktfunk-gamescope` paints it itself.
- **Touch is a single-finger pointer**: taps and drags work, pinch doesn't. The trackpad and pointer
  [touch modes](/docs/input#touch-modes) are unaffected.
- **Desktop [mouse mode](/docs/input#mouse-modes) is unavailable**; the mouse stays captured.
- **The [clipboard](/docs/clipboard) carries text only**: gamescope keeps one plain-text
  clipboard.

To stream the Plasma desktop of a Steam box instead, see [KDE Plasma](/docs/kde).

## Troubleshooting

### The host log says "the session did not start at the mode we asked for"

A file in `/etc/gamescope-session-plus/sessions.d/` overrides `GAMESCOPE_BIN` or sets
`GAMESCOPECMD`. Remove that line.

### The box's screen stays dark after a stream

The hand-back failed. Join the [`punktfunk` group](#the-punktfunk-group), or set
`PUNKTFUNK_RECOVER_SESSION_CMD`. To get the screen back now:
`sudo systemctl restart display-manager.service`.

### The stream is black on connect, or stuck at the box's resolution

The session streamed the box's own screen at its own mode. Check
`journalctl --user -u punktfunk-host | grep 'gamescope sub-mode'`.

1. Under **Displays**, click **Stream this monitor** on the streamed screen again to clear it.
2. If `~/.config/punktfunk/host.env` sets `PUNKTFUNK_GAMESCOPE_ATTACH`, delete that line, and any
   `PUNKTFUNK_GAMESCOPE_NODE` line, then `systemctl --user restart punktfunk-host`.
3. If the log says `managed takeover unavailable`, the reason is on the same line.
