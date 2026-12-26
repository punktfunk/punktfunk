---
title: Understanding the Stats Overlay
description: What every number in the stats overlay means, in the Standard and Advanced views, and how the Standard view lines up with Moonlight's.
---

Every client draws the same stats overlay from the same measurements, in one of two views:

- **Standard**, the default, shows the figures Moonlight's overlay shows, each measured between
  the same points as Moonlight and Sunshine measure them (averages over the last second), so you
  can compare the two side by side. Host load and battery are Punktfunk's own additions.
- **Advanced** shows how long a frame takes from capture on the host to your screen, as a median
  and a slow-frame figure, and every stage in between.

Both settings are in the client's Settings under **General**
([client settings](/docs/client-settings#overlay)): **Statistics overlay** picks the level a stream
starts at, and **Advanced statistics** picks the view.

## Detail levels

Four levels, **Off → Compact → Normal → Detailed**, each showing everything the one before it
shows. Cycle them during a stream:

| Client | Cycle with |
|---|---|
| Linux · Windows · Steam Deck | **Ctrl+Alt+Shift+S**, or a three-finger tap on a touchscreen |
| macOS | **⌃⌥⇧S**, or **Stream → Cycle Statistics** |
| iPhone · iPad | a three-finger tap, or **⌃⌥⇧S** on a hardware keyboard |
| Android | a three-finger tap |
| Apple TV | hold **Play/Pause** on the Siri Remote |
| LG TV (webOS) | the **green** button on the remote |
| Browser (preview) | **Ctrl+Alt+Shift+S**; the quality dot shows or hides the overlay |

On the Linux, Windows, Android and Apple apps, **Select + X** on a controller cycles it too, and
so does **Statistics** on the [quick-action dial](/docs/shortcuts#the-quick-action-dial). A cycle
lasts for that stream; the next one starts at the level in Settings.

The overlay follows your display's scaling, and Steam's own scaling in Game Mode. **Interface
size** makes the menus and the overlay larger or smaller on top of that, **Statistics size** the
statistics alone, and **Statistics position** moves them to another corner; all three are
advanced settings. A [preset](/docs/presets-and-links) can keep its own **Statistics size**.

## The panel

**Compact** is one line. **Normal** and **Detailed** are a panel: a header, three columns and,
when there is something to say, sentences under them.

```
1920×1080 · 120 Hz · HEVC 10-bit · HDR · native-vulkan                 TV   62 %

Frames · fps          Latency · ms · avg      Link
received     120      host        3.1         bitrate   24.3 Mb/s
decoded      120      decode      2.1         lost       0.0 %
presented    119      display     2.3         skipped    0.0 %
                                              rtt        0.6 ms
```

| Part | Shows |
|---|---|
| Header | The stream: mode, codec, bit depth, HDR, decoder. At the right end, the preset and the battery |
| **Frames** | Frame rates |
| **Latency** | Time per stage |
| **Link** | Bitrate, lost frames and the connection |
| **Host load** (Detailed) | How busy the host's graphics card and processor are |
| **Audio** (Detailed) | The sound buffer, its offset from the picture, and your microphone |

**Detailed** also adds a chart to **Frames**, **Latency**, **Link** and **Host load**, and more
figures. A figure your device or host can't measure has no row.

### Charts

Each chart shows the last minute, one point a second. The rows below name its lines. Turning the
overlay off starts an empty minute.

| Chart | Lines | Top of the scale |
|---|---|---|
| **Frames** | received and presented | The stream's refresh rate |
| **Latency** | The stages stacked, so the upper edge is their sum | The minute's highest sum, at least 12 ms |
| **Link** | bitrate and target, with marks where frames were lost | 20 % above the minute's highest bitrate or target |
| **Host load** | gpu and cpu | 100 % |

### Host load

**Host load** appears at **Detailed**. `gpu` is the graphics card the host encodes on, `cpu` the
whole computer. The section is missing when the host is too old to report it. A Linux host that
encodes on Intel graphics shows `cpu` only.

### Battery

The battery of the device you stream to shows only while it runs on that battery. It turns red at
20 % or less. At **Compact** it shows only at 20 % or less.

## Standard view

**Compact** is `120 fps · 24.3 Mb/s · decode 2.1 ms`, plus `lost` when frames are lost.
**Detailed** adds `min` and `max` under `host`, the parts of `display` (`queue` + `render`) where
your device measures them, and the encoder's `target` bitrate.

Every time is an average over the last second.

| Standard | What it measures | Moonlight's line |
|---|---|---|
| `received` | Frames that arrived from the network, per second | Incoming frame rate from network |
| `decoded` | Frames the decoder produced | Decoding frame rate |
| `presented` | Frames that reached the screen | Rendering frame rate |
| `bitrate` | The video you received, without error-correction overhead | (none) |
| `host` | Capture to the encoded frame reaching the host's sender, before error correction and sending, as Sunshine measures it. A repeated picture is left out, as in Sunshine | Host processing latency (average) |
| `decode` | Received to the decoder handing the picture back, on your device. A picture the decoder is still writing counts toward `display` from there, as in Moonlight | Average decoding time |
| `display` | The decoder handing the picture back to the client's present call returning: the wait for its turn, and drawing it, a vsync wait included. The system compositor and the refresh after it are left out, as Moonlight leaves them out | Average frame queue delay + average rendering time |
| `lost` | Frames the network lost beyond what error correction could rebuild | Frames dropped by your network connection |
| `skipped` | Frames your device chose not to show because a newer one had arrived | Frames dropped due to network jitter |
| `rtt` | Round trip of the connection | Average network latency |

Two differences remain, and neither makes Punktfunk look better than it is:

- Moonlight's headline FPS estimates what the host produced, lost frames included. `received`
  counts what arrived and reports loss separately.
- On Android, Moonlight measures nothing after the decoder. Punktfunk shows `display`.

An older host doesn't report Sunshine's measurement. Against one, `host` runs on to the frame's
last packet sent and includes repeated pictures.

The Advanced headline has no Moonlight counterpart. To compare it with Moonlight, add up
Moonlight's host processing latency, half its network latency, and its decoding time, frame queue
delay and rendering time. It stays approximate: those are averages, the Advanced figures medians.

## In both views

- **`player 2`** (or `players 2 · 4`) leads the overlay: the player number a local co-op game
  reads for your controllers. A session that holds only player 1 shows none. See
  [couch co-op over JOIN](/docs/access-levels#couch-co-op-over-join).
- The header names the codec, bit depth and decoder (in Advanced, the decoder at **Detailed**
  only), then `HDR`, or `HDR→SDR` when an HDR stream is tone-mapped for a screen that can't show
  it, and `4:4:4`, or `4:4:4→4:2:0` when you asked for full chroma and the host declined.
- The stream's [preset](/docs/presets-and-links) is named at the right end of the header, and at
  the end of the **Compact** line. `set by the host for this game` joins it when the game's
  [stream settings](/docs/game-library#stream-settings-for-a-game) on the host apply.
- **`host renders 3840×2160`** after the mode means the host draws at that size and scales it
  down to the picture you receive ([**Render scale**](/docs/client-settings#video)).
- **`Screen HDMI-A-1`** names the host monitor the session mirrors. **`Main screen`** or
  **`Second screen`** names the role of a screen the session has to itself.
- **`native-d3d11va-bind`** and **`native-d3d11va-copy`** name D3D11VA on a Windows client that
  draws through Direct3D 11: `bind` shows the decoder's own pictures, `copy` copies each one once
  first.
- **`audio lossless 96 kHz / 24-bit`** (Normal and up) names the format of a lossless audio
  session, with `5.1` or `7.1` when it is surround.
- **`lost N`** counts frames instead of a percentage when the last second held under 30 frames.

## Advanced view

For how long a frame takes from capture to your screen, stage by stage, see
[Advanced statistics](/docs/stats-advanced).

## Scripts and the client's stdout

While the overlay isn't Off, the Linux and Windows clients' session process writes one `stats`
message a second to stdout, with every figure as JSON, whichever view is on screen. Its log
carries the same figures as text. [Embed the player](/docs/developers/session-process) has the
format.

## Recording a capture for a bug report

To record a whole run instead of the last second, see
[Recording a capture](/docs/stats-capture).
