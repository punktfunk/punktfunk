---
title: Stream a real monitor
description: Show every device one of your real monitors instead of a virtual display — pick it in the console or pin it in host.env.
---

Pick one of your monitors on the **Displays** page of the [web console](/docs/web-console), and the
devices that connect see that monitor instead of a [virtual display](/docs/virtual-displays) of
their own.

## Stream a real monitor instead

**Linux, Windows and macOS hosts.** In **Screens**, click **Stream this monitor** on a monitor's
row. Each device that connects then streams that monitor instead of getting its own virtual
screen, and the button reads **Streamed to devices**. Click it again to give each device its own
screen again.

A device's own setting outranks this: one you set in its
[display settings](/docs/virtual-displays#per-device-settings), or one it picked in its app when its
access includes **Choose its screen**. Only one device streams a monitor at a time: a device set to
a monitor that another device is already streaming gets its own screen for that session. Friends you
invited with [**My screen**](/docs/friends-over-the-internet#what-your-friend-sees) don't count: any
number of them see the monitor beside that device.

- The host never changes the monitor, so keep-alive, **Your monitors while streaming** and the
  screen layout don't apply.
- The resolution is the monitor's; the device scales the picture to fit.
- Absolute mouse and pen input lands on that monitor.
- On Linux it works on KWin, GNOME, Sway, Hyprland, niri (stock niri too), Umbriel, mango and
  gamescope Game Mode, without asking which screen to share. A nested or headless gamescope has
  no monitor to list.
- On Windows the pointer is part of the picture, but Windows permission prompts and the lock
  screen are not: the stream keeps showing the desktop behind a prompt, while your input goes to
  the prompt. A device that connects while the PC is locked, signed out or showing a prompt gets a
  virtual screen instead, so you can sign in or answer it. The next connection after that streams
  the monitor again: the host turns it back on, and windows left on the virtual screen move to it.

On Linux, monitors are named by their connector (`HDMI-A-1`, `DP-2`). On Windows a monitor
carries its Windows display name (`\\.\DISPLAY1`), and on a Mac a display number; the console
shows these names. On Linux and macOS, `punktfunk-host list-monitors` lists them too
([Host CLI](/docs/host-cli#list-monitors)).

To pin a monitor from the host instead, set `PUNKTFUNK_CAPTURE_MONITOR=HDMI-A-1` in
[`host.env`](/docs/configuration). It overrides the console, which then shows the choice as locked.

## Troubleshooting

### The console won't let me pick a monitor

`PUNKTFUNK_CAPTURE_MONITOR` is set in `host.env`. Remove it and restart the host.

### A device streams its own screen instead of the monitor I picked

The monitor isn't connected, was renamed or switched off, another device is streaming it, or the
host runs in a different session. The host log names the reason. Pick a monitor listed in
**Screens** (on Linux and macOS, `punktfunk-host list-monitors` lists them too), or wait for the
other device to finish.
