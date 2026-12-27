---
title: Read the stats overlay
description: Show the stats overlay, find the number that is bad and what to do about it, and look up what every figure measures.
---

The stats overlay shows, once a second, how well a stream runs. It tells you whether the network,
the host or your own device is the slow part.

## Show it

The overlay has four levels, **Off → Compact → Normal → Detailed**. Each shows everything the one
before it shows. Change the level while you stream:

| App | Press |
|---|---|
| Linux · Windows · Steam Deck | **Ctrl+Alt+Shift+S**, or a three-finger tap on a touchscreen |
| macOS | **⌃⌥⇧S**, or **Stream → Cycle Statistics** |
| iPhone · iPad | a three-finger tap, or **⌃⌥⇧S** on a hardware keyboard |
| Android | a three-finger tap |
| Apple TV | hold **Play/Pause** on the Siri Remote |
| LG TV (webOS) | the **green** button on the remote |
| Browser (preview) | **Ctrl+Alt+Shift+S**; the quality dot shows or hides the overlay |

In the Linux, Windows, Android and Apple apps, **Select + X** on a controller does the same, and so
does **Statistics** in the [quick actions](/docs/shortcuts#the-quick-action-dial). The level you pick
lasts for that stream. The next stream starts at the level under **Statistics overlay** in the
[app's settings](/docs/client-settings#overlay), where you also set the overlay's size and corner.

## Which number is bad

Set the overlay to **Detailed** while the problem happens. The refresh rate is in the first line. One
frame lasts 16.7 ms at 60 Hz and 8.3 ms at 120 Hz: compare the times with that.

| What you see | The slow part | What to do |
|---|---|---|
| `lost` above 0 again and again | The network | Use a cable or 5 GHz Wi-Fi. Set **Bitrate** to **Automatic**, or lower a fixed one. |
| `rtt` above 60 ms, or jumping up and down | The network, or the distance to the host | At home, the same as above. Over the internet, a host far away always answers later. |
| `received` below the refresh rate while the picture moves, with `lost` at 0 | The host | Lower the game's graphics settings, or the stream's **Resolution** or **Refresh rate**. |
| `host` longer than a frame, or `gpu` near 100 | The host's graphics card | The same. A frame limit in the game also helps. |
| `decode` longer than a frame | Your device | Lower the **Resolution** or **Refresh rate**, or try another **Video codec**. |
| `presented` well below `received`, or `skipped` high | Your device | Lower the **Resolution** or **Refresh rate**. |
| `display` much longer than a frame | The wait for your screen | Set **Prioritize** to **Lowest latency**. |

**Test network speed…** on the host's page in the app measures the network and suggests a bitrate. If
the numbers look fine and the stream still stutters, see
[The stream stutters or lags](/docs/troubleshooting-stream#the-stream-stutters-or-lags).

## The panel

**Compact** is one line, such as `120 fps · 24.3 Mb/s · decode 2.1 ms`. **Normal** and **Detailed**
are a panel:

```
1920×1080 · 120 Hz · HEVC 10-bit · HDR · native-vulkan                 TV   62 %

Frames · fps          Latency · ms · avg      Link
received     120      host        3.1         bitrate   24.3 Mb/s
decoded      120      decode      2.1         lost       0.0 %
presented    119      display     2.3         skipped    0.0 %
                                              rtt        0.6 ms
```

The first line describes the stream: size and refresh rate, codec, HDR and decoder, then the
[preset](/docs/presets-and-links) and your device's battery at the right end. A figure that your
device or host can't measure has no row.

**Detailed** adds a chart of the last minute to each section, and these figures:

| Section | Adds |
|---|---|
| **Latency** | `min` and `max` under `host`; `queue` and `render`, the parts of `display`, where your device measures them |
| **Link** | `target`, the bitrate the encoder aims for. In the chart, marks show where frames were lost |
| **Host load** | `gpu`, the graphics card the host encodes on, and `cpu`, the whole computer. An older host reports neither, and a Linux host that encodes on Intel graphics only `cpu` |
| **Audio** | The sound buffer, how far the sound is from the picture, and your microphone |

In the **Latency** chart the stages are stacked, so the upper edge is their sum. The battery shows only
while the device runs on it, and turns red at 20 % or less. **Compact** shows it only when it is that low.

## What each figure measures

This is the **Standard** view, the default. Its figures are the ones Moonlight's overlay shows,
measured between the same points as in Moonlight and Sunshine, so you can compare the two side by
side. Every time is an average over the last second.

| Figure | What it measures | Moonlight's line |
|---|---|---|
| `received` | Frames that arrived from the network, per second | Incoming frame rate from network |
| `decoded` | Frames your device decoded, per second | Decoding frame rate |
| `presented` | Frames that reached the screen, per second | Rendering frame rate |
| `host` | From the host capturing a picture until its encoded frame is ready to send | Host processing latency (average) |
| `decode` | From the frame's arrival until your device has decoded it | Average decoding time |
| `display` | From there until the app has drawn the frame, the wait for its turn and for V-Sync included | Average frame queue delay + average rendering time |
| `bitrate` | The video you received, without the extra data for error correction | (none) |
| `lost` | Frames that the network lost and error correction couldn't rebuild. A count instead of a percentage when the last second held under 30 frames | Frames dropped by your network connection |
| `skipped` | Frames your device didn't show because a newer one had arrived | Frames dropped due to network jitter |
| `rtt` | How long a message takes to the host and back | Average network latency |

- `host` leaves out repeated pictures, error correction and the sending itself, as Sunshine does. An
  older host doesn't report that figure. Against one, `host` includes all three.
- `display` ends before the system draws the window and the screen refreshes, as in Moonlight.
- Moonlight's headline FPS estimates what the host produced, lost frames included. `received` counts
  what arrived.
- On Android, Moonlight measures nothing after the decoder. Punktfunk shows `display`.

## Other lines you may see

- **`player 2`** (or `players 2 · 4`): the player number a local co-op game reads for your
  controllers. With only player 1 there is no such line. See
  [couch co-op over JOIN](/docs/access-levels#couch-co-op-over-join).
- **`HDR→SDR`**: the stream is HDR and your screen isn't, so the app converts the picture.
- **`4:4:4→4:2:0`**: you asked for full chroma and the host declined.
- **`set by the host for this game`**: the game's
  [stream settings](/docs/game-library#stream-settings-for-a-game) on the host apply.
- **`host renders 3840×2160`**: the host draws at that size and scales it down to the picture you
  receive ([**Render scale**](/docs/client-settings#video)).
- **`Screen HDMI-A-1`**: the host's monitor that this stream shows. **`Main screen`** and
  **`Second screen`** name the role of a screen the stream has to itself.
- **`audio lossless 96 kHz / 24-bit`** (**Normal** and up): the format of a lossless audio stream, with
  `5.1` or `7.1` when it is surround.
- **`Weak network: PyroWave is at its lowest quality`**: HEVC would look better on this network. See
  [When the network can't carry it](/docs/pyrowave#fitting-the-link).
- **`⚠ panel 60 Hz, not 120`** or **`⚠ app capped at 60 Hz by the system`** (Android): your screen
  runs slower than the stream. Check the phone's game frame-rate limit.
- **`present: …`** (Linux and Windows, **Detailed**): how frames reach the screen, such as `mailbox` or
  `fifo`. `vrr yes` means that your screen follows the stream's frame rate, `vrr no` that it doesn't.
  No `vrr` means that the app couldn't tell yet, which is normal while the stream runs at the
  screen's own rate.
- **`native-d3d11va-bind`** and **`native-d3d11va-copy`**: a Windows app that draws through Direct3D 11.
  `copy` copies each picture once before it is shown.

## The Advanced view

Turn on **Advanced statistics** in the app's settings to see how long a frame takes from capture on
the host to your screen, stage by stage: see [Advanced statistics](/docs/stats-advanced).

## Record it

- **For a bug report:** [record a capture](/docs/stats-capture) of a whole run, not only the last
  second.
- **For a script:** while the overlay isn't off, the Linux and Windows apps' session process writes
  every figure as JSON to its standard output once a second. See
  [Embed the player](/docs/developers/session-process).
