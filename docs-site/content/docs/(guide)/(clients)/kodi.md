---
title: Kodi
description: Stream your PC to a TV box running CoreELEC with the Punktfunk add-on for Kodi — install it with the remote, pair, play, and go back to Kodi.
---

Stream your PC to a CoreELEC box with the Punktfunk add-on for Kodi. You need an Amlogic TV box on
CoreELEC 21 or 22. Everything below works with the TV remote.

While Punktfunk is open, Kodi is closed. It comes back when you leave:

```mermaid Starting Punktfunk closes Kodi; leaving it opens Kodi again
flowchart LR
  A[Kodi] -->|open Punktfunk| B[Punktfunk]
  B -->|pick a game| C[Stream]
  C -->|End stream| B
  B -->|Exit| A
```

## 1. Install the add-on

1. In Kodi, open **Settings** → **System** → **Add-ons** and turn on **Unknown sources**.
2. Open **Settings** → **File manager** → **Add source**. Enter this address and name it
   `punktfunk`:

   ```text
   https://punktfunk.unom.io/kodi
   ```

   To use a USB stick instead, put
   [`repository.punktfunk.zip`](https://punktfunk.unom.io/kodi/repository.punktfunk.zip) on it.

3. Open **Settings** → **Add-ons** → **Install from zip file**, choose **punktfunk** and then
   `repository.punktfunk.zip`. From a USB stick, choose the stick here.
4. Choose **Install from repository** → **Punktfunk repository** → **Program add-ons** →
   **Punktfunk** → **Install**.

Kodi installs newer versions of the add-on by itself.

## 2. Pair and play

1. Open **Add-ons** → **Program add-ons** → **Punktfunk**. The screen goes dark for a few seconds
   while Kodi closes.
2. Pick your host and [pair](/docs/pairing) once.
3. Pick a game, or stream the desktop.

## Remote, controllers and keyboard

| You have | It works as |
|---|---|
| The TV remote (HDMI-CEC) or the box's own remote | The menus: arrows, **OK** and **Back**. In a stream, **Back** opens the quick menu. |
| A controller, by USB or paired with the box in CoreELEC's settings | The menus, and the controller in the game |
| A USB or Bluetooth keyboard and mouse | Keyboard and mouse on the host |

## Picture and sound

- Video is H.264 or HEVC, up to 1080p60, in SDR.
- Sound goes to the output device chosen in Kodi under **Settings** → **System** → **Audio**, with
  surround where that device takes it.

## Troubleshooting

### "The add-on is not compatible with this version of Kodi"

The box has no Amlogic video decoder, or doesn't run CoreELEC. Use another
[client](/docs/clients) there.

### Kodi comes back right after opening Punktfunk

Turn on SSH in CoreELEC's settings and read why it stopped:

```sh
journalctl -u punktfunk-kodi
```
