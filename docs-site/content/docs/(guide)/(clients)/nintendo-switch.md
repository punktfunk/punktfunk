---
title: Nintendo Switch
description: Install the Punktfunk app on a Nintendo Switch that already runs homebrew, pair it with your host and play.
---

Stream games from your Punktfunk host to a Nintendo Switch, handheld or docked. This page is for a
console that **already runs homebrew**. The app isn't in the Nintendo eShop, and it can't run on any
other Switch. You get it from its [releases on
GitHub](https://github.com/punktfunk/client-switch/releases/latest).

## What you need

- A Nintendo Switch, Switch Lite or Switch OLED that runs homebrew on Atmosphère, with the Homebrew
  Menu. The Switch 2 isn't supported.
- A way to copy a file to the console's SD card.
- A [Punktfunk host](/docs/quickstart) on the same network as the console.
- A good connection: 5 GHz Wi-Fi near the router, or a dock with a network cable. It also helps to
  connect the host by cable.

## 1. Install the app

1. Download `punktfunk.nro` from the
   [latest release](https://github.com/punktfunk/client-switch/releases/latest).
2. Copy it to the SD card as `/switch/punktfunk/punktfunk.nro`. Create the folder if it doesn't
   exist.

## 2. Open it

1. On the console's home screen, hold **R** while you open any installed game. Keep holding until the
   Homebrew Menu appears.
2. Pick **Punktfunk**.

Don't open Punktfunk from the Album. Homebrew gets too little memory there, and the app crashes.

## 3. Pair with your host

1. Wait a few seconds. The hosts on your network appear on **Hosts**.
2. Pick your host and choose **Request access**.
3. In the host's [web console](/docs/web-console), open **Devices** and
   [approve the Switch](/docs/pairing#approve-it-from-the-console-no-pin). You can use a
   [PIN](/docs/pairing#pair-with-a-pin) instead.

If your host isn't listed, choose **Add host** and type its address. A host you add this way pairs
with a PIN only.

## 4. Play

Pick a game, or **Desktop** for the host's whole screen. In the menus, **A** confirms and **B** goes
back. While you stream, these buttons belong to Punktfunk:

| To do this | Press |
|---|---|
| Open [quick actions](/docs/shortcuts#the-quick-action-dial) | Hold Minus, then press A |
| End the stream | Hold L + R + Plus + Minus for a second |

For a few seconds after a stream starts, a line over the picture names both. If you put the console
to sleep during a stream, it goes back to the same stream when you wake it.

## What works and what doesn't

| | On a Switch |
|---|---|
| Resolution | 1280 × 720 handheld, 1920 × 1080 docked, at 60 frames per second |
| Codecs | H.264 and HEVC. [PyroWave](/docs/pyrowave) is experimental. No AV1 |
| HDR | No |
| Sound | Stereo |
| Players | Up to four |
| Controllers | Joy-Cons and the Pro Controller, with HD rumble and gyro |
| Touchscreen | Yes, handheld |

- **Bitrate.** **Automatic** goes up to 20 Mbit/s and drops when the network gets worse. You can set a
  fixed rate instead.
- **What the game sees.** A pair of Joy-Cons arrives on the host as a pair of Joy-Cons, and a Pro
  Controller as a Switch Pro Controller.
- **Gyro in handheld.** Player 1's motion comes from the console's own sensor. This is also true when
  player 1 holds a Pro Controller while the Joy-Cons are attached, or on a Switch Lite. To use the
  right Joy-Con's sensor instead, create an empty file named `gyro_controller` in
  `/switch/punktfunk/` on the SD card. The next stream uses it.

These don't work on a Switch: the microphone, the shared clipboard, and a USB keyboard or mouse.

## Update

Download the new `punktfunk.nro` and copy it over the old one. Your hosts, pairing and settings are
kept. **Settings → About** shows the version.

## Remove

1. Delete the folder `/switch/punktfunk/` from the SD card. This also deletes the pairing, the
   settings and the logs.
2. In the host's web console, open **Devices** and unpair the Switch.

## Troubleshooting

### The app crashes as soon as it opens

You opened it from the Album. Hold **R** while you open an installed game instead, as in
[step 2](#2-open-it).

### The picture stutters or falls behind while docked

At 1080p, a busy Wi-Fi network can be too slow. Connect the dock with a network cable, or set
**Bitrate** to a fixed 10 to 12 Mbit/s.

### The host isn't in the list

Check that the host is on and on the same network as the console. Then choose **Add host** and type
the host's address. If that doesn't work either, see
[Troubleshooting: connecting](/docs/troubleshooting-connect).

### Report a problem

Open an issue on [GitHub](https://github.com/punktfunk/client-switch/issues) and attach a log from the
SD card:

- `/switch/punktfunk/logs/punktfunk-switch-<version>.log` is the log of the last time you opened the
  app. What happened in a stream is written to it when the stream ends.
- The same name with `.log.1` at the end is the time before that. After a crash, that's the one to
  send if you have opened the app again since.

You can also send the log to the host: open the host's options, then **Host details… → Logs → Send
logs to host**. You find it in the web console under **Diagnostics** → **Troubleshooting**.

A log names your hosts and their addresses, so read it before you share it.
