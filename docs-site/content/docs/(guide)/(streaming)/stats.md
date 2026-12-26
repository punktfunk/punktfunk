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

Every Advanced figure is the time between two points in a frame's life: **capture** on the host,
**received** (the whole frame, after error correction), **decoded**, and **displayed** (as close to
the panel as the platform lets an app measure).

```
Latency · ms · capture→on-glass
end-to-end    14.2    p95 19.8
host           3.1    queue 0.6 · encode 1.8 · xfer 0.2 · pace 0.5
network        6.7
decode         2.1
display        2.3    pace 0.6 · latch 1.7
```

**Compact** is `fps · end-to-end ms · Mb/s`, plus `lost` when frames are lost. **Normal** shows
`received` and `presented`, `end-to-end` with `p95`, `bitrate` and `lost`. **Detailed** adds the
stages above, `target`, `skipped`, `FEC` and `rtt`.

- **`end-to-end`** is measured directly from capture to the point after the arrow. `p50` is the
  typical frame, `p95` the slow ones. It stops where your device can see: `capture→on-glass` on
  Linux, Windows and the Apple apps; `capture→displayed` on Android and in the browser (the page's
  draw call); `capture→received` on an LG TV and the Apple fallback presenter, whose decoder shows
  the picture by itself. A second in which no frame reported reaching the screen shows
  `capture→decoded`. A shorter chain measures less.
- **The stages** under `end-to-end` split it, each starting where the previous one ends:
  - `host`: capture to sent. Against a host that doesn't report its share, `host+network` stands
    in for both.
  - `network`: sent to received, including reassembly on your device.
  - `decode`: received to decoded, the picture fully written. On Android 13 and later with
    **Low-latency mode** on, a Qualcomm decoder can hand the picture back before that; `decode`
    still runs until it is written.
  - `display`: decoded to on screen, split into `pace` (getting the frame to the screen) and
    `latch` (the screen taking it) where on-glass timing exists. A large `latch` is the refresh.
    On Linux and Windows, `latch` is the client's own GPU work and a third figure, `os floor`, is
    the compositor and the refresh after it.

  The stages are medians, so they sum only roughly to `end-to-end`.
- **`presented`** far below `received` means your device drops frames; if both fall short of the
  refresh rate, the cause is upstream.
- **`queue` · `encode` · `xfer` · `pace`** beside `host` split the host's share: queue, encode,
  error coding and send wait, and the paced send.
- **`os present +X excluded`** (iOS, tvOS, Android) is the depth of the system's own present
  pipeline, which no app can pace under. It is left out of the headline and `display`; add it back
  before comparing with a Mac, Linux or Windows client.
- **`rtt`** is the connection's round trip. `network` should sit near half of it plus the time to
  send one frame; far above means the clocks disagree.
- **`clock offset suspect`** means frames came out with impossible negative latency: the clock
  correction is wrong and the headline can't be trusted.
- **`decode … (inside display — not additive)`** appears on the Vulkan Video decoder, where decode
  runs on the GPU during presentation, so it is not one of the stages.
- **`lost`** is frames lost beyond error correction, **`skipped`** frames your device chose not to
  show (with `⚠ N overflow` under the columns when the decoder fell behind), and **`FEC`** the
  pieces error correction rebuilt: loss you didn't see.
- **`bitrate lowered:`** names why Automatic bitrate last cut the rate (`packet loss`, `decode
  repairs`, `slow decoding`, `slow host encoding` or `network delay`), until it climbs again.
  `N loss repairs/min` counts how often, in the last minute, your device asked the host to repair
  the picture. A count that keeps climbing means the link isn't recovering.
- **`Link …`** under the columns (Detailed) is the rate the client paces frames at and where it
  came from: both ends' Ethernet ports, a measurement (`Wi-Fi` when this device is on Wi-Fi), or
  `not measured yet`. `receive buffer N KB — raise net.core.rmem_max` appears while this device
  drops packets.
- **`buffer`**, under **Audio**, is decoded audio queued ahead of your speakers; **`a/v`** places
  it against the picture, positive meaning audio plays behind. The client steers towards zero.
- **Device lines** only one platform measures: `present:` (Linux, Windows) names how frames reach
  the screen (`mailbox`, `fifo`, …) and `vrr yes/no` once measured — a stream at the panel's own rate,
  or a whole fraction of it, proves nothing and keeps the last reading; `integrity:` (Linux, Windows)
  reports decode damage; `judder` and `coalesced` (Android) report cadence; `link latency` and
  `client queue` (Apple) report the display link and receive backlog; an LG TV shows its CPU and
  memory use.

On Android, `⚠ panel 60 Hz, not 120` or `⚠ app capped at 60 Hz by the system` appears at every level
when the screen runs below the stream. Check the phone's game frame-rate limit.

### Clocks, and the `(same-host clock)` tag

`end-to-end` and `host+network` span two machines. At connect the client measures the offset
between its clock and the host's and corrects for it. When it couldn't, the headline adds
**`(same-host clock)`**: the figures are then only right when client and host are one machine. A
browser measures no offset, so it always shows the tag.

## Scripts and the client's stdout

While the overlay isn't Off, the Linux and Windows clients' session process writes one `stats`
message a second to stdout, with every figure as JSON, whichever view is on screen. Its log
carries the same figures as text. [Embed the player](/docs/developers/session-process) has the
format.

## Recording a capture for a bug report

The overlay only shows the last second. To record a whole run, use **Diagnostics** → **Performance** in the
[web console](/docs/web-console):

1. Press **Start capture**. Arming it costs the stream nothing.
2. Reproduce the problem. The live graphs fill in as it runs.
3. Press **Stop and save**. The recording appears under **Recordings** and survives a host restart.

**Latency by stage** stacks the host's stages against a dashed line at one frame for the stream's
rate. A stage near the line is using most of its frame. The stages depend on how the host encodes:

| Path | Stages |
|---|---|
| Native, Linux or Mac host | Queue, Capture, Submit, Encode, Send |
| Native, Windows host | Pool (in the display driver, from the frame's present until its encode starts), Encode, Hand-off (driver to host), Copy, Send. One **Driver** stage replaces the first three when the driver doesn't report them. |
| GameStream (Moonlight clients) | Capture, Encode, Packetize, Send, Send spread; from a Windows host, the Windows stages plus Send spread |

The other graphs show frame rate, bitrate against the encoder's target, drops, the round trip and,
on a native stream, the cost of sealing each frame. The header names the encoder backend and GPU.

**Download** saves a recording as a `.json` file to attach to a report; **Delete** removes it.
Recordings live on the host in `~/.config/punktfunk/captures/`
(`%ProgramData%\punktfunk\captures\` on Windows).
