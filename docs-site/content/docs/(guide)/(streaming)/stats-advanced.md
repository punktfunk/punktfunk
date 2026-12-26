---
title: Advanced statistics
description: See how long a frame takes from the host to your screen, which part of the way is slow, and what sets the bitrate.
---

The Advanced view of the [stats overlay](/docs/stats) splits the time from the host to your screen into
stages, so you can see which one makes a stream feel late. Turn it on with **Advanced statistics** in
the [app's settings](/docs/client-settings#overlay), and set the overlay to **Detailed**:

```
Latency · ms · capture→on-glass
end-to-end    14.2    p95 19.8
host           3.1    queue 0.6 · encode 1.8 · xfer 0.2 · pace 0.5
network        6.7
decode         2.1
display        2.3    pace 0.6 · latch 1.7
```

**`end-to-end`** is the time from the host capturing a picture until you see it, for a typical frame.
`p95` is the same for the slow ones: only 5 in 100 frames take longer.

## Which stage is slow

One frame lasts 16.7 ms at 60 Hz and 8.3 ms at 120 Hz. A single stage near that time is slow.

| What you see | What it means | What to do |
|---|---|---|
| `queue` or `encode` high | The host's graphics card is busy, often with the game itself | Lower the game's graphics settings, or the stream's **Resolution** or **Refresh rate** |
| `pace` beside `host` high | The host takes long to send each frame | Lower a fixed **Bitrate**, or set it to **Automatic** |
| `network` and `rtt` high | Frames take long to arrive | The same, and use a cable or 5 GHz Wi-Fi |
| `decode` high | Your device decodes slowly | Lower the **Resolution** or **Refresh rate**, or try another **Video codec** |
| `pace` beside `display` high | Decoded frames wait for their turn on your device | Set **Prioritize** to **Lowest latency** |
| `latch` high | Mostly the wait for your screen's next refresh | Raise the **Refresh rate** if your screen and the host can go higher |
| `p95` far above `end-to-end` | Single frames arrive late, which you see as stutter | Look at the **Latency** chart for the stage that jumps |

## What sets the bitrate

With **New Automatic bitrate** on, one line under the panel names what sets the bitrate. The setting is
in the host's [web console](/docs/web-console) under **Host** → **Streaming**. It is off by default and
applies from the next stream: the host then sets the bitrate from what the app measures. Off uses the
previous Automatic.

These lines need no action:

| Line | What it means |
|---|---|
| `the picture needs no more` | More bitrate wouldn't make this picture look better. |
| `limited by the link: 80 Mbit/s` | The network allows this much. |
| `limited by the encoder: …`, `limited by the decoder: …` | The host's encoder, or your device's decoder, allows this much. |
| `limited by this mode: …` | This is the most for this resolution and refresh rate. |

These lines are warnings:

| Line | What to do |
|---|---|
| `the link is falling behind`, `the link loses 2% of its packets` | Use a cable or 5 GHz Wi-Fi. **Test network speed…** on the host's page shows what the network carries. |
| `the link carries less than this mode needs` | Lower the **Resolution** or **Refresh rate**, or use a faster connection. |
| `the encoder is slower than the refresh rate`, `the host is sending late` | The host is overloaded. Lower the **Resolution** or **Refresh rate**, or close other programs that use its graphics card. |
| `the decoder is slower than the refresh rate` | Lower the **Resolution** or **Refresh rate**, or try another **Video codec**. |
| `the link can't hold the fixed 150 Mbit/s`, or the encoder, or the decoder | Lower **Bitrate**, or set it to **Automatic**. |
| `no reports from this device` | The host gets no measurements from the app, so it can't judge the bitrate. |

With the previous Automatic, a line appears only after the bitrate was lowered, and stays until it
climbs again: `bitrate lowered:` with `packet loss`, `decode repairs`, `slow decoding`,
`slow host encoding` or `network delay`. After it, `N loss repairs/min` counts how often your device
asked the host to repair the picture in the last minute. A count that keeps climbing means that the
network isn't recovering.

## What each stage measures

**Compact** shows the frame rate, `end-to-end` and the bitrate. **Normal** adds `p95`, and
**Detailed** adds the stages, `skipped`, `FEC` and `rtt`. Each stage starts where the one before it
ends. Every figure is a median, the value of a typical frame, so the stages add up only roughly to
`end-to-end`. The Standard view shows averages, so don't compare the two views number by number.

| Stage | From … to |
|---|---|
| `host` | The host captures the picture, until its last packet is sent. `queue` is the wait for the encoder, `encode` the encoding, `xfer` error correction and the wait to be sent, `pace` the sending |
| `network` | The frame is sent, until all of it has arrived |
| `decode` | The frame has arrived, until its picture is complete |
| `display` | The picture is complete, until it is on your screen. `pace` is the wait until the app hands it over, `latch` the time until the screen shows it. On Linux and Windows, `latch` is the app's own drawing, and `os floor` the system and the screen's refresh after it |

- `host+network` stands for both when the host doesn't report its own time.
- `FEC` counts the pieces that error correction rebuilt: loss you didn't see.
- `skipped 12 (⚠ 3 overflow)` counts frames your device didn't show. The ones after `⚠` were dropped
  because the decoder fell behind.

### Where `end-to-end` stops

Your device measures as close to the screen as its system allows. The text after the arrow says how
far, and a measurement that stops earlier shows a smaller number.

| Text | Where |
|---|---|
| `capture→on-glass` | Linux, Windows and the Apple apps |
| `capture→displayed` | Android, and the browser, where it stops as the page draws the picture |
| `capture→received` | LG TV, whose decoder shows the picture by itself |
| `capture→decoded` | Any device, for a second in which no frame reported reaching the screen |

On iPhone, iPad, Apple TV and Android, `os present +8.3 excluded` is the shortest time the system
itself needs to show a frame. It is left out of `end-to-end` and `display`. Add it before you compare
with a Mac, Linux or Windows computer.

### When a number can't be right

- **`(same-host clock)`**: the app couldn't compare its clock with the host's. `end-to-end` and
  `host+network` are then only right when both run on one computer. A browser always shows this.
- **`clock offset suspect`**: the clocks were compared wrongly, and `end-to-end` can't be trusted.
- **`network` far above half of `rtt`** points to the clocks too. `rtt` is measured on one clock only,
  so trust it more.
- **`decode … (… inside display — not additive)`**: this decoder works while the picture is being
  shown, so `decode` is a part of `display` and not a stage before it.

## Other lines

- **`Link …`**: the rate at which frames are sent and where it comes from: the network ports at both
  ends, a measurement, or `not measured yet`. `receive buffer 208 KB — raise net.core.rmem_max` means
  that this Linux device drops packets because its network buffer is small.
- **`buffer`** and **`a/v`**, under **Audio**: the sound waiting to be played, and how far it is from
  the picture. A positive number means that the sound is late.
- **`integrity: …`** (Linux and Windows): pictures that arrived or decoded damaged.
- **`judder`** and **`coalesced`** (Android): frames shown at uneven intervals, and frames that
  reached the screen together, so you saw only one of them.
- **`link latency …`** and **`client queue …`** (Apple): what the system reports about the screen's
  timing, and frames waiting in the app.
- **`CPU … · RAM …`** (LG TV): what the app itself uses of the TV.
