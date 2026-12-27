---
title: Hyprland
description: Stream a Hyprland desktop, what it needs, HDR, and how to fix it when it doesn't work.
---

The host can stream a Hyprland desktop. Any Hyprland version works, as long as the package
`xdg-desktop-portal-hyprland` is installed. HDR needs [Hyprland 0.57](#hdr-on-hyprland). On Omarchy,
follow [Omarchy](/docs/omarchy) instead of this page.

## What works

- Each device gets a virtual display of its own, at that device's resolution and refresh rate. No
  dialog asks you which screen to share.
- Keyboard and mouse work.
- A game that you start from the app's library opens on a workspace of its own on the virtual
  display.
- When the stream ends, windows on the virtual display move to one of your monitors.
- You can reload your Hyprland settings while you stream. The stream keeps its resolution.
- HDR works with a plugin: [HDR on Hyprland](#hdr-on-hyprland).

## Set it up [#start-the-host]

1. Install the host: [Arch](/docs/arch), [Ubuntu](/docs/ubuntu) or [Fedora](/docs/fedora).
2. Install `xdg-desktop-portal-hyprland` from your system's packages, if it isn't there yet. The host
   uses it when it can't capture Hyprland directly.
3. Start the host from a terminal inside your Hyprland session:

   ```sh
   systemctl --user enable --now punktfunk-host
   ```

4. Open the [web console](/docs/web-console) and [pair a device](/docs/pairing).

You don't have to change `host.env`, the host's settings file. Leave `PUNKTFUNK_COMPOSITOR` out of it.
With a desktop set there, the host no longer finds your desktop by itself, and a stream ends when you
switch to another desktop or to Game Mode.

### More than one desktop portal

A desktop portal is the program that lets apps capture the screen. If you installed another one too,
such as the one for GTK or wlroots, choose Hyprland's for screen capture. Put this in
`~/.config/xdg-desktop-portal/hyprland-portals.conf`:

```ini
[preferred]
default=gtk
org.freedesktop.impl.portal.ScreenCast=hyprland
```

Then run `systemctl --user restart xdg-desktop-portal`.

While the host captures through the portal, it adds its own entry to `~/.config/hypr/xdph.conf`. A
screen picker that you set there keeps working for other apps.

## Known limits

- **Touch:** [Touch passthrough](/docs/input#touch-modes) doesn't work here. The app uses **Trackpad**
  instead and says so.
- **Display scale:** the virtual display starts at the scale that fits your device's screen. The host
  doesn't remember a scale you set yourself: [Persistent scaling](/docs/virtual-displays#persistent-scaling).
- **Turning your monitors off while you stream:** the host turns them back on with `hyprctl reload`.
  That also drops changes you made with `hyprctl keyword`, and it runs the `exec =` lines of your
  settings again. See [Your monitors while streaming](/docs/virtual-displays#topology).

## HDR on Hyprland [#hdr-on-hyprland]

Hyprland gives screen capture an SDR copy of every display. Punktfunk's plugin for Hyprland gives the
host the original picture, so the stream can be in HDR. Without the plugin, every stream is SDR.

You need Hyprland 0.57 on a PC with an Intel or AMD processor (x86-64). The plugin installs with
`hyprpm`, Hyprland's plugin manager. On Arch and Omarchy, install that first:
`sudo pacman -S hyprpm`. Then run:

```sh
hyprpm update
hyprpm add https://github.com/punktfunk/hyprland-plugin
hyprpm enable punktfunk-capture
```

`hyprpm update` asks for your password, and `hyprpm add` asks you to confirm the repository. To check
that the plugin is loaded, run `hyprctl punktfunk-capture`. It answers `punktfunk-capture 1 0 0`.

The next stream to a device that has HDR turned on is in HDR. You don't have to change `host.env` or
any other Hyprland option.

**Load it at every start.** Add this to `hyprland.lua`:

```lua
hl.on("hyprland.start", function()
    hl.exec_cmd("hyprpm reload")
end)
```

**After a Hyprland update**, run `hyprpm update` again. Until you do, Hyprland doesn't load the
plugin, and streams are SDR.

**To remove it**, run `hyprpm remove punktfunk`.

With the plugin:

- HDR apps arrive in HDR, full screen or in a window. SDR windows beside them keep a normal
  brightness.
- Games see the peak brightness of the device you stream to, so their picture arrives as the game drew
  it.
- Recordings, screenshots and screen shares by other programs stay as they are.

If a stream still comes out in SDR, see [HDR on Hyprland](/docs/hdr#linux--hyprland).

## Headless session

Punktfunk has no Hyprland session of its own for a PC without a monitor. Let your login manager log
you in to Hyprland when the PC starts, and let the host start with the PC:
`sudo loginctl enable-linger "$USER"`. The rest of the setup is under
[A headless, always-on host](/docs/running-as-a-service#a-headless-always-on-host).

## Troubleshooting

### "hyprctl not reachable"

The host can't find a running Hyprland. Start the host from a terminal inside your Hyprland session,
as in [Set it up](#start-the-host).

### Black stream, and the host says the output "stayed 0x0"

Hyprland couldn't create the picture for the virtual display. Its log then shows
`GBM: Failed to allocate a GBM buffer`. Log in to Hyprland directly instead of running it in a window,
and check that your graphics driver is installed: [Requirements](/docs/requirements#gpu-and-driver).

### Black frames with `enforce_permissions` on [#permission-system]

Hyprland 0.49 and newer can block screen capture. The option is off by default. When it is on, the
stream is black, and Hyprland shows no error. Allow the host to capture the screen in `hyprland.lua`:

```lua
hl.permission("/usr/bin/punktfunk-host", "screencopy", "allow")
hl.permission("/usr/(lib|libexec|lib64)/xdg-desktop-portal-hyprland", "screencopy", "allow")
```

or, if you use it, in `hyprland.conf`:

```ini
permission = /usr/bin/punktfunk-host, screencopy, allow
permission = /usr/(lib|libexec|lib64)/xdg-desktop-portal-hyprland, screencopy, allow
```

If you use the [plugin for HDR](#hdr-on-hyprland), allow `hyprpm` to load it too, or Hyprland asks
each time:

```lua
hl.permission("/usr/(bin|local/bin)/hyprpm", "plugin", "allow")
```

Restart Hyprland afterwards, because it reads these lines only when it starts.

If you block new keyboards with a `keyboard` rule, the keyboard of your stream is blocked too. Allow
it as well.

More causes are in [Troubleshooting](/docs/troubleshooting).
