---
title: Advanced statistics
description: How long a frame takes from capture on the host to your screen, and what every stage in between measures.
---

The Advanced view shows where a frame's time goes between the host and your screen, so you can
tell which stage makes a stream feel late.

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
