---
title: Host power
description: Sleep, restart or shut down the host from the web console or a paired client, who may do it, and why an action can be refused.
---

Put the host to sleep from the couch when you're done, and [wake it](/docs/wake-on-lan) tomorrow.

| Host | **Sleep host** | **Restart host**, **Shut down host** | **Restart Punktfunk** |
|---|---|---|---|
| Linux | Yes | Yes | Yes |
| Windows | Yes | Yes | Yes |
| macOS | Yes | No | Yes |

- **Web console:** **Host** → the **⋯** beside the host's name. Each action asks for your console
  password.
- **Paired client:** the **Power** section on the host's details page, where **Wake host** also
  appears while the host sleeps. The Decky plugin lists the actions in the host's menu, and the
  [browser client](/docs/browser-client) under **Host actions** at the top of the library. They show
  only on a device with the **Host power** grant, which Full control includes
  ([access levels](/docs/access-levels)). Restart and shut down ask before they run.

## What happens

The host ends every stream first, and the clients say that the host is going to sleep or shutting
down. It also removes its virtual displays, so the next wake starts clean. A display you chose to
keep until you release it stays up, and so does a gamescope whose game you
[leave running](/docs/when-a-game-ends). If the screen is black after a wake, click **Release** in
**Displays**.

## While someone streams

While a device streams, the machine doesn't go to sleep on its idle timer. On a machine with seats,
a stream on any seat keeps it awake, but the monitor at the desk can still turn off. **Sleep host**
still works: it ends those streams first.

## Why an action can be refused

The host refuses with the reason:

- **Another device is streaming.** A guest can't pull the host out from under someone else's
  session. Your own session never blocks you, and the console is never blocked. On a machine with
  seats, a seat that doesn't answer counts as streaming.
- **The system said no.** A Linux host respects other programs' sleep inhibitors and refuses while
  another user is logged in locally. A machine that can't sleep lists **Sleep host** as
  unavailable, with the reason.
- **Linux: the host user isn't in group `punktfunk`.** The packages let that group sleep, restart
  and shut down the machine without a password prompt. Without it, the action shows as
  unavailable.
- **The device streams from a seat.** A seat's desktop can't sleep, restart or shut down the
  machine, because that would end every other seat too. Use the web console instead.

Moonlight clients have no power actions.

## Restart Punktfunk

**Restart Punktfunk**, in the same **⋯** menu, restarts the host service, not the machine. Streams
end the same way, and the service comes straight back. The console offers it when a
[setting](/docs/configuration#settings-in-the-web-console) applies only after a restart.

It needs something that starts the host again: `punktfunk-host` as a user service on Linux, the
Punktfunk Host service on Windows, the Punktfunk Host app on a Mac. A host started by hand in a
terminal shows it as unavailable.
