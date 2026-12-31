---
title: Stream a real monitor
description: Show your devices what is on one of the host's monitors, instead of giving each device a virtual display.
---

Pick one of your monitors, and the devices that connect see that monitor. By default, each device gets
a [virtual display](/docs/virtual-displays) of its own instead. This works on Linux, Windows and macOS
hosts.

## Pick the monitor

- **For every device:** open **Displays** in the [web console](/docs/web-console). Under **Screens**,
  click **Stream this monitor** on the monitor's row. The button then reads **Streamed to devices**.
  Click it again to give each device its own screen back.
- **For one device:** open **Devices** in the console and pick the monitor in the device's
  [**Display settings…**](/docs/virtual-displays#per-device-settings). Or pick it in the app on that
  device, in the host's [**Screen**](/docs/client-settings#screen) section, if the device's
  [access](/docs/access-levels#individual-grants) includes **Choose its screen**.

A device that is streaming a monitor moves to the monitor you pick at once. Any other change applies
from the next connection. A device's own choice overrides the one for every device.

## What to expect

- The stream has the monitor's resolution, and the device scales the picture to fit.
- The host doesn't change the monitor or your other monitors. The settings for kept screens, for your
  monitors while streaming and for arranging screens have no effect.
- A mouse click, a touch or the pen lands on that monitor.
- Only one device streams a monitor at a time. A second device that is set to the same monitor gets a
  screen of its own. Friends you invited with
  [**My screen**](/docs/friends-over-the-internet#what-your-friend-sees) are the exception: any number
  of them see the monitor too.

**On Windows**, the stream can't show permission prompts or the lock screen. It keeps showing the
desktop behind a prompt, while your input goes to the prompt. To answer a prompt or sign in, connect
again: a device that connects while the PC is locked, signed out or showing a prompt gets a virtual
display, which shows it. The next connection after that streams the monitor again.

Also on Windows, a device stays on its monitor when the one you pick is connected to another graphics
card. It streams that monitor from the next connection.

**On Linux**, this works on KDE Plasma, GNOME, Sway, Hyprland, niri, Umbriel, mango, Aqueous and in
Steam's Game Mode, and no window asks you which screen to share. A gamescope that shows on no monitor, such as one
the host started for a stream, has nothing to pick.

## Set the monitor in host.env

To fix the monitor for every device, set `PUNKTFUNK_CAPTURE_MONITOR` in
[`host.env`](/docs/configuration), for example `PUNKTFUNK_CAPTURE_MONITOR=HDMI-A-1`. It overrides
every choice in the console and the apps, and the console shows it as locked.

| Host | A monitor's name |
|---|---|
| Linux | Its connector, such as `HDMI-A-1` or `DP-2` |
| Windows | Its display name, such as `\\.\DISPLAY1` |
| macOS | Its display number |

**Screens** shows these names. On Linux and macOS, `punktfunk-host list-monitors` lists them too
([Host CLI](/docs/host-cli#list-monitors)).

## Troubleshooting

### The console won't let me pick a monitor

`PUNKTFUNK_CAPTURE_MONITOR` is set in `host.env`. Remove it and restart the host.

### A device streams its own screen instead of the monitor I picked

One of these is true, and the host's log says which:

- The monitor is switched off, isn't connected, or has another name now. Pick one that **Screens**
  lists.
- Another device is streaming that monitor. Wait until it stops.
- On Windows, the PC is locked, signed out or shows a permission prompt. Answer it, then connect again.
