---
title: Why do I hear myself
description: Stop an echo while you stream, from your device's speakers, Windows' own playback of the microphone, the host's speakers or voice chat.
---

You hear your own voice a moment late when the sound of the stream gets back into it. This happens in
one of five places. Check them in order; the first two cover most cases.

## Your device's speakers

The stream plays from your device's speakers, and its microphone picks that up and sends it back.

Use headphones. **Echo cancellation** in the [app's audio settings](/docs/client-settings#audio) is on
by default and removes some of the echo. How much depends on the device. To stop talking for a moment,
[mute your microphone](/docs/shortcuts#muting-your-microphone). The stream goes on.

## "Listen to this device" and app monitoring (Windows hosts)

Windows or an app plays the Punktfunk microphone on the host, and the stream sends it back.

- Windows: **Sound settings** → **More sound settings** → **Recording**, double-click **Punktfunk
  Microphone**, and on the **Listen** tab untick **Listen to this device**.
- Apps: turn off microphone monitoring, such as Discord's **Mic Test** or OBS's **Monitor audio** on a
  microphone source.

## The host's own speakers

If you stream in the same room as the host, your device's microphone can hear the host's speakers. They
play along when **Host** → **Audio** → **Where audio plays** in the web console is set to **Device and
host** or **Host's own output**. Set it to **Device only**, or turn the host's speakers down.

## Voice chat running on the host

Friends who stream from your host hear themselves when a voice chat app runs on the host, because the
stream carries that app's sound. On a Linux or Windows host, set **Host** → **Audio** → **Voice chat**
to **On the host**:
[Voice chat while they play](/docs/friends-over-the-internet#voice-chat-while-they-play).

## Virtual mixers (VoiceMeeter and similar) [#virtual-mixers-voicemeeter-and-friends]

A VoiceMeeter strip can take in the Punktfunk microphone and send it to the output that is streamed.
Take the microphone off every strip that goes to that output.
