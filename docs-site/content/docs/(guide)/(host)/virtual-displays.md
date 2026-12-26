---
title: Virtual displays
description: Choose what happens to your screens when a device connects — presets, keep-alive, your monitors, per-device settings and game sessions.
---

When a device connects, Punktfunk creates a virtual display at that device's resolution and
refresh rate and streams it. The **Displays** page of the [web console](/docs/web-console) decides
what happens around it. A change applies from the next connection; moving a screen on the map can
apply sooner (see [Up to this many screens at once](#up-to-this-many-screens-at-once)).

The page draws your monitors and streamed screens to scale. A dashed **Next device** box shows
where the next device's screen will appear. Under the map, **Screens** lists every monitor and
streamed screen, and **When a device connects** says what the next device gets and holds the
presets. The host saves these settings in `display-settings.json` in its config directory.

## Pick a preset

Click a preset under **When a device connects**. Hover over one to preview it on the map.

| Preset | For | After a device disconnects | Your monitors | A second device |
|---|---|---|---|---|
| **Default** | Most setups | Kept 10 s | Automatic | Gets its own screen |
| **Play together** | Friends playing or watching one screen | Kept 10 s | Automatic | Shares the screen |
| **Desk PC** | A PC you also use in person | Removed at once | Stay on | Gets its own screen |
| **Hot-desk** | One person, moving between their own devices | Kept 5 min | Turn off | Is told it's busy |
| **Workstation** | A multi-monitor daily driver, arranged by you | Kept 5 min | Turn off | Gets its own screen |
| **No monitor** | A machine with no monitor | Kept until released | Turn off | Takes over |

Hot-desk remembers display settings per device and resolution; the other presets remember them
per device.

**Save as preset…** saves the settings in force, including
[Dedicated game sessions](#dedicated-game-sessions), as a preset of your own beside the built-in
ones. Its card has buttons to rename it, update it to the current settings, or delete it. Picking a
built-in preset leaves Dedicated game sessions as it is.

## Customize

**Customize** asks each question below that your host acts on, including
[Dedicated game sessions](#dedicated-game-sessions). Each answer saves as soon as you pick it.

### After a device disconnects [#keep-alive]

- **Remove its screen**: the screen goes as soon as the device disconnects. A host does this
  until you pick a preset or another answer.
- **Keep for** a number of seconds, up to 24 hours. A device that reconnects within that time gets
  the same screen back.
- **Keep until released**: the screen stays until you click **Release** on its row in **Screens**,
  click **Release all kept screens** at the top of the page, or restart the host. On Windows it
  also goes when its device connects to [stream a monitor](/docs/stream-a-monitor) it keeps off.

When you stop the stream on the device, the host skips the **Keep for** time and removes the screen
at once. When the connection drops instead, the host notices after the **Disconnect timeout**
(8 seconds, an advanced setting under **Host**), and then the **Keep for** time starts.

On gamescope, a game that [you leave running](/docs/when-a-game-ends) keeps its screen whatever you
pick here. Once the game is over, the screen goes after the **Keep for** time, or after 10 seconds
if you pressed **Stop**.

The **Keep for** time keeps running while the host sleeps. If the host sleeps longer than that, it
removes the screen a few seconds after it wakes, unless the device reconnects first. On gamescope,
the game keeps running for as long as its screen stays. A screen kept until released stays through
a sleep; to release it each time the host goes to sleep, add the hook from
[Before the host sleeps](/docs/automation#before-the-host-sleeps).

A Mac host doesn't keep screens: it removes a device's screen when its stream ends, so it doesn't
ask this question.

> **Keeping a screen with Turn off keeps your monitors dark after you disconnect**, until the time
> runs out or you release the screen. A game you [leave running](/docs/when-a-game-ends) on
> gamescope keeps them dark no longer than that. On a PC you also use in person, pick **Desk PC**.

#### Release from a paired client [#release-from-a-paired-client]

**Release kept screens** stands beside the [host power](/docs/host-power) actions while the host
keeps a screen. It removes every kept screen, and your monitors come back on. It ends no stream, and
a game on your desktop plays on.

A gamescope screen takes its programs with it, so the client asks first. The host refuses while
another device left a game running there. The device needs the **Manage host** grant
([access levels](/docs/access-levels)).

### Your monitors while streaming [#topology]

- **Stay on**: the stream is an extra screen beside your monitors.
- **Stay on, stream is main**: your monitors stay on, and the stream becomes the main screen.
- **Turn off**: the stream is the only screen until streaming ends.
- **Automatic**: **Turn off**, or **Stay on** when `PUNKTFUNK_COMPOSITOR` pins a compositor.

Devices allowed to [choose their screen](/docs/access-levels#individual-grants) can pick a
different answer, and you can give any device its own answer in its
[Per-device settings](#per-device-settings).

| | KWin | GNOME | Sway · Hyprland · niri · Umbriel · mango | Windows | macOS |
|---|---|---|---|---|---|
| Stay on | ✅ | ✅ | ✅ | ✅ | ✅ |
| Stay on, stream is main | ✅ | ✅ | acts as Stay on | ✅ | ✅ |
| Turn off | ✅ | ✅ | ✅ | ✅ | monitors show the stream |

- **Sway, Hyprland, niri, Umbriel and mango** have no main screen. The host moves the focus to the
  streamed screen when the session starts and before each game it launches from the library; a
  window that opens later appears wherever the focus is then.
- **Hyprland** turns your monitors back on with `hyprctl reload` when the streamed screen is
  removed. That reloads your config: changes you made with `hyprctl keyword` are lost, and
  `exec =` lines run again.
- **niri** switches monitors off and on over its IPC as the streamed screen is created and
  removed. If the host stops before it can turn them back on, it does so the next time it starts.
- **Umbriel** switches monitors off and on over its IPC. Saving an output change in its config
  turns them back on mid-stream: see [Umbriel](/docs/umbriel#config-save).
- **mango** switches monitors off and on over output management, and puts each one back where it
  was. Reloading its config turns them back on mid-stream.
- **macOS** can't switch a monitor off, so under **Turn off** your other displays mirror the stream
  until the streamed screen is removed.
- **KWin, Sway, Hyprland, niri, Umbriel, mango and macOS** can keep chosen monitors on under
  **Turn off**: set each one to **Stay on** on its row in **Screens**.
- Punktfunk never turns off a screen it created, so a second device's screen never goes dark.

### A second device connects

- **Gets its own screen**.
- **Takes over**: the first device's stream ends.
- **Shares the screen**: the second device joins the live screen, at the size, refresh rate and
  HDR setting the first device chose. [Play together](/docs/play-together) covers what the devices
  share.
- **Is told it's busy**.

A device that reconnects always gets its own stream back, whatever the answer. The host streams to
only one Moonlight device at a time: under **Gets its own screen** or **Takes over**, a second
Moonlight device takes the host over, and under **Shares the screen** or **Is told it's busy** it
is turned away. A Moonlight device can still share the screen of a device using a Punktfunk app: it
gets the picture fitted into the resolution it asked for, and the app picked in Moonlight doesn't
start.

### Remember display settings

**Per device** (the default), **Per device and resolution**, or **Shared**. This decides when your
desktop recognises a streamed screen as one it has seen before, so it can restore settings such as
scaling: see [Persistent scaling](#persistent-scaling). On Hyprland, niri, Umbriel and mango it also
decides the screen's name: `PF-1`, `PF-2` and so on, one for each device, or `PF-0` for all of them
under **Shared**.

### Up to this many screens at once

Under **Advanced**: 1 to 16 (default 4). With several devices connected, each device's screen
becomes another monitor of the same desktop, side by side. Drag a streamed screen on the map to
place it; the host then keeps each device where you put it. On Windows and Linux the screen moves
at once, except on mango, which places its own outputs. A Mac host places streamed screens itself
and doesn't follow the map. Once you have placed screens by hand, **Arrange automatically** under
**Advanced** places them again: devices side by side, and each device's screens arranged like its
monitors.

A screen that stays only for [a game you left running](/docs/when-a-game-ends) doesn't count against
this limit when another device connects.

A device that streams several screens gets them side by side, arranged like its own monitors. On
KDE Plasma, screens you rearrange in System Settings stay where you put them until the device's
monitors move or it streams a different number of screens. Gamescope shows only one screen, so
there a device's other screens wait until it streams a desktop.

## Per-device settings

Open **Display settings…** from a device's row in **Devices**. Each question offers **Follow
host** or an answer for this device only:

- **This device is**: **Only screen**, **Main screen**, **Second screen**, or one of your
  monitors. The three roles are **Turn off**, **Stay on, stream is main** and **Stay on** from
  [Your monitors while streaming](#topology), for this device only, and each gives the device its
  own screen even while the host streams a monitor. If the device's access includes **Choose its
  screen** ([Access levels](/docs/access-levels#individual-grants)), it can also pick its role in
  its own app ([Screen](/docs/client-settings#screen)), and the sheet then says **Chosen on the
  device.** The latest pick wins, whichever side made it. Without that access, the sheet says
  **You decide this for** the device, and a pick made on the device doesn't count.
- The keep-alive, second-device and remember questions above, where your host acts on them.
- **Largest screen this device gets**, such as `2560x1440@60`. When the device asks for more, it
  gets a smaller mode in its own screen's shape: a 2560×1600 device capped at `1920x1080@60` gets
  1728×1080. A Moonlight app scales the smaller picture up itself.
- **Scale its screen at** (GNOME and niri hosts): the scale the device's first screen starts at.
  On GNOME it applies until you change the scale in Settings; from then on the host keeps your
  scale. On niri it applies on every connection and overrides a scale from niri's config. On KDE,
  set the scale in System Settings while the device streams instead; KDE remembers it for that
  device.

**Follow the host in everything** removes all of the device's own answers.

## Two devices at once

The first device to stream decides what your monitors do. A device that connects while another
device holds a screen, live or [kept](#keep-alive), never turns them off:

- A later **Only screen** acts as **Main screen**, or as **Second screen** on Sway, Hyprland, niri,
  Umbriel and mango. **Main screen** and **Second screen** keep their role.
- A device set to a monitor that is off, or that another device is streaming, gets its own screen.
  A friend invited with [**My screen**](/docs/friends-over-the-internet#what-your-friend-sees) sees
  the streamed monitor too.

Monitors the first device turned off come back as each desktop restores them: see the notes
under [Your monitors while streaming](#topology).

## Stream a real monitor instead

To show every device one of your real monitors instead of a virtual screen, see
[Stream a real monitor](/docs/stream-a-monitor).

## Dedicated game sessions

**Linux hosts with gamescope installed.** This is the last question in **Customize**:

- **Dedicated** (the default): each game launched from the library gets its own headless gamescope
  at the device's resolution and refresh rate, with only the game inside. On KDE and GNOME, this is
  how a game streams in HDR. By default the game keeps running when you disconnect.
- **Auto**: a game launched from the library runs in whatever session the box is in: Steam Game
  Mode, a gamescope session, or your desktop.

While the host still runs the Game Mode it started for an earlier stream, a Steam game starts
inside it instead: Steam stays open, and Game Mode takes the device's resolution. This needs no
other stream to be running.

On a box in its own Steam Game Mode, a dedicated Steam launch borrows Game Mode's Steam and hands
it back when the session ends, or when the game you left running is over. Games launched from
Moonlight follow the same rules.

Beside a desktop, a dedicated Steam launch closes the desktop's Steam and any game it runs. If that
Steam starts with your desktop, and the host can stream that desktop, the host starts it again when
the screen ends.

What happens to a game when it or its session ends is covered in
[When a game ends](/docs/when-a-game-ends).

## Advanced Windows options

These appear under **Advanced** on a Windows host. They act only while your monitors are turned off
for a stream. Each is undone when streaming ends, or at the next host start if the host crashed.

### Power monitors off (DDC/CI)

Off by default. Tells your monitors to switch their panels off, and back on afterwards. This stops
the stutter some setups get while a dark monitor keeps searching its inputs for a signal. Monitors
without DDC/CI are skipped. If a monitor stays dark, press its power button, then turn this off.

### Disable monitor devices (PnP)

On by default. Disables your monitors in Windows' device list while streaming, so a monitor or TV
in standby can't wake up mid-stream. Turn it off if a monitor doesn't come back after a stream.
After a crash, the next host start turns them back on, or you can do it in Device Manager.

### Hold monitor identity (EDID)

AMD graphics only; this option appears where the AMD driver is installed. It keeps each sleeping
monitor visible to the driver, the way a dummy plug would, which stops a rhythmic stutter every few
seconds. If a monitor misbehaves afterwards, turn this off and unplug and replug the monitor.

## Persistent scaling

Set the scaling once while streaming, and each device gets it back the next time it connects.

Windows and macOS hosts give the streamed screen the physical size the picture has on your device.
Windows then starts the screen at the scale it picks for a monitor of that size. A macOS host draws
the screen the way macOS draws a monitor of that size: at two pixels to a point, like a Retina
display, for a picture of 4K or more and for a smaller one that is dense enough, such as an iPad's.
A device that doesn't report its screen size gets a screen sized at 96 DPI, which keeps a TV at a
scale that reads well from the couch.

On a macOS host, System Settings → **Displays** lists several sizes for the streamed screen, as it
does for a monitor. Turn on **Show all resolutions** there to see every one. The stream keeps your
device's resolution at every size. Sizes between 100% and 200% make the Mac draw more pixels than it
streams, so they cost it some graphics performance.

With **Match window** on, the size is the window's, and each resize sends the new size. A Windows
host keeps the scale the screen already has. A macOS host draws a window the way it draws the
monitor the window is on, so a stream looks the same in a window as in full screen.

A Linux desktop takes a scale rather than a size. A KDE Plasma, GNOME, niri, Hyprland or Sway host
starts the streamed screen at the scale that fits your device's screen, for example 150% for a
27-inch 4K monitor. A scale you set as the table below describes stays. A device that doesn't
report its screen size starts at 100%.

A device that streams several screens reports the size of each of its monitors, so every screen
starts at the scale that fits its own monitor: with a 27-inch 4K monitor beside a 1440p one, the 4K
screen starts at 150% and the 1440p screen at 100%.

Steam Game Mode has no desktop scale, because Steam sizes its own interface. A host with
[`punktfunk-gamescope`](/docs/gamescope#hdr-on-gamescope) tells Steam the size of your device's
screen, so Steam draws its interface larger on a phone or handheld than on a monitor or TV. A
**UI Scale** you set in Steam's Display settings stays.

| Host | How |
|---|---|
| **Windows** | Set scaling in Settings while streaming; Windows remembers it per device. |
| **macOS** | Pick a size in System Settings → **Displays** while streaming; the host saves it per device and reapplies it. |
| **KDE Plasma** | Set it in System Settings while streaming; KWin reapplies it per device. |
| **GNOME** | Set it in Settings while streaming; the host saves it per device and reapplies it. |
| **niri** | Pick **Scale its screen at** in the device's **Display settings…**; the screen starts at it. |
| **Hyprland** | Not supported; the streamed screen starts at the scale that fits your device. |
| **Sway** | Not supported; set the scale in your sway config. |
| **Umbriel** | Set `scale` in the output's [config section](/docs/umbriel#output-name). |
| **mango** | Not supported; the streamed screen runs at scale 1 unless a mango monitor rule names it. |

## Troubleshooting

### My monitors stayed off after I disconnected

The screen is being kept, and your monitors are set to **Turn off**. Click **Release** on the
screen's row in **Displays** → **Screens**, pick **Release kept screens** in
[a paired client](#release-from-a-paired-client), or pick **Desk PC**.

### The streamed screen shows only my wallpaper

The device is a **Second screen**: your monitors **Stay on**, and the stream is an empty extra
screen beside them. Pick **Main screen** or **Only screen** for the device, in its app or its
**Display settings…**, or pick **Stay on, stream is main** or **Turn off** for every device.

### KWin can't create the virtual output

"Could not find output" has a few causes, depending on the KWin version: see
[KDE Plasma](/docs/kde#troubleshooting).

### Keep-alive, monitors or layout settings do nothing

One of your real monitors is being streamed, and those settings apply only to virtual screens. In
**Screens**, click **Streamed to devices** on that monitor to give each device its own screen again.

### My couch box's TV stayed on the stream after I disconnected

**No monitor** keeps the screen until you release it. Click **Release** on its row in **Displays**,
return to Game Mode on the box, or restart the host.

A few display settings in `host.env` apply only while nobody has saved a display setting in the
console; [Configuration](/docs/configuration) lists them.
