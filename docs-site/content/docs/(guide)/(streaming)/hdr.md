---
title: HDR
description: Which hosts and devices stream in HDR, what to set up on each, and what to check when the picture arrives in SDR.
---

Punktfunk streams in HDR when the host, the game and your device all support it. HDR is on by default
on both ends, so on a Windows or Mac host there is nothing to set up.

| Host | What streams in HDR | To set up |
|---|---|---|
| Windows | The desktop and games | Nothing |
| Mac | The desktop and games, with HEVC | Nothing |
| Steam's Game Mode (SteamOS, Bazzite) | Games that show HDR | [`punktfunk-gamescope`](#linux--gamescope), which the host's packages install |
| Linux desktop, such as KDE or GNOME | Games you start from the library. The desktop itself is SDR | The same |
| Linux with Hyprland | The desktop and games | [Punktfunk's capture plugin](#linux--hyprland) |

If your stream is in SDR and shouldn't be, go to [Check it](#check-it).

## What an HDR stream needs [#the-chain]

All five must be true. If one isn't, the stream is SDR. The host reads its settings when a device
connects, so reconnect after you change one.

1. **The host allows it:** **Host** → **Video** → **10-bit and HDR** in the web console is on, as it is by
   default (`PUNKTFUNK_10BIT`).
2. **The host captures an HDR picture.** This is what is missing most often: see [Per host](#per-host).
3. **The codec can carry it:** HEVC, AV1 or [PyroWave](/docs/pyrowave). If you set **Video codec** to
   H.264, the stream is always SDR.
4. **The host's graphics card can encode 10-bit** in that codec.
5. **The app asks for it:** see [Per device](#per-client).

## Per host

### Windows

The host turns HDR on for the stream's own screen, whatever **Use HDR** in the Windows settings says.

- Pressing **Win+Alt+B** during a stream turns HDR off for that screen, and on again.
- A Windows on Arm host, or one that encodes on the processor, streams SDR.
- Vulkan games need the installer's **HDR Vulkan layer**, which is on by default. See
  [the troubleshooting entry](#a-vulkan-game-on-windows-says-hdr-isnt-supported).
- On a [Windows seat](/docs/windows-seats), changing the stream's size turns it SDR until you connect
  again.

### macOS

Each device gets an HDR screen of its own. When the host
[streams a real monitor](/docs/stream-a-monitor) instead, HDR must be on for that monitor before you
connect. Only HEVC carries HDR from a Mac host.

### Linux + gamescope

gamescope is the program that Steam's Game Mode runs in. On a desktop, the host opens one for each game
you start from the library ([Dedicated game sessions](/docs/virtual-displays#dedicated-game-sessions)).
HDR needs Punktfunk's build of it, `punktfunk-gamescope`:

1. The host's packages install it. If yours doesn't have it, see
   [HDR on gamescope](/docs/gamescope#hdr-on-gamescope). Restart the host after you add it.
2. Turn HDR on in the game. In Game Mode, Steam shows its own HDR setting only with `+pfhdr14` or newer,
   which `punktfunk-gamescope --version` tells you.

The stream is HDR while a game shows HDR, and SDR the rest of the time. Steam's own menus and SDR games
stream as SDR. The picture stops for a moment when a game turns HDR on or off.

- **Game Mode HDR** under **Host** → **Game Mode** (`PUNKTFUNK_GAMESCOPE_HDR`) turns it off for this host.
- **SDR brightness** (advanced, `PUNKTFUNK_GAMESCOPE_SDR_NITS`) on the same page sets how bright SDR
  content looks inside an HDR stream, such as Steam's overlay over a game. The default is 203 nits.
  Steam's own SDR brightness setting changes it during the stream. Both need `+pfhdr16` or newer.
- An app that can't switch between HDR and SDR during a stream gets HDR from start to end. So does a
  screen that [two devices share](/docs/play-together).
- The host must start gamescope itself, as it does by default. A gamescope that was already running and
  that the host only joins streams SDR. To let the host start its own, open **Displays**, click
  **Streamed to devices** to clear it, and remove `PUNKTFUNK_GAMESCOPE_ATTACH` from `host.env`.

### Linux + GNOME

Games from the library stream in HDR as above. The GNOME desktop itself streams in HDR only to
[Moonlight](/docs/moonlight), from a real monitor and with GNOME 50 or newer:

1. Add `PUNKTFUNK_VIDEO_SOURCE=portal` to [`host.env`](/docs/configuration) and restart the host.
2. Turn HDR on for the monitor in GNOME's **Settings → Displays**.
3. Connect with HDR on in Moonlight.

With `PUNKTFUNK_CAPTURE_MONITOR=<connector>` set, HDR must be on for that monitor.

### Linux + Hyprland

Hyprland gives screen capture an SDR copy of every screen. Punktfunk's capture plugin gives the host the
real picture, so the desktop and games stream in HDR. To install it, follow
[HDR on Hyprland](/docs/hyprland#hdr-on-hyprland), then reconnect.

- SDR windows beside an HDR one show at **SDR brightness**, the setting described under
  [gamescope](#linux--gamescope).
- A real monitor streams in HDR when HDR is on for it.
- Hyprland's color management must be on, as it is by default (`render:cm_enabled`).

### Other Linux desktops

The desktop streams in SDR, and no setting changes that. On Sway and scroll,
[a real monitor](/docs/stream-a-monitor) streams in HDR when HDR is on for it.

## Per device [#per-client]

The setting is **10-bit HDR** in the app's [video settings](/docs/client-settings#video). It is on by
default, and each [preset](/docs/presets-and-links) can have its own.

| App | You see HDR when the setting is on and |
|---|---|
| Linux, Steam Deck | the display offers HDR10. Otherwise the app converts the picture to SDR |
| Windows | HDR is on in Windows for the monitor the stream is on |
| Mac, iPhone, iPad | the display can show HDR |
| Apple Vision Pro | always |
| Apple TV | the TV can show HDR, and **Match Content** is on in the Apple TV's settings |
| Android, Android TV | the screen has HDR10. Otherwise the setting is grayed out |
| LG TV | the TV can show HDR and has webOS 5 or newer. You can [calibrate it](/docs/lg-tv#calibrate-hdr) |
| PS5 | the TV shows HDR |
| Browser | the screen shows HDR and the browser has WebGPU |
| Moonlight | its own HDR setting is on. The setting appears when the host can encode 10-bit |

The Samsung TV and Nintendo Switch apps stream in SDR.

If an Android screen reports no extra brightness for HDR, the setting starts off and asks before it turns
on: the whole picture is then dimmed, and may look darker than SDR.

## 10-bit SDR

10-bit SDR makes color gradients smoother without HDR. Turn on **10-bit SDR** in the app. Moonlight has
no such setting: with its HDR on, it asks for 10-bit SDR when the stream can't be HDR.

- **Real 10-bit** comes from a host with Windows 11 24H2 or newer, and from `punktfunk-gamescope`
  `+pfhdr26` or newer (`punktfunk-gamescope --version` shows it).
- **Every other host** has only an 8-bit desktop to capture and streams 8-bit. With **Host** → **Video** →
  **Allow 10-bit SDR** on (advanced, `PUNKTFUNK_10BIT_SDR_WIDEN`), it converts the picture to 10-bit
  before encoding it. Gradients get smoother, no detail is added, and it costs some GPU work. A Mac host
  does this for HEVC only. With [full chroma](/docs/client-settings#video) in HEVC, the stream stays 8-bit.

## HDR and 4:4:4

[Full chroma](/docs/client-settings#video) and HDR work together in HEVC on a host with an NVIDIA graphics
card or on a Mac host, and in PyroWave on any graphics card. AV1 has no full chroma.

## HDR on a shared screen

Devices that [share one screen](/docs/play-together) all get HDR, or all get SDR. A device joins a screen in
HDR only if its app asks for HDR ([Per device](#per-client)). A screen in SDR stays SDR on an HDR TV too.

## Check it

**On your device**, set the [stats overlay](/docs/stats) to **Detailed**. The first line says `HDR` for an
HDR stream on an HDR screen. `HDR→SDR` means that the stream is HDR and your screen isn't. Neither means
that the host sends SDR.

**On a Linux host**, run this in a terminal. It loads the host's settings and reports, one line each, what
the monitor, gamescope, the encoder and the Hyprland plugin can do:

```bash
set -a; . ~/.config/punktfunk/host.env; set +a
punktfunk-host hdr-probe
```

## Troubleshooting

### The stream is SDR

In the web console, open **Diagnostics** → **Troubleshooting** and look for `encode bit depth` in the
log. The host writes this line when a stream starts. The first of these that is `false` tells you what is missing:

| In the log | What to do |
|---|---|
| `host_wants_10bit` | Turn **10-bit and HDR** on. |
| `client_wants_hdr` | Check [your device](#per-client). |
| `capture_supports_hdr` | Check [your host](#per-host). On Hyprland, `hyprctl punktfunk-capture` answers `unknown request` when the plugin isn't loaded. |
| `gpu_can_10bit` | The codec or the graphics card can't encode 10-bit. Set **Video codec** to **Automatic**. |

`content_hdr=Some(false)` means that nothing is wrong, and the game doesn't show HDR yet.

### The app says HDR, but the picture is SDR

This happens when Windows refuses to turn HDR on for the stream's screen. The host logs an error.

### HDR stopped working on a Linux host

- On Hyprland, an update of Hyprland switches the plugin off. Run `hyprpm update`, then reconnect.
- With `HDR capture negotiation failed` in the log, the host streams SDR until that game's screen closes, or
  on a GNOME monitor until you restart the host. Usually the gamescope in use isn't Punktfunk's build, or
  HDR is off for the monitor.

### A Vulkan game on Windows says HDR isn't supported

NVIDIA and AMD drivers hide HDR from Vulkan games on a virtual display. Run the installer again, click
**Reconfigure** and turn on **HDR Vulkan layer**, which shows it to them. It skips some games with
anti-cheat. To turn it off for one game, set `DISABLE_PF_VKHDR=1` in the game's environment, or list
its program in `PF_VKHDR_EXCLUDE=foo.exe,bar.exe`. Direct3D games don't need it.

### An HDR stream is green on a Windows computer with an AMD graphics card

AMD drivers older than AMD Software 25.9.1 draw HDR wrong. Update the driver, or set **Video decoder** in
the app to **Direct3D 11**.
