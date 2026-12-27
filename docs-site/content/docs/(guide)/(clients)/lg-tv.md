---
title: LG TV
description: Install the Punktfunk app on an LG TV with webOS 3.5 or newer, pair it with your host, play, and calibrate HDR.
---

Stream games from your Punktfunk host to an LG TV, in up to 4K at 120 Hz with HDR, and play with a
controller or the Magic Remote. The app isn't in the LG Content Store. You install it from the
Homebrew Channel, a free app store for LG TVs, or from a computer.

What you get depends on the TV's webOS version, which the TV shows in its settings. LG names newer
versions after the year: webOS 24 is version 9, and webOS 25 is version 10.

| | webOS 3.5 to 4.x | webOS 5 or newer |
|---|---|---|
| Codecs | H.264 | H.264, HEVC and AV1 |
| Picture | No HDR | Up to 4K at 120 Hz, with HDR |
| Sound | Stereo | Stereo, 5.1 or 7.1 |

## 1. Install the app

If the TV already has the **Homebrew Channel**, open it, pick **Punktfunk** and install it. On webOS
3.5, Punktfunk isn't in that list.

Otherwise, install the app from a computer:

1. On the TV, [turn on Developer Mode](https://www.webosbrew.org/devmode/). You need a free LG
   developer account and the **Developer Mode** app from the LG Content Store. The TV restarts.
2. Open the **Developer Mode** app again and turn on **Key Server**.
3. On a computer in the same network, install
   [webOS Dev Manager](https://github.com/webosbrew/dev-manager-desktop/releases/latest). It runs on
   Windows, macOS and Linux.
4. Add your TV in Dev Manager.
5. Pick **Punktfunk** from its list of Homebrew apps and install it. On webOS 3.5, download the `.ipk`
   file from the [latest release](https://github.com/punktfunk/client-webos/releases/latest) and
   install that file instead.

**Developer Mode runs out after 1000 hours**, and the TV then removes every app you installed this
way. To prevent that, open the **Developer Mode** app now and then and extend the time.

## 2. Pair with your host

1. Open **Punktfunk** on the TV. The app lists the hosts it finds on your network.
2. Pick your host and choose **Request access**.
3. In the host's [web console](/docs/web-console), open **Devices** and
   [approve the TV](/docs/pairing#approve-it-from-the-console-no-pin). You can use a
   [PIN](/docs/pairing#pair-with-a-pin) instead.

If your host isn't listed, choose **Add host** and type its address. A host you add this way pairs
with a PIN only.

## 3. Play

Pick a game, or **Desktop** for the host's whole screen. You can use a controller, a USB keyboard and
mouse, or the remote, which points and clicks on the host's desktop.

- **To leave the stream**, hold **Back** on the remote, then choose **End stream**.
- **To open [quick actions](/docs/shortcuts#the-quick-action-dial)**, hold the remote's **Yellow**
  button.

The remote's other buttons are on [Shortcuts](/docs/shortcuts#with-a-tv-remote).

**For 120 Hz**, set **Refresh rate** to 120 in the app's settings. The app starts at 60 Hz, on a
120 Hz TV too. HEVC is the best codec for 120 Hz.

**Bitrate** adjusts to your network on **Automatic**. You can also set a fixed rate, up to 400 Mbit/s.
If that is more than the TV can decode, the app tells you during the stream.

A fixed rate doesn't adapt to your network. If the picture freezes for short moments, lower the rate or
go back to **Automatic**.

## Calibrate HDR

Calibrating tells the host how dark and how bright your TV can get, so HDR games keep their detail in
shadows and highlights. You do it once. It needs webOS 5 or newer and a TV with HDR.

1. In the app's menu, press the remote's **Blue** button. A test pattern appears.
2. **Minimum luminance**: lower it until the pattern is no longer visible, then press **OK**.
3. **Maximum luminance**: in the TV's own picture settings, set **Tone Mapping** to **HGIG**. Then
   raise the value until the pattern is no longer visible, and press **OK**.
4. **Max full frame luminance**: raise it one notch at a time, with a pause after each. Stop when the
   screen no longer gets brighter, and press **OK** to save.

Left and right on the remote change the value. **Back** leaves without saving.

What the host needs for HDR is on [HDR](/docs/hdr).

## Settings for LG TVs only

These settings are only in the app for LG TVs. The advanced ones appear after you turn on **Show
advanced** under **General**. All other settings are on [Client settings](/docs/client-settings).

| Setting | Where | Default | What it does |
|---|---|---|---|
| **Game picture mode** | **Display**, advanced | On | Switches the TV to its Game picture mode while you stream, then back to the mode you had |
| **Audio processing** | **Audio**, advanced | **Software** | **Offload** lets the TV decode the sound, which leaves the app more processor time. Not every TV supports it, and webOS 4 and older always use **Software** |
| **Long press to right-click** | **Input** | Off | Holding the remote's OK button right-clicks. When off, OK always left-clicks |
| **Controller microphone** | **Controllers**, advanced | Off | Sends the microphone of a DualSense connected by cable to the host, unless it's muted on the controller |

## DualSense

What a DualSense can do depends on the webOS version and on how you connect it:

| Connection | What works |
|---|---|
| Bluetooth or cable, webOS 10 (webOS 25) or newer | Buttons, touchpad, motion, haptics, adaptive triggers, the controller's speaker and the light bar |
| Bluetooth, older webOS | Buttons and sticks only |
| Cable, older webOS | Buttons, sticks, touchpad and motion |

## What doesn't work

- The app has no microphone of its own. Only a DualSense on a cable can send one.
- The shared clipboard doesn't work.
- The app can't use [PyroWave](/docs/pyrowave).

## Update

- **From the Homebrew Channel:** open it, pick **Punktfunk** and update it there.
- **From a computer:** install the new version with Dev Manager, the same way as the first time.

**To get new builds early**, open **Configuration** in the Homebrew Channel, choose **Add repository**
and enter `https://raw.githubusercontent.com/punktfunk/client-webos/main/repo.json`. The list then
also shows **Punktfunk (beta)**, a build of every change. It replaces the normal app.

## Remove

Remove **Punktfunk** from the TV's app launcher, as you remove any other app. Then open **Devices** in
the host's web console and unpair the TV.

## Troubleshooting

### Punktfunk is gone from the TV

Developer Mode ran out or was turned off, and the TV removed the apps installed with it. Turn it on
again and [install the app](#1-install-the-app).

### "This TV doesn't let the app use its video decoder"

This happens on some TVs with webOS 3.5 to 4.x. Developer Mode can load the missing file:

1. Turn **Developer Mode** off in its app and restart the TV. This removes every app you installed with
   it.
2. Turn **Developer Mode** on again.
3. Install Punktfunk again.

On a rooted TV, use the script from the
[app's README](https://github.com/punktfunk/client-webos#this-tv-blocks-the-app-from-its-video-decoder)
instead.

### HDR stays off

Check that **10-bit HDR** is on in the app's settings and that **Video codec** isn't set to H.264.
The TV needs webOS 5 or newer. The host's side is on [HDR](/docs/hdr#troubleshooting).

### The host isn't in the list

Check that the host is on and on the same network as the TV. Then choose **Add host** and type the
host's address. If that doesn't work either, see
[Troubleshooting: connecting](/docs/troubleshooting-connect).

### Report a problem

Send the app's log to the host first: open the host's options, then **Host details… → Logs → Send
logs to host**. You find it in the web console under **Diagnostics** → **Troubleshooting**. It names
your hosts and their addresses, so read it before you share it. Then open an issue on
[GitHub](https://github.com/punktfunk/client-webos/issues).