---
title: Monitors and virtual displays
description: What happens to your monitors while a device streams, how to keep them on or get them back, and every setting on the Displays page.
---

When a device connects, the host creates a virtual display for it: an extra screen with the
device's own resolution and refresh rate, which exists only for the stream. You decide what happens
to your monitors on the **Displays** page of the [web console](/docs/web-console).

## What happens by default

- **Your monitors turn off** while a device streams, and come back on when the stream ends.
  Everything on your desktop shows on the device. On a Mac, the monitors stay lit and show the
  stream's picture.
- **When the device disconnects**, its virtual display is removed at once.
- **A second device** gets a virtual display of its own on the same desktop.

## Keep your monitors on

| You want | Do this |
|---|---|
| Your monitors stay on, and the stream is an extra screen beside them | On **Displays**, pick the preset **Desk PC** |
| Your monitors stay on, and apps open on the device | On **Displays**, click **Customize** and set **Your monitors while streaming** to **Stay on, stream is main** |
| Your monitors stay on for one device only | In the app on that device, set the host's [**Screen**](/docs/client-settings#screen) to **Main screen** or **Second screen** |
| Only some of your monitors stay on | On **Displays**, find the monitor under **Screens** and pick **Stay on**. Windows and GNOME hosts don't offer this |
| The device shows what is on a monitor already | [Stream a real monitor](/docs/stream-a-monitor) |

A change applies the next time a device connects. With **Desk PC** or **Second screen**, the device
first shows only your wallpaper: your windows stay on your monitors until you move them over.

## Get your monitors back

Your monitors come back on when the last streamed screen is gone. If they stay dark:

1. **Wait twenty seconds.** When a connection drops, the host needs about eight seconds to notice.
   The **Default** preset then keeps the screen for ten more.
2. **Stop the other streams.** While another device streams to the same desktop, the monitors stay
   off.
3. **Release the kept screen.** Some presets keep a device's screen after it disconnects, so that it
   can come back to the same screen. Open the web console on your phone or another computer, go to
   **Displays** and click **Release all kept screens**.
