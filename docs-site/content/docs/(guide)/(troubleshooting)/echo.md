---
title: Why do I hear myself
description: Stop an echo while streaming — device speakers, Windows mic monitoring, host speakers, voice chat on the host and virtual mixers.
---

Hearing your own voice a moment late means a loop in one of five places. Check them in order; the
first two cover most cases.

## Your device's speakers

Your device's microphone picks up the stream playing from its speakers and sends it back.

Use headphones. **Echo cancellation** in [client settings](/docs/client-settings#audio) is on by
default and removes some of the echo; how much depends on the device. To stop talking for a moment,
[mute your microphone](/docs/shortcuts#muting-your-microphone) without leaving the stream.

## "Listen to this device" and app monitoring (Windows hosts)

Windows or an app plays the Punktfunk microphone out of the host's speakers, and the stream sends
it back.

- Windows: **Sound settings** → **More sound settings** → **Recording**, double-click **Punktfunk
  Microphone**, and on the **Listen** tab untick **Listen to this device**.
- Apps: turn off microphone monitoring, such as Discord's **Mic Test** or OBS's **Monitor audio**
  on a mic source.

## The host's own speakers

With **Host** → **Where audio plays** set to **Device and host** or **Host's own output**, the
host's speakers play the stream too, and your device's microphone hears them when you stream from
the same room. Set it back to **Device only**, or turn the host's speakers down.

## Voice chat running on the host

Friends streaming from your host hear themselves when a voice chat app runs on the host, because
the stream carries that app's sound. On a Linux or Windows host, set **Host** → **Voice chat** to
**On the host**:
[Voice chat while they play](/docs/friends-over-the-internet#voice-chat-while-they-play).

## Virtual mixers (VoiceMeeter and friends)

A VoiceMeeter strip that hears the Punktfunk microphone and feeds the streamed output makes a loop.
Take the microphone off every strip that reaches that output.
