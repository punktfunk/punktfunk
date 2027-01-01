---
title: Controller speaker and haptics
description: Feel a game's DualSense haptics and hear the controller's speaker while you stream, and fix it when nothing happens.
---

Some games play fine vibrations through a DualSense, called haptics, and sounds through its built-in
speaker. Punktfunk sends both to the DualSense in your hands. It is on by default, so if you have
what this page lists, start a stream and play.

## What you need

- **A DualSense or DualSense Edge**, connected to the device you play on:

  | You play on | How to connect it |
  |---|---|
  | Linux, Windows | USB or [Bluetooth](#over-bluetooth) |
  | Android 12 to 14, 16 QPR2, 17 and newer | USB or [Bluetooth](#over-bluetooth) |
  | Other Android versions | USB |
  | Mac | USB, one controller at a time |
  | PS5 | As usual, paired with the console |
  | iPhone, iPad, Apple TV | Not available |

- **A Linux or Windows host.** A Mac host sends neither.
- **On a Linux host**, a game that runs with **GE-Proton 11-5 or newer**. Steam's own Proton doesn't
  pass on controller audio.
- **On a Windows host**, Steam installed, because the controller's audio device uses a driver that
  comes with Steam.

## Settings

| Where | Setting | Default |
|---|---|---|
| Web console, **Host → Audio** | **Controller speaker**, for the haptics too | On |
| [App](/docs/client-settings#input) on Linux, Windows, Android | **Controller haptics** | On |
| App on Linux, Windows, Android | **Controller speaker** | On |
| App on Android, for a controller on USB | **DualSense over USB** | On |

On a Mac and a PS5 there is no separate setting. Turning off **Controller rumble** stops the haptics
too.

To make one controller's speaker quieter, open the **Controllers** tab of the [controller
interface](/docs/clients#the-controller-interface) and set **Speaker volume** below the
controller. At 100 % you hear what the game sends.

## Nothing happens

On Linux and Android, first [test the controller without a host](#test-the-client-without-a-host). If
the test works, the problem is on the host or in the game.

### On a Linux host

Add these to the game's launch options in Steam, one line at a time, until one works. Start with the
first:

```text
PROTON_DUALSENSE_HAPTICS_PREFER_NON_EVENT=1 %command%
```

```text
PROTON_SONY_WINDOWS_DEVICE_NAMES=1 PROTON_KEEP_SONY_AUDIO_ENDPOINT_VISIBLE=1 %command%
```

*Death Stranding Director's Cut* needs `PROTON_DUALSENSE_SPLIT_AUDIO=1 %command%`.

If none of them works, turn on **DualSense over USB/IP** in the web console and start a new stream.
It is under **Host → Input** once you turn on **Show advanced**. The game then sees the DualSense as
a USB controller with a sound card of its own, and some games play audio only on one like that. It
needs the [`punktfunk` group](/docs/gamescope#the-punktfunk-group); without it, the controller works
as before.

You don't need to set anything to **Pro Audio** on the host, as guides for a DualSense on Linux tell
you. The controller that the game sees already has the outputs that haptics need.

### On a Windows host

In the web console, open **Diagnostics → Troubleshooting**. If it says **The controller speaker
doesn't accept 4-channel audio**, update Steam and restart the host. If the message stays, open
PowerShell as administrator and run:

```powershell
punktfunk-host pad-endpoint repair
punktfunk-host service restart
```

A Windows host sends audio to one controller. For up to four, set `PUNKTFUNK_PAD_AUDIO_SLOTS` in
[`host.env`](/docs/configuration).

### On any host

- **A DualSense plugged into the host can take the audio.** Some games find that one first. Unplug
  it while you stream.
- **Haptics work, but the speaker is silent.** Some games switch the controller's sound to its
  headphone jack. To send it back to the speaker, try other values for `PUNKTFUNK_PAD_SPEAKER_PATH`
  and `PUNKTFUNK_PAD_SPEAKER_VOLUME` on the device you play on. See [settings for the
  apps](/docs/configuration#client-side-native-clients).
- **To see how far it gets**, read the [host log](/docs/report-an-issue#logs-without-the-console):

  | The log says | Meaning |
  |---|---|
  | `pad-audio nodes minted` (Linux) | The host has set up the controller's speaker |
  | `pad audio streaming` | The host sends the game's audio to your device |
  | `DS5 title asserted haptics-select` | The game found the controller and uses haptics instead of rumble |

## Test the controller without a host [#test-the-client-without-a-host]

On Android, open **Settings → Connected controllers** and tap **Test haptics**.

On Linux, plug the DualSense in over USB and run this on the device you play on:

```sh
punktfunk-session --pad-audio-test
```

In a Flatpak install, the Steam Deck included:

```sh
flatpak run --command=punktfunk-session io.unom.punktfunk --pad-audio-test
```

The controller should buzz for three seconds. Add `--speaker` to test its speaker, or `--seconds 10`
to test for longer.

## Over Bluetooth

There is nothing to install or switch. A few things differ from USB:

- Haptics feel a little softer.
- The controller's headphone jack and microphone stay off.
- On Android, allow the Bluetooth request. One controller at a time plays haptics and sound.

## The app on Linux [#on-a-linux-client-the-pads-own-profile-matters-too]

Most Linux systems treat a DualSense on USB as a stereo speaker, which leaves out the haptics. So
during a stream the app switches the controller's sound card to the **Pro Audio** profile, and
switches it back afterwards. SteamOS doesn't need this.

- **If the haptics stay off in the Flatpak app**, it may not be allowed to switch the profile. Set
  the controller's **Profile** to **Pro Audio** in your sound settings.
- **If you use the DualSense's own microphone**, the switch interrupts it, and that stream uses your
  default [microphone](/docs/client-settings#audio) instead.
- **If the app was killed during a stream**, the controller stays on Pro Audio until you plug it in
  again or restart.
- **To choose the profile yourself**, set `PUNKTFUNK_PAD_AUDIO_PROFILE=0` for the app and pick a
  profile with four channels.
