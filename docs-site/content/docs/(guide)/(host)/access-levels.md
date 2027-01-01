---
title: Access levels
description: Choose what each paired device may do on your host and for how long, such as a friend's controller for one evening.
---

Give each paired device only what it needs: a friend's phone as a second controller for the
evening, a TV that plays but never types, or a device that only watches. The host checks this, so a
device can't give itself more.

You choose the access when you
[approve a device or show a pairing PIN](/docs/pairing#choosing-access-when-you-admit-a-device). For
a friend outside your home network, you choose it when you
[make the invite](/docs/friends-over-the-internet#invite-a-friend).

To change it later, open **Devices** in the web console and click the access shown in the device's
row. That opens **Edit access**. The row also shows how much time the device has left. Pairing a
device again keeps its access.

## The three levels [#the-three-presets]

| Access level | The device can |
|---|---|
| **Full control** | Do everything: keyboard, mouse, controllers, clipboard, microphone, starting games, host power, managing the host and choosing its screen. **Approve** gives this unless you change it. |
| **Controller only** | Send controller input. Its controllers appear on the host, with rumble and controller sound. |
| **View only** | Watch and listen, and send nothing. |

A mix that you picked yourself shows as **Custom**.

## Individual grants

**Advanced** in the same dialog lists what the levels are made of. Turn on each one the device needs:

| Grant | What it allows |
|---|---|
| **Controller** | Buttons, sticks and motion, with rumble and controller sound. |
| **Mouse, touch and pen** | Mouse, scroll, touch and pen input. |
| **Keyboard** | Key presses. |
| **Clipboard** | The [shared clipboard](/docs/clipboard), [sending files](/docs/clipboard#send-files-to-the-host) and [dragging files out](/docs/clipboard#drag-files-out-of-the-host), if the host's own clipboard setting is on too. |
| **Microphone** | Sending the device's microphone to the host. |
| **Launch games** | Starting a game from the [library](/docs/game-library), which includes downloading it. Without it the device still sees the library, but can't connect with a game picked. |
| **Host power** | Putting the host to sleep, restarting it and shutting it down ([Host power](/docs/host-power)). |
| **Manage host** | [Updating the host](/docs/updating#from-a-paired-client), [releasing kept screens](/docs/virtual-displays#release-from-a-paired-client), pausing a game's download and uninstalling a downloaded game. Pairing, access, plugins and host settings stay in the web console. |
| **Choose its screen** | Picking the [screen](/docs/client-settings#screen) that the device streams, in its own app. Without it, the device gets the screen you set in the console. |

**Controller only** doesn't include **Launch games**, so you choose what runs. Turn it on to let a
guest pick games.

## Temporary access

**Access expires** offers **Never**, **In 1 hour**, **In 4 hours**, **In 8 hours**, **Until they
disconnect** and **Custom…**, a number of hours. **Approve as guest** gives **Controller only** for
4 hours.

- **When the time is up**, the device's stream ends with "Your access to this host has expired." It
  gets a warning 5 minutes and 1 minute before. Other devices keep streaming.
- **To let the device back in**, let it connect again. It then waits under **Waiting for approval**
  on **Devices**.
- **Until they disconnect** removes the device a minute after its last stream ends. A device that
  reconnects within that minute stays paired.
- **When the invite ends** appears only while you make an
  [invite](/docs/friends-over-the-internet), and is the default there. A friend who is playing at that
  moment keeps playing. Any other time you pick for an invite counts from when you let the device in.
- **To end it early**, click **Expire now** in **Edit access**, or **Unpair** the device. Both act
  within moments, also in the middle of a stream.

The access belongs to the device, so two streams from one device share it.

## Play together on one screen [#couch-co-op-over-join]

To share your screen with every device that connects, pick the **Play together** preset on
**Displays**: see [Play together](/docs/play-together).

To share it with one guest only:

1. Pair the guest's device with **Controller only**.
2. Open **Display settings…** on the device's row, and set **A second device connects** to **Shares
   the screen** ([Per-device settings](/docs/virtual-displays#per-device-settings)).
3. Start your stream, then let the guest connect. **Home** lists the guest under **Now** with
   **Joined another stream**, and their controller works beside yours. On a host with
   [profiles](/docs/profiles), the guest picks a profile when they connect.

### Choose who is player 1

In the row's **⋯** under **Now**, set **Player** to **Player 1** to **Player 4**. The device keeps
that number the next time it connects.

- A controller that is connected already keeps its number until it reconnects.
- If another device that is streaming asked for that number first, it keeps it.
- The app shows the number, such as *player 2*, in the [statistics](/docs/stats).

## Change the access of a running stream [#changing-a-live-session]

**Access level** in a row's **⋯** under **Now** changes the access of that one stream, until it ends.
For example, pair a friend with **Controller only**, set the stream to **View only** while it is your
turn, and set it back when it is theirs.

When a device loses **Controller**, its controllers disconnect from the game, and some games pause
then. They come back with the same player numbers. While another device
[shares the player](/docs/play-together#what-everyone-gets), the game keeps that controller.

It can't give a device more than it was paired with. For that, change the device's access on
**Devices**.

## What access doesn't cover

> **A view-only guest still sees your whole desktop.** Access limits what a device can do, not what it
> sees. A guest on a shared desktop sees and hears everything, notifications included. A friend you
> invited with **My screen** sees your monitor even while you stream nothing.

- **What a device gets on a profile in use.** **View only** limits only what a device sends. What it gets
  on a profile that another device is playing follows its **A second device connects** setting
  ([When another device is playing](/docs/profiles#when-another-device-is-playing)). Give a device that
  should watch along **Shares the screen**.
- **Moonlight devices** always have full control. The console shows **Always full control**.
- **An outdated Punktfunk app** follows the same limits but doesn't explain them: a keyboard without
  the grant does nothing. If a guest says that their keyboard doesn't work, check their access, then
  [update their app](/docs/update-client).

An up-to-date app hides the controls that the device can't use. It shows the access and the time left
in the [statistics](/docs/stats), and the expiry warnings even when the statistics are off.
