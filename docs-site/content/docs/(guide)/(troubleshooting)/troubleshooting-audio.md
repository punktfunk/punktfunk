---
title: Audio
description: Fixes for streamed audio that stutters, sounds worse than on the host, or lags behind the picture.
---

Fixes for the stream's sound. Hearing yourself? See [Why do I hear myself](/docs/echo). Audio
quality and lossless audio are [host settings](/docs/configuration#settings-in-the-web-console).

## Linux

### Audio stutters, and only the audio (Linux)

Something has linked the host's virtual output to another audio device, and that device now sets
the stream's timing. The host log warns `our audio capture group is being clocked by another node`
and names the device in `driver=`.

Remove the link. It's usually a loopback ("listen to this device") from the host's output to a real
device. A sound card reached over the network (VirtualHere, USB/IP) is the worst case, because its
timing doesn't survive the network: turn its profile off (KDE: **Audio** → the device →
**Profile** → **Off**).

Without that warning, treat it like any other stutter:
[Stutter, drops, or high latency](/docs/troubleshooting-stream#stutter-drops-or-high-latency).

### Lossless at a higher rate is missing after a reconnect (Linux)

A gamescope screen held by [keep-alive](/docs/virtual-displays#keep-alive) keeps the sample rate of
the first session on it, for every game started there. Start at 48 kHz, and a reconnect that asks
for 96 kHz gets Opus. Surround isn't affected.

Click **Release** on the screen in **Displays**, which ends the game, then start it again.

### A game on its own screen plays on the host, or in another stream (Linux)

A game that talks to PipeWire directly, not through PulseAudio, isn't tied to its gamescope screen.
It plays to the box's default output: the host's speakers, or the stream of the device that last
connected.

### Voice chat and desktop apps are missing from a game's stream (Linux)

A game on its own gamescope screen streams only its own sound when a device keeps the host playing
(**Play audio on** set to **This device and the host** or **The host**). Apps outside the game, such
as voice chat, play on the host's speakers and not in the stream.

## Windows

### Streamed audio sounds worse than the host does

The output device the host captures runs below 48 kHz, or with fewer channels than the stream. The
host log warns `capturing an endpoint that …` and names the device.

- Raise that device's format to 48000 Hz or more in Windows' sound settings.
- A Bluetooth headset in hands-free mode runs at 16 kHz mono or less. Switch it to its stereo
  profile.
- To capture a different device, set `PUNKTFUNK_LOOPBACK_DEVICE` in `host.env` to part of its name.

## Any host

### Audio lags behind the picture

The client's audio buffer shrinks itself back when it grows too deep, so lasting lag is rare.

- Reconnect once. If the lag is gone, it had built up over time; if not, something else adds it.
- Check the `audio playback` line in the client's log for a rising `underruns` count. It means the
  buffer runs dry, which is a network or CPU problem. [Send the log to the host](/docs/report-an-issue)
  to read it.
- Use a wired connection or 5 GHz Wi-Fi. A steadier network lets the buffer stay smaller.
