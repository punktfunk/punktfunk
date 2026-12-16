---
title: Picture & session
description: Fixes for a stream that connects with the wrong picture — black screen, rhythmic freezes, stutter, Game Mode and games on the wrong monitor.
---

Fixes for a stream that connects but shows the wrong picture.

## Linux

### Black screen / no picture, but the client connects

The host can't capture this session. Check:

- You're logged into a Wayland session, not X11. Pick it on the login screen.
- Your desktop is new enough: [Requirements → Desktop](/docs/requirements#desktop).
- `host.env` has no `PUNKTFUNK_COMPOSITOR` line, or the line names the desktop you're running. The
  host finds the running desktop by itself; the line pins it to one, even while another runs.
- Hyprland with `ecosystem.enforce_permissions` on: grant the host
  ([Hyprland → Permission system](/docs/hyprland#permission-system)).

### Capture fails: "Session creation inhibited" (GNOME)

A locked GNOME session blocks capture. Turn the lock off:
[GNOME → Do not lock the session](/docs/gnome#do-not-lock-the-session).

### Games from my library open on a physical monitor, not on the stream (Hyprland / sway / niri)

A new window opens on the focused monitor, and something took focus from the stream: a click on a
physical monitor, or a launcher (Steam Big Picture, Heroic) that opens the game window later.

- Leave the host's keyboard and mouse alone until the game is up.
- Set **Displays** → **Customize** → **Your monitors while streaming** → **Turn off**. Every window
  then lands on the stream.
- Or give each launch its own session: **Displays** → **Dedicated game sessions** → **Dedicated**
  (needs `gamescope`; see [Dedicated game sessions](/docs/virtual-displays#dedicated-game-sessions)).

### Game Mode: black screen on connect, or the stream is stuck at the box's resolution

A monitor was picked with **Displays** → **Stream this monitor**, or `host.env` sets
`PUNKTFUNK_GAMESCOPE_ATTACH`, so the host mirrors the machine's own screen instead of taking over the
session. [gamescope → Troubleshooting](/docs/gamescope#the-stream-is-black-on-connect-or-stuck-at-the-boxs-resolution)
has the checks and the fix.

## Windows

### Black screen with sound (Windows)

The virtual display driver isn't answering, isn't installed, or doesn't match the host. The console's
**Troubleshooting** page says which under **Virtual display driver**.

- Not answering: run `punktfunk-host service restart` from an elevated PowerShell. RivaTuner
  Statistics Server (MSI Afterburner) is a known cause; close it before you connect again.
- Missing or out of date: reinstall the host. Setup brings the matching driver.

### Stutter while NVIDIA Instant Replay is on (Windows)

Instant Replay records with the same NVENC encoder as the stream, and NVENC doesn't put the stream
first, so the stream's frames wait behind Instant Replay's. The console's **Troubleshooting** page
shows this under **Video encoder sharing**.

- By default (**Auto**), the host pauses Instant Replay once a stream falls behind while another app
  is encoding, and turns it back on when the last stream ends. Set **Host** → **Pause Instant
  Replay** to **On** to pause it for every stream, or **Off** to leave it alone.
- Or press Alt+Shift+F10 before you connect, or turn Instant Replay off in the NVIDIA App overlay.

### The picture freezes for a moment, over and over (Windows)

Freezes on a steady rhythm come from a display or the graphics driver, not from the network. While
they happen, **Capture health** in the session's **Details** on **Home** reads `stalled`.

Search the log on the console's **Troubleshooting** page for `capture stalls repeat`. The line
names the cause and what to do:

- **…coincide with Windows monitor hot-plug events**: a display, or its cable, switch or AV
  receiver, keeps re-checking its connection. Turn off the display's automatic input scan (on a TV,
  also instant-on and CEC), unplug it from the graphics card, or fit a dummy plug.
  [Disable monitor devices (PnP)](/docs/virtual-displays#disable-monitor-devices-pnp) stops
  Windows from reacting to it.
- **…with no Windows display event**: the cause sits below Windows. It can be the graphics driver
  tending a sleeping screen, software that polls displays (SteelSeries GG, SignalRGB), or the
  refresh rate, so try another refresh rate. A laptop's own panel settles with **Displays** →
  **Customize** → **Your monitors while streaming** → **Stay on, stream is main**.

Freezes with no steady rhythm log `capture stalls repeat without a stable period` instead.

## Any host

### Stutter, drops, or high latency

The link can't carry the stream's bitrate.

- Set **Bitrate** to **Automatic** so it adapts, or pick a lower fixed rate. **Test network
  speed…** on the host's details page suggests one. In Moonlight, lower it in Moonlight's settings.
- Use a wired connection or 5 GHz Wi-Fi.
- Several devices streaming at once share one encoder.

The [stats overlay](/docs/stats) shows which stage is late.

### The stream doesn't use the codec or HDR I picked

The host declined part of the request and told your client.
[When the client and the host disagree](/docs/client-settings#when-the-client-and-the-host-disagree)
lists what it does with each setting.
