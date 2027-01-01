---
title: PlayStation 5
description: Install the Punktfunk app on a PlayStation 5 that already runs homebrew, pair it with your host and play.
---

Stream games from your Punktfunk host to a PlayStation 5, in up to 4K at 120 Hz with HDR. This page
is for a console that **already runs homebrew**. The app isn't in the PlayStation Store, and it can't
run on any other PS5. You get it from its [releases on
GitHub](https://github.com/punktfunk/client-ps5/releases/latest).

## What you need

- A PS5 that runs homebrew, with a title loader. That is the homebrew tool that puts the app folders
  in `/data/homebrew` on the home screen.
- An FTP server running on the console, and the console's IP address.
- A computer with an FTP program, such as FileZilla, Cyberduck or WinSCP.
- A [Punktfunk host](/docs/quickstart) on the same network as the console.
- A network cable to the console, if you can. Wi-Fi works, but 4K and high refresh rates need a
  steady connection.

## 1. Install the app

1. On the computer, download `PPSA99724.zip` from the
   [latest release](https://github.com/punktfunk/client-ps5/releases/latest) and extract it. You get
   a folder named `PPSA99724`.
2. Connect to the console with your FTP program and upload the whole folder into `/data/homebrew/`.
   The file `/data/homebrew/PPSA99724/eboot.bin` should exist afterward.
3. Wait up to a minute. **Punktfunk** appears on the home screen. If it doesn't, restart the title
   loader or the console.

## 2. Pair with your host

1. Open **Punktfunk** on the PS5. The app lists the hosts it finds on your network.
2. Pick your host and choose **Request access**.
3. In the host's [web console](/docs/web-console), open **Devices** and
   [approve the PS5](/docs/pairing#approve-it-from-the-console-no-pin). You can use a
   [PIN](/docs/pairing#pair-with-a-pin) instead.

If your host isn't listed, choose **Add host** and type its IP address. The PS5 app doesn't take host
names. A host you add this way pairs with a PIN only.

## 3. Play

Pick a game, or **Desktop** for the host's whole screen. While you stream, these buttons belong to
Punktfunk:

| To do this | Press |
|---|---|
| Open [quick actions](/docs/shortcuts#the-quick-action-dial) | Hold the touchpad click, then press Cross |
| End the stream | Hold L1 + R1 + Options + touchpad click for a second |
| Press Select in the game | Touchpad click + L3 |
| Press the PS button on the host | Touchpad click + R3 |

The console keeps the Create and PS buttons for itself, so the last two rows take their place. You can
change the first two under **Settings → Input → Shortcuts**. For a few seconds after a stream starts,
a line over the picture names them.

To type or to move the pointer, connect a USB or Bluetooth keyboard and mouse to the console. With
only the controller, open quick actions and choose **Keyboard** or **Controller mouse**.

## What works and what doesn't

| | On a PS5 |
|---|---|
| Resolution | Up to 3840 × 2160 at 60 or 120 Hz |
| Codecs | HEVC, H.264 (up to 4K at 60 Hz) and [PyroWave](/docs/pyrowave). No AV1 |
| HDR | Yes, when the TV shows HDR and [the host sends it](/docs/hdr) |
| VRR | Yes, when it's on in the console's own settings |
| Sound | Stereo, 5.1 and 7.1 |
| Controllers | One DualSense for each signed-in user, with rumble, haptics, adaptive triggers, light bar, touchpad, motion and the [sound a game sends to its speaker](/docs/controller-audio) |
| Keyboard and mouse | USB or Bluetooth, for the first signed-in user |

- **At 4K and 120 Hz**, the console's HEVC decoder keeps up to about 60 Mbit/s. Leave **Bitrate** on
  **Automatic**, and Punktfunk stays below that.
- **PyroWave** sends far more data than HEVC. Use it only with a fast wired connection.
- **After you change HDR in the console's settings**, close Punktfunk and open it again.

The microphone and the shared clipboard don't work on a PS5.

## Update

1. Close **Punktfunk** on the console.
2. Download and extract the new `PPSA99724.zip`.
3. Upload the folder over the old one in `/data/homebrew/`.

Your hosts and settings are kept. **Settings → About** shows the version.

## Remove

1. Delete the folder `/data/homebrew/PPSA99724` with your FTP program.
2. Delete **Punktfunk** from the console's home screen.
3. In the host's web console, open **Devices** and unpair the PS5.

## Troubleshooting

### Punktfunk doesn't appear on the home screen

Look in `/data/homebrew/PPSA99724/` for `eboot.bin` and `sce_sys/param.json`. If one is missing,
upload the whole folder again. If both are there, restart the title loader.

### The old version still starts after an update

The console has a second copy of the `PPSA99724` folder, for example on a USB drive, and starts that
one. Keep only one copy.

### The host isn't in the list

Check that the host is on and on the same network as the console. Then choose **Add host** and type
the host's IP address. If that doesn't work either, see
[Troubleshooting: connecting](/docs/troubleshooting-connect).

### The picture is 1080p on a 4K display

On a 4K display that only goes up to 60 Hz, the console can switch to 1080p to reach 120 Hz. In the
console's **Settings → Screen and Video → Video Output**, turn off **Enable 120 Hz Output**. Then
start Punktfunk again.

### The stream stutters

Connect the console with a network cable and leave **Bitrate** on **Automatic**. More causes are on
[Troubleshooting: the stream](/docs/troubleshooting-stream#the-stream-stutters-or-lags).

### Report a problem

Send the app's log to the host first: open the host's options, then **Host details… → Send
logs to host**. You find it in the web console under **Diagnostics** → **Troubleshooting**. It names
your hosts and their addresses, so read it before you share it. Then open an issue on
[GitHub](https://github.com/punktfunk/client-ps5/issues).