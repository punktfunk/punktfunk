---
title: Play together
description: Share one screen with friends who connect from their own devices, each with a controller.
---

Friends connect to your host from their own devices and share one screen: the same picture, the
same sound, and a controller each. Pick **Play together** for couch co-op, a party game, or
watching something together.

To give each device a screen of its own instead, keep the preset **Default**
([Pick a preset](/docs/virtual-displays#pick-a-preset)). A [seat](/docs/profiles#what-a-seat-can-do)
has only one screen, so a second device there can take the profile over instead
([When another device is playing](/docs/profiles#when-another-device-is-playing)). If you want to
play different games at the same time, or take turns, see
[Several people on one computer](/docs/several-people).

## Set it up

1. In the [web console](/docs/web-console), open **Displays** and click **Play together** under
   **When a device connects**. It applies from the next connection.
2. Let each friend in once. Their device's first connect waits in **Devices** under **Waiting for
   approval**. Click **Approve**, enter your console password, and click **Approve as guest**:
   controller only, for 4 hours ([Pairing](/docs/pairing#choosing-access-when-you-admit-a-device)).
   To give more or less, see [Access levels](/docs/access-levels).
3. Connect your own device first, then your friends connect theirs.

A host streams to four devices at once. A fifth waits until one of those streams ends
([Multiple devices at once](/docs/configuration#multiple-devices-at-once)).

For a friend outside your home network, send an invite with **My screen** instead of steps 1 and 2.
They join your stream whatever the preset is, and see your monitor while you play at the host itself
([Friends over the internet](/docs/friends-over-the-internet#what-your-friend-sees)).

## What everyone gets

- **The screen.** The first device to connect sets its resolution and refresh rate. Every device
  after it sees that screen fitted to its own display.
- **The sound.** Everyone hears the same audio. To mute one device, use its row under **Now** on
  **Home**.
- **Controllers.** Every device can bring controllers. Each controller becomes its own player, in
  the order it is first used. The player picker on a device's row under **Now** changes its
  number ([Access levels](/docs/access-levels#couch-co-op-over-join)).
- **One player, two controllers.** In that picker, **Shares Player 1** (or another number) lets two
  people play as one player. The buttons of both controllers count, and both rumble and show the
  game's light bar and trigger effects. Use it to help with a hard part, or to take turns in a game
  with no co-op. It lasts until that device disconnects.
- **The pointer and keyboard.** Keyboard, mouse and touch from every device drive the one desktop
  pointer and keyboard, as far as each device's access allows.

## Things to know

- **The size stays the same** while more than one device shares the screen. When someone resizes their
  window or rotates their phone, only their own picture is scaled. If your friends leave and you want
  a new size, resize the window again on a Linux host, or reconnect on a Windows host.
- **HDR is the same for everyone.** To join a screen in HDR, a device must have HDR on in its app. On a
  screen in SDR, everyone gets SDR, even on an HDR TV. See [HDR](/docs/hdr#hdr-on-a-shared-screen).
- **On a Windows host,** permission prompts and the lock screen show only on the first device.

### When the stream runs in Game Mode

These two rules apply on a Linux host that streams Steam's Game Mode or a game in
[gamescope](/docs/gamescope), the program Game Mode runs in:

- **Start games on the first device.** A game that someone picks on a joining device doesn't start.
  On other hosts, it starts on the shared desktop.
- **The first device sets the picture format:** 10-bit color, full color detail (4:4:4) and the color
  range. A device that can't show that format can't join, and the app says why.

## Troubleshooting

### A friend sees only the wallpaper, or a screen of their own

Their device has its own setting, and it overrides the preset. In **Devices**, open that device's
**Display settings…** and set **A second device connects** to **Follow host**.

### The app says the shared screen is in HDR

The screen is in HDR, and your friend's device didn't ask for HDR. Turn on HDR in the app on that
device ([HDR per client](/docs/hdr#per-client)). If its display can't show HDR, end every stream, turn
off HDR on the device that connects first, and connect again.

### The app says the device can't show the shared screen

The first device set a picture format that your friend's device can't show, such as 10-bit color or
4:4:4. End every stream and connect your friend's device first. The picture then has a format it can
show, and the other devices can join.

If the message is about the video codec, set the same codec in the apps on both devices.

### The app says the first device connected before the screen could be shared

Disconnect the first device and connect it again. Then your friend can join.

### A friend's game didn't start

In [Game Mode](#when-the-stream-runs-in-game-mode), start the game on the first device. Your friend
sees it on the shared screen. On other hosts, a guest needs the permission **Launch games**
([Individual grants](/docs/access-levels#individual-grants)).
