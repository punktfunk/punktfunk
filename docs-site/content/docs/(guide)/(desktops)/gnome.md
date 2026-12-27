---
title: GNOME
description: Stream a GNOME desktop, what it needs, and how to fix it when it doesn't work.
---

The host can stream a GNOME desktop. It needs **GNOME 48 or newer** in a **Wayland** session, which
you pick on the login screen. Your version is under **Settings** → **System** → **About** →
**System Details**.

## What works

- Each device gets a virtual display of its own, at that device's resolution and refresh rate.
- Keyboard, mouse and touch work without a permission dialog, also on a PC with no monitor.
- When you change the display scale while you stream, the same scale comes back the next time that
  device connects.

## Set it up [#start-the-host]

1. Install the host: [Ubuntu](/docs/ubuntu), [Debian](/docs/debian), [Fedora](/docs/fedora) or
   [Arch](/docs/arch).
2. Turn off the lock screen. GNOME doesn't allow streaming while the screen is locked:

   ```sh
   gsettings set org.gnome.desktop.screensaver lock-enabled false
   gsettings set org.gnome.desktop.session idle-delay 0
   ```

3. Start the host from a terminal inside your GNOME session:

   ```sh
   systemctl --user enable --now punktfunk-host
   ```

4. Set the host to [restart with your desktop](/docs/running-as-a-service#restart-the-host-with-your-desktop).
   Without this, every stream fails after GNOME restarts, until you restart the host yourself.
5. Open the [web console](/docs/web-console) and [pair a device](/docs/pairing).

You don't have to change `host.env`, the host's settings file. Leave `PUNKTFUNK_COMPOSITOR`,
`WAYLAND_DISPLAY` and `XDG_CURRENT_DESKTOP` out of it. With a desktop set there, the host no longer
finds your desktop by itself, and a stream ends when you switch to another desktop or to Game Mode.

## Known limits

- **HDR:** the desktop streams in SDR. A game that you start from the app's library can stream in HDR:
  [HDR](/docs/hdr#linux--gamescope). Moonlight can also show a real HDR monitor of a GNOME 50 PC:
  [HDR on GNOME](/docs/hdr#linux--gnome).
- **X11:** a GNOME session on X11 can't stream.

## Headless session

On a PC with no monitor, let GNOME log you in by itself when the PC starts. Turn off the lock screen
as in [Set it up](#start-the-host), then add these lines to the file of your system:

- **Ubuntu:** `/etc/gdm3/custom.conf`
- **Debian:** `/etc/gdm3/daemon.conf`
- **Fedora, Arch:** `/etc/gdm/custom.conf`

```ini
[daemon]
AutomaticLoginEnable = true
AutomaticLogin = your-user
```

Start the host with the PC, then restart the computer:

```sh
systemctl --user enable --now punktfunk-host
sudo loginctl enable-linger "$USER"
```

The rest of the setup is under
[A headless, always-on host](/docs/running-as-a-service#a-headless-always-on-host).

## Troubleshooting

### Capture fails: "Session creation inhibited" [#do-not-lock-the-session]

The GNOME session is locked. Unlock it, then turn off the lock screen as in
[Set it up](#start-the-host).

### gnome-shell won't start, or its log says "GPU … not supported by EGL" [#the-glegl-userspace]

NVIDIA's graphics libraries are missing. The driver package doesn't always install them.

- **Ubuntu:** install `libnvidia-gl-<version>`, with the version number of your driver.
- **Fedora, Arch:** they come with the driver package. Install it again.

This file has to exist afterwards:

```sh
ls /usr/share/glvnd/egl_vendor.d/10_nvidia.json
```

For a black picture, a host that doesn't show up, or a pairing that fails, see
[Troubleshooting](/docs/troubleshooting).
