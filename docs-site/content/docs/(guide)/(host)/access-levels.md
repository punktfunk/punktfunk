---
title: Access levels
description: Choose what each paired device may do and for how long — presets, single grants, temporary access, couch co-op, and what access doesn't cover.
---

Give each paired device only what it needs: a friend's phone as a second controller for the
evening, a TV that plays but never types, a spectator who only watches. The host enforces it, and
nothing a client sends can widen its own access.

Pick the access when you
[approve a device or show a pairing PIN](/docs/pairing#choosing-access-when-you-admit-a-device). For
a friend outside your home network, pick it when you
[make the invite](/docs/friends-over-the-internet#invite-a-friend).
Change it later in the console: **Devices** → the device's **Edit access**. Each row shows the
device's level and the time it has left. Pairing a device again keeps its access.

## The three presets

| Access level | The device can |
|---|---|
| **Full control** | Do everything: keyboard, mouse, controllers, clipboard, microphone, launching games, host power, managing the host, choosing its screen. A plain **Approve** gives this. |
| **Controller only** | Send controller input. Each of its controllers is added on the host, with rumble and controller audio. |
| **View only** | Watch and listen, and send nothing. |

A hand-picked mix shows as **Custom**.

## Individual grants

Under **Advanced** in the access dialog:

| Grant | Covers |
|---|---|
| **Controller** | Buttons, sticks and motion, the host's virtual controllers, rumble and controller audio. |
| **Mouse, touch and pen** | Mouse, scroll, touch and pen input. |
| **Keyboard** | Key presses. |
| **Clipboard** | The [shared clipboard](/docs/clipboard) and [sending files](/docs/clipboard#send-files-to-the-host), when the host's own clipboard setting allows it too. Without it the client's clipboard control is greyed out. |
| **Microphone** | Sending the client's microphone to the host. |
| **Launch games** | Starting a title from the [library](/docs/game-library) when connecting. Without it, such a connect is refused with a message; the library stays visible. |
| **Host power** | Sleep, restart and shut down the host from the client ([Host power](/docs/host-power)). |
| **Manage host** | [Updating the host](/docs/updating#from-a-paired-client) from the client, [releasing kept screens](/docs/virtual-displays#release-from-a-paired-client), pausing a title's download and removing a downloaded title from the client's library. **Launch games** already starts a download. Pairing, access, plugins and host settings stay in the console. |
| **Choose its screen** | Picking the screen the device streams, in its own app ([Screen](/docs/client-settings#screen)). Without it the device gets what **Displays** or its **Display settings…** say. |

**Controller only** leaves out **Launch games**, so you choose what runs. Tick it to let a guest
pick games.

## Temporary access

**Access expires** takes **Never**, **In 1 hour**, **In 4 hours**, **In 8 hours**, **Until they
disconnect**, or **Custom…** hours. **Approve as guest** is Controller only for 4 hours.

- Times run on the host's clock.
- A streaming device gets a warning 5 minutes and 1 minute before the end. Then its sessions end
  with "Your access to this host has expired." Other devices keep streaming.
- **Until they disconnect** removes the pairing a minute after the device's last session ends. If
  the device reconnects within that minute, it stays paired.
- **When the invite ends** is offered only while you make an [invite](/docs/friends-over-the-internet),
  with every access level, and is the default there. A friend who is playing at that moment keeps
  playing. Any other time you pick in an invite counts from when the device is let in.
- An expired device stays listed as **Expired**. Its next connect waits under **Waiting for
  approval**; approve it again with one click.
- A new expiry, **Expire now**, a changed level or **Unpair** reaches running sessions within
  moments.

Access belongs to the device: two sessions from one device share it.

## Couch co-op over JOIN

The **Play together** preset on **Displays** shares the screen with every device that connects, in
one click: see [Play together](/docs/play-together). The steps below do it for one device.

To add a second player to the game you're streaming:

1. Pair the guest's device **Controller only**.
2. In its **Display settings…**, set **A second device connects** to **Shares the screen**
   ([Per-device settings](/docs/virtual-displays#per-device-settings)).
3. The guest connects. **Now** on **Home** lists them with **Joined another stream**, and their
   controllers show up on your desktop next to yours. On a host with
   [profiles](/docs/profiles), the guest picks their profile when they connect, and the row shows
   it.

**Player** in a row's **⋯** under **Now** sets **Player 1** to **Player 4** for that session, and
the device keeps that player the next time it connects. A controller that is already plugged in
keeps its player until it reconnects. If another running session asked for that player first, it
stays theirs. Clients show the player number, such as *player 2*, in the
[stats overlay](/docs/stats).

## Changing a live session

**Access level** in a row's **⋯** under **Now** changes one running session: hand a view-only
friend the controller, and take it back when it's your turn. It changes that session only, never
goes beyond what the device is paired for, and ends with the session. Resolution, bitrate and
keyframe requests are never restricted, because they shape only that device's own stream.

## What access doesn't cover

> **A view-only guest still sees your whole desktop.** Access governs what a device sends in, not
> what it sees. A guest on a shared desktop watches and hears everything, notifications included.
> A friend invited with **My screen** sees your monitor even while you stream nothing.

- **Moonlight devices** always have full control. The console shows **Always full control**.
- **Older Punktfunk clients** are enforced the same way but can't explain it: no access chip, no
  expiry warnings, and an ungranted keyboard does nothing. If a guest says their keyboard is dead,
  check their access, then their client version.

Current clients don't capture input the device isn't allowed to send, and hide controls it can't
use. They show the access and the time left in the [stats overlay](/docs/stats), and show expiry
warnings whatever the overlay is set to.
