---
title: Sway
description: Stream a sway or scroll desktop, what it needs, and how to fix it when it doesn't work.
---

The host can stream a sway desktop. It needs **sway 1.8 or newer**, or **scroll**, a fork of sway, and
the package `xdg-desktop-portal-wlr`. Other desktops built on wlroots, such as River or dwl, can't
stream.

## What works

- Each device gets a virtual display of its own, at that device's resolution and refresh rate. No
  dialog asks you which screen to share.
- Keyboard and mouse work.
- A game that you start from the app's library opens on a workspace of its own on the virtual
  display.

## Set it up [#start-the-host]

1. Install the host: [Arch](/docs/arch), [Debian](/docs/debian), [Ubuntu](/docs/ubuntu) or
   [Fedora](/docs/fedora).
2. Install `xdg-desktop-portal-wlr` from your system's packages, if it isn't there yet. The host uses
   it when it can't capture sway directly.
3. Start the host from a terminal inside your sway session:

   ```sh
   systemctl --user enable --now punktfunk-host
   ```

4. Open the [web console](/docs/web-console) and [pair a device](/docs/pairing).

You don't have to change `host.env`, the host's settings file. Leave `PUNKTFUNK_COMPOSITOR` out of it.
With a desktop set there, the host no longer finds your desktop by itself, and a stream ends when you
switch to another desktop or to Game Mode.

### More than one desktop portal

A desktop portal is the program that lets apps capture the screen. If you installed another one too,
such as the one for GTK or GNOME, choose the wlroots one for screen capture. Put this in
`~/.config/xdg-desktop-portal/sway-portals.conf` (`scroll-portals.conf` on scroll):

```ini
[preferred]
default=gtk
org.freedesktop.impl.portal.ScreenCast=wlr
```

Then run `systemctl --user restart xdg-desktop-portal`.

While the host captures through the portal, it writes its own setting to
`~/.config/xdg-desktop-portal-wlr/config`. It puts your setting back when it stops.

## Known limits

- **HDR:** the virtual display streams in SDR. A game that you start from the app's library can stream
  in HDR: [HDR](/docs/hdr#linux--gamescope). A [real monitor](/docs/stream-a-monitor) that sway shows
  in HDR streams in HDR too.
- **Touch:** [Touch passthrough](/docs/input#touch-modes) doesn't work here. The app uses **Trackpad**
  instead and says so.

## Headless session

Punktfunk has no sway session of its own for a PC without a monitor. Let your login manager log you in
to sway when the PC starts, and let the host start with the PC:
`sudo loginctl enable-linger "$USER"`. The rest of the setup is under
[A headless, always-on host](/docs/running-as-a-service#a-headless-always-on-host).

## Troubleshooting

### "swaymsg get_outputs (is the host inside the sway session env — SWAYSOCK?)"

The host can't find a running sway. Start the host from a terminal inside your sway session, as in
[Set it up](#start-the-host).

More causes are in [Troubleshooting](/docs/troubleshooting).
