---
title: Host power
description: Put the host to sleep, restart it or shut it down from the web console or a paired device, and see why it can refuse.
---

Put the host to sleep from the couch when you're done, and [wake it](/docs/wake-on-lan) the next day.

| Host | **Sleep host** | **Restart host**, **Shut down host** | **Restart Punktfunk** |
|---|---|---|---|
| Linux | Yes | Yes | Yes |
| Windows | Yes | Yes | Yes |
| macOS | Yes | No | Yes |

- **In the web console:** open **Host** and click the **⋯** beside the host's name. Each action asks for
  your console password.
- **In the app on a paired device:** open the host's page (**Host details…** in the host's menu) and go
  to **Power**. Restarting and shutting down ask you to confirm. While the host sleeps, **Wake host**
  is there too.
- **In the Steam Deck plugin:** the actions are in the host's menu.
- **In the [browser client](/docs/browser-client):** click **Host actions** at the top of the library.

A device shows these actions only if its [access](/docs/access-levels#individual-grants) includes
**Host power**. **Full control** does. Moonlight devices have no power actions.

## What happens

The host ends every stream first, and the apps say that the host is going to sleep or shutting down.
It also removes its virtual displays. Two kinds of screens stay:

- a screen you set to [keep until you release it](/docs/virtual-displays#keep-alive)
- a gamescope with a game that you [left running](/docs/when-a-game-ends)

If the screen is black after the host wakes, open **Displays** in the web console and click
**Release**.

## The host doesn't sleep while someone streams

While a device streams, the host doesn't go to sleep by itself. On a host with
[seats](/docs/linux-seats), a stream on any seat keeps it awake, but the monitor at the desk can still
turn off. You can still click **Sleep host**: it ends the streams first.

## Why an action can be refused

The host tells you the reason:

- **Another device is streaming.** A paired device can't put the host to sleep, restart it or shut it
  down while somebody else is streaming. Your own stream doesn't count, and the web console can always
  do it. On a host with seats, a seat that doesn't answer counts as a stream.
- **The device streams from a seat.** Sleep or shutdown would end every other seat too. Use the web
  console instead.
- **The computer can't sleep.** **Sleep host** then shows as unavailable.
- **On Linux, another program blocks sleep, or another user is signed in.** Close the program, or sign
  the other user out.
- **On Linux, the system would ask for a password first.** Add the account that the host runs as to
  the `punktfunk` group, then restart the computer:

  ```sh
  sudo usermod -aG punktfunk "$USER"
  ```

## Restart Punktfunk

**Restart Punktfunk**, in the same **⋯** menu, restarts only Punktfunk, not the computer. Every stream
ends, and Punktfunk is back a moment later. The console offers it when a changed
[setting](/docs/configuration#settings-in-the-web-console) needs a restart.

It shows as unavailable if you started the host by hand in a terminal. Something has to start the host
again: the `punktfunk-host` user service on Linux, the Punktfunk Host service on Windows, or the
Punktfunk Host app on a Mac.