4. **Restart Punktfunk**, from the [**⋯** menu on the **Host** page](/docs/host-power#restart-punktfunk),
   or restart the computer. The host turns the monitors back on when it stops, and after a crash when
   it starts again.

To stop it from happening again, pick **Desk PC**, or set
[After a device disconnects](#keep-alive) to **Remove its screen**.

If one monitor stays dark on a Windows host, see
[Disable monitor devices (PnP)](#disable-monitor-devices-pnp). If the TV of a PC in Steam's Game Mode
stays dark, see [Steam Game Mode](/docs/gamescope#troubleshooting).

### Release a kept screen from the app [#release-from-a-paired-client]

While the host keeps a screen, the Punktfunk app shows **Release kept screens** beside the
[host power](/docs/host-power) actions. It removes every kept screen, and your monitors come back
on. No stream ends, and a game on your desktop keeps running.

- The device needs **Manage host** in its [access](/docs/access-levels#individual-grants).
- A game that runs on a kept screen of its own closes with that screen, so the app asks first. The
  host refuses while another device left such a game running.

## Pick a preset

On **Displays**, click a preset under **When a device connects**. Point at one to preview it on the
map above. These presets belong to the host. The [presets in the app](/docs/presets-and-links) are
something else: they hold stream settings such as the resolution.

| Preset | For | After a device disconnects | Your monitors | A second device |
|---|---|---|---|---|
| **Default** | Most setups | Screen kept 10 s | Turn off | Gets its own screen |
| **Play together** | Friends playing or watching one screen | Screen kept 10 s | Turn off | Shares the screen |
| **Desk PC** | A PC you also use in person | Screen removed at once | Stay on | Gets its own screen |
| **Hot-desk** | One person moving between devices | Screen kept 5 min | Turn off | Takes over the stream |
| **Workstation** | Daily work on several screens you arranged yourself | Screen kept 5 min | Turn off | Gets its own screen |
| **No monitor** | A PC with no monitor | Screen kept until released | Turn off | Takes over the stream |

A new host has no preset yet. It behaves like **Default**, except that the screen goes away as soon
as the device disconnects.

**Save as preset…** saves the current settings as a preset of your own, including
[Dedicated game sessions](#dedicated-game-sessions). You can rename it, update it to the current
settings, or delete it. The built-in presets don't change Dedicated game sessions.

## Customize

**Customize** asks one question at a time, and only the ones your host supports. Each answer saves as
soon as you pick it.

### After a device disconnects [#keep-alive]

| Answer | What happens |
|---|---|
| **Remove its screen** | The screen goes as soon as the device disconnects |
| **Keep for** | The screen stays for the number of seconds you set, up to 24 hours. A device that reconnects in time gets the same screen back |
| **Keep until released** | The screen stays until you [release it](#get-your-monitors-back) or the host restarts |

> **With your monitors set to Turn off, they stay dark for as long as the screen is kept.** On a PC
> you also use in person, pick **Desk PC**.

- When you stop the stream yourself, the host skips the **Keep for** time and removes the screen at
  once. The time counts only after a dropped connection. It starts when the host notices that the
  device is gone, which takes eight seconds (**Disconnect timeout**, an advanced setting under
  **Host**).
- The **Keep for** time also runs while the host sleeps. If it ran out during the sleep, the screen
  goes a few seconds after the host wakes. A screen kept until released stays through a sleep. On a
  Linux host, [a hook](/docs/automation#before-the-host-sleeps) can release it first.
- A game that you left running in its own gamescope keeps its screen, whatever you pick here:
  [When a game ends](/docs/when-a-game-ends).
- A Mac host always removes the screen when the stream ends, so it doesn't ask this question.

### Your monitors while streaming [#topology]

- **Stay on**: the stream is an extra screen beside your monitors.
- **Stay on, stream is main**: your monitors stay on, and the streamed screen becomes the main
  screen, where apps open.
- **Turn off**: the streamed screen is the only one until streaming ends.
- **Automatic**: the same as **Turn off**. Only a host with `PUNKTFUNK_COMPOSITOR` set in `host.env`
  treats it as **Stay on**.

This is the answer for every device. One device can have [its own](#per-device-settings).

Some hosts behave differently:

| Host | What is different |
|---|---|
| **macOS** | It can't switch a monitor off. Under **Turn off**, your other displays show the stream's picture. |
| **Sway, Hyprland, niri, Umbriel, mango, Aqueous** | They have no main screen, so **Stay on, stream is main** works like **Stay on**. The host moves the focus to the streamed screen when the stream starts, and before each game it launches from the library. A window that opens later appears where the focus is then. |
| **Hyprland** | The host turns your monitors back on with `hyprctl reload`. Changes you made with `hyprctl keyword` are lost, and `exec =` lines run again. |
| **Umbriel** | Your monitors come back on mid-stream when you [save an output change](/docs/umbriel#config-save) in its config. |
| **mango** | Your monitors come back on mid-stream when you reload its config. |
| **Aqueous** | A monitor that `outputs.toml` turns on comes back on mid-stream when you reload its config. |

### A second device connects

- **Gets its own screen**, beside the first device's screen.
- **Takes over**: the first device's stream ends.
- **Shares the screen**: both devices show the same screen, with the size, refresh rate and HDR
  setting the first device chose. See [Play together](/docs/play-together).
- **Is told it's busy**: the connection is refused.

A device that reconnects always gets its own stream back, whatever the answer.

A [seat](/docs/profiles#what-a-seat-can-do) has only one screen. Under **Gets its own screen**, a
second device there asks its player whether to take the profile over instead
([When another device is playing](/docs/profiles#when-another-device-is-playing)).

**Moonlight** differs in two ways, because the host streams to only one Moonlight device at a time:

- A second Moonlight device takes over from the first under **Gets its own screen** and **Takes
  over**. Under the other two answers it is turned away.
- A Moonlight device can share the screen of a device that uses a Punktfunk app. It gets the picture
  fitted into the resolution it asked for, and the app you picked in Moonlight doesn't start.

### Remember display settings

This decides when your desktop sees a streamed screen as one it knows, so that it can restore
settings such as its [scale](#persistent-scaling): **Per device** (the default), **Per device and
resolution**, or **Shared** by all devices. The **Hot-desk** preset uses **Per device and
resolution**.

On Hyprland, niri, Umbriel, mango and Aqueous it also decides the screen's name in your config: `PF-1`, `PF-2`
and so on, one for each device, or `PF-0` for all of them under **Shared**.

## Dedicated game sessions

**Linux hosts with gamescope installed.** gamescope is the program that Steam's Game Mode runs in.
This is the last question in **Customize**:

- **Dedicated** (the default): each game you start from the library runs in a gamescope of its own,
  at the device's resolution and refresh rate, with nothing else on the screen. On KDE and GNOME,
  this is how a game streams in HDR. By default the game keeps running when you disconnect
  ([When a game ends](/docs/when-a-game-ends)).
- **Auto**: a game opens in whatever the host shows at that moment: your desktop, Steam's Game Mode
  or another gamescope. Game Mode shows only the games that Steam starts, so any other game gets a
  gamescope of its own there.

Steam can run only once for each account. So a Steam game with **Dedicated** affects the Steam that
runs already:

| On the host | What happens |
|---|---|
| Steam is open on your desktop | The host closes it, and any game it runs. When the streamed screen goes, the host starts Steam again if Steam normally starts with your desktop. |
| The PC shows Steam's Game Mode | Game Mode closes for the stream. It comes back when the stream ends, or once the game you left running is over. |
| The host still runs the Game Mode it started for an earlier stream | Steam stays open. The game starts inside that Game Mode, which changes to the device's resolution. |

Games launched from Moonlight follow the same rules.

## Per-device settings

Open **Display settings…** on a device's row in **Devices**. Each question offers **Follow host** or
an answer for this device only. **Follow the host in everything** removes all of its own answers.

| Question | What you can set |
|---|---|
| **This device is** | **Only screen** (your monitors turn off), **Main screen** (they stay on, and apps open on the device), **Second screen** (one more screen beside them), or one of your monitors. |
| **After a device disconnects**, **A second device connects**, **Remember display settings** | The same answers as [above](#customize), for this device. |
| **Largest screen this device gets** | A limit such as `1920x1080@60`. A device that asks for more gets a smaller picture in its own shape: a 2560×1600 device gets 1728×1080. |
| **Scale its screen at** (GNOME and niri) | The scale its screen starts at. On GNOME, a scale you set in Settings replaces it. On niri, it replaces the scale in niri's config. |

You can also pick **This device is** in the device's own app, as its
[Screen](/docs/client-settings#screen), if its access includes **Choose its screen**
([Access levels](/docs/access-levels#individual-grants)). The latest pick counts, whichever side made
it, and the console then says **Chosen on the device.** Without that access, only you decide.

## Two devices at once

The first device to stream decides what your monitors do. If it turned them off, they stay off until
the last device is gone and no screen is [kept](#keep-alive). A device that connects later never
turns monitors off:

- If it is set to **Only screen**, it gets **Main screen** instead, or **Second screen** on Sway,
  Hyprland, niri, Umbriel, mango and Aqueous.
- If it is set to a monitor that is off, or that another device is streaming, it gets its own screen.
  A friend you invited with [**My screen**](/docs/friends-over-the-internet#what-your-friend-sees)
  still sees the streamed monitor.

### Arrange the streamed screens

Several streamed screens stand side by side on the same desktop. Drag one on the map on **Displays**
to move it, and the host remembers the place for that device. On Windows and Linux it moves at once.
You can't move them on mango and macOS, which place the screens themselves. **Arrange
automatically**, under **Advanced**, puts them back side by side.

A device can [stream several screens](/docs/client-settings#video), one for each of its monitors.
They are arranged like those monitors. gamescope shows only one screen, so the others wait until the
device streams a desktop. If you rearrange them in KDE's System Settings, they stay there until the
device's monitors move or their number changes.

### Up to this many screens at once

This number, under **Advanced**, limits the streamed screens on your desktop, kept ones included. It
goes from 1 to 16 and is 4 by default. A device over the limit is told that the host is busy with
another stream.

It doesn't allow more devices: a host streams to four devices at once, and a fifth waits until one of
them stops. Raise it when devices stream several screens each, because one device can use up to four.

## Advanced Windows options

A Windows host shows these under **Advanced**. They act only while your monitors are turned off for a
stream. The host undoes them when streaming ends, or at its next start after a crash.

### Power monitors off (DDC/CI)

Off by default. The host tells your monitors to switch themselves off, and back on afterwards. Turn
it on if the stream stutters while a dark monitor searches its inputs for a signal. Monitors without
DDC/CI are skipped. If a monitor stays dark, press its power button, then turn this off.

### Disable monitor devices (PnP)

On by default. When a device is the **Only screen**, the host also disables the monitors it turned
off in Windows' device list until the stream ends, so that a monitor or TV in standby can't wake up
mid-stream. As **Main screen** or **Second screen** it leaves the monitors you were using alone. A
connected monitor you weren't using before the stream is disabled either way. Turn the setting off
if a monitor doesn't come back after a stream. To bring that monitor back now, enable it in Device
Manager.

### Hold monitor identity (EDID)

Only on PCs with the AMD graphics driver, and off by default. It keeps each sleeping monitor visible
to the driver, the way a dummy plug would. Turn it on if the stream stutters in a steady rhythm,
every few seconds. If a monitor misbehaves afterward, turn it off, then unplug the monitor and plug
it in again.

## Scaling [#persistent-scaling]

If text on the device is too small or too large, change the scale in the host's own display settings
while the device streams. The device gets that scale back the next time it connects.

Until you change it, the host picks a scale that fits the device's screen, for example 150% for a
27-inch 4K monitor. On Umbriel, mango and Aqueous, the scale comes only from your config.

| Host | Where to change it |
|---|---|
| **Windows** | Settings → System → Display. Windows remembers it for each device and resolution. |
| **macOS** | System Settings → **Displays**: pick another size. **Show all resolutions** lists every one. The stream keeps the device's resolution at each size. |
| **KDE Plasma** | System Settings. |
| **GNOME** | Settings. |
| **niri** | **Scale its screen at**, in the device's [**Display settings…**](#per-device-settings). |
| **Hyprland** | You can't change it for one device. |
| **Sway** | The scale in your sway config. |
| **Umbriel** | `scale` in the output's [config section](/docs/umbriel#output-name). |
| **mango** | A monitor rule in your mango config. Without one, the scale is 1. |
| **Aqueous** | `scale` in the screen's `[[output]]` entry in `outputs.toml`. Without one, the scale is 1. |
| **Steam's Game Mode** | **UI Scale** in Steam's Display settings. With [`punktfunk-gamescope`](/docs/gamescope#hdr-on-gamescope), Steam already fits its interface to the device's screen. |

## Troubleshooting

### The streamed screen shows only my wallpaper

The stream is an extra, empty screen beside your monitors. Pick **Main screen** or **Only screen** for
the device, in its app or in its [**Display settings…**](#per-device-settings). To change it for every
device, set **Your monitors while streaming** to **Stay on, stream is main** or **Turn off**.

### KWin can't create the virtual output

"Could not find output" has a few causes, depending on the KWin version: see
[KDE Plasma](/docs/kde#troubleshooting).

### Keep-alive, monitors or layout settings do nothing

One of your real monitors is being streamed, and those settings apply only to virtual displays. Under
**Screens**, click **Streamed to devices** on that monitor to give each device its own screen again.

### A display setting in host.env does nothing

A few display settings in `host.env` apply only until you save a display setting in the console:
[Configuration](/docs/configuration) names them. The console saves its own in
`display-settings.json`, in the host's config directory.
