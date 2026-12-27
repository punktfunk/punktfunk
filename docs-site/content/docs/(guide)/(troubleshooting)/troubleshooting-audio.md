---
title: Sound and microphone
description: Fixes for a stream without sound, a microphone nobody hears, and sound that stutters, lags or sounds worse than on the host.
---

Fixes for the stream's sound and for your microphone. If you hear yourself, see
[Why do I hear myself](/docs/echo).

## The common ones

### There is no sound

Check the device you play on first, then the host.

**On your device:**

1. Turn up the volume, and check that a phone isn't set to silent.
2. Look for **Muted on this device** or **Muted by the host** over the stream.
   - **Muted on this device**: open the [quick actions](/docs/shortcuts#the-quick-action-dial) and
     choose **Mute this stream** again.
   - **Muted by the host**: open the host's [web console](/docs/web-console), click **⋯** beside the
     stream on **Home** and choose **Unmute**.
3. In the app's settings under **Audio**, set **Play audio on** to **This device**. With **The
   host**, only the host's speakers play. The row shows when **Show advanced** is on, under
   **General**.
4. On Linux, Windows and a Mac, set **Speaker** to **System default**. A speaker that is gone reads
   **(not detected)**.

**On a Windows host:** Windows needs an output device whose sound the host can send. The host makes
its own from Steam's streaming audio driver, so install Steam and open it once. Steam doesn't have
to run after that. Without Steam, connect anything that plays sound: headphones, or a monitor or TV
with speakers.

The console says when a device is missing: **Host audio isn't ready: No game audio** on **Home**.
**Host** → **Details** → **Audio devices** names the devices in use:

| It says | What to do |
|---|---|
| **No game audio** or **Not set up** | Install Steam and open it once, or connect an output device. The host notices either by itself. |
| **Game audio is using a fallback device and may be silent until another audio output device is available.** | The same. |
| A device under **Game audio**, and the stream is still silent | Check the volume in the Windows taskbar while you stream. Turning it down turns down the stream. |

VoiceMeeter and virtual audio cables don't count as an output device here.

**On a Mac host:** allow **System audio** for Punktfunk Host in **System Settings** → **Privacy &
Security** → **Screen & System Audio Recording** → **System Audio Recording Only**.

**On a Linux host:** the host makes **Punktfunk Stream Speaker** the default output while you
stream. An app set to another output isn't in the stream. Move the app to the default output in your
desktop's sound settings.

### Nobody hears my microphone

1. In the app's settings under **Audio**, turn on **Stream microphone**. It is off by default. A
   phone, tablet or Mac then asks whether Punktfunk may use the microphone. Allow it.
2. Check that it isn't muted. Choose **Microphone** in the
   [quick actions](/docs/shortcuts#the-quick-action-dial), or press **Ctrl+Alt+Shift+V** on Linux and
   Windows or **⌃⌥⇧A** on a Mac, until the stream shows **Microphone live**. A mute carries over to the
   next stream.
3. In the voice chat or the game on the host, choose the right input: **Punktfunk Remote
   Microphone** on Linux, **Punktfunk Microphone** on Windows. The host makes it the default input
   while you stream, but an app set to one input keeps using that one.
4. In the web console, open **Devices** → the device's **Edit access**. **Controller only** and
   **View only** don't let a device send its microphone.
5. On a Windows host, install Steam and open it once. Until then, **Host** → **Details** → **Audio
   devices** says **No microphone**, or that game audio is using the device meant for the
   microphone. VB-Audio Virtual Cable works in place of Steam.

There is no microphone from an Apple TV, to a Mac host, or to a [seat on
Windows](/docs/windows-seats).

### Sound lags behind the picture [#audio-lags-behind-the-picture]

The app corrects a small delay by itself. If the sound stays late:

- Disconnect and connect again. If that fixes it, the delay had built up during the stream.
- Use a cable or 5 GHz Wi-Fi. On a steady network the app needs to hold back less sound.
- Bluetooth headphones and speakers add their own delay. Try the device's own speakers.

If it stays,
[send the app's log to the host](/docs/report-an-issue#2-send-the-clients-log-to-the-host). A rising
`underruns` count in its `audio playback` lines means that sound arrives too late over the network, or
that the device is too busy.

### Sound stutters

If the picture stutters too, start with
[The stream stutters or lags](/docs/troubleshooting-stream#the-stream-stutters-or-lags). If only the
sound stutters on a Linux host, see
[the next section](#audio-stutters-and-only-the-audio-linux).

## Linux host [#linux]

### Audio stutters, and only the audio (Linux)

Another audio device is linked to the host's **Punktfunk Stream Speaker** and sets its timing. The
host's log warns `our audio capture group is being clocked by another node` and names the device in
`driver=`.

Remove the link. It is usually a loopback, a "listen to this device" option that sends the sound on
to a real device. The worst case is a sound card reached over the network (VirtualHere, USB/IP). Turn
that card off: on KDE, open **Audio**, choose the device, and set **Profile** to **Off**.

### Voice chat and desktop apps are missing from a game's stream (Linux)

This happens when a game runs on its own gamescope screen and the app's **Play audio on** is **This
device and the host** or **The host**. The stream then carries only the game's sound, and everything
else, such as voice chat, plays on the host's speakers.

Set **Play audio on** to **This device**. To hear the game on the host as well, set **Host** →
**Audio** → **Where audio plays** to **Device and host** in the web console instead.

### A game on its own screen plays on the host, or in another stream (Linux)

A few games send their sound to PipeWire directly, not through PulseAudio. The host can't tie such a
game to its own screen, so it plays on the default output: the host's speakers, or the stream of the
device that connected last.

### Lossless at a higher rate is missing after a reconnect (Linux)

A game's gamescope screen that the host [keeps alive](/docs/virtual-displays#keep-alive) keeps the
sample rate it started with. If it started at 48 kHz, a reconnect that asks for 96 kHz gets Opus.
Surround isn't affected.

Click **Release** on the screen in **Displays**, then start the game again. Releasing the screen ends
the game.

## Windows host [#windows]

### Streamed audio sounds worse than the host does

The output device the host captures runs below 48 kHz, or with fewer channels than the stream. The
host's log warns `capturing an endpoint that` and names the device.

- Raise that device's format to 48000 Hz or more in Windows' sound settings.
- A Bluetooth headset in hands-free mode runs at 16 kHz mono or less. Switch it to its stereo
  profile.
- To capture a different device, set `PUNKTFUNK_LOOPBACK_DEVICE` to part of its name in
  [`host.env`](/docs/configuration).
