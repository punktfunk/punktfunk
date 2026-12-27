---
title: Installing and starting the host
description: Fixes for a host, a web console or a desktop that won't install or start, on Linux and Windows.
---

Fixes for a host that won't install or start. Two more are on the Troubleshooting page:
[The Linux host service won't start](/docs/troubleshooting#the-linux-host-service-wont-start) and
[`nvidia-smi` can't reach the driver](/docs/troubleshooting#nvidia-smi-says-it-cant-communicate-with-the-driver).

## Linux

### `systemctl --user status punktfunk-web`: unit not found

The web console is a package of its own, and it isn't installed on this host. Install it and start it:

```sh
sudo apt install punktfunk-web      # Debian, Ubuntu
sudo dnf install punktfunk-web      # Fedora
sudo pacman -S punktfunk-web        # Arch
sudo zypper install punktfunk-web   # openSUSE
systemctl --user enable --now punktfunk-web
```

Then [read the login password](/docs/forgot-password).

On Fedora, `No match for argument` means that you installed the host from the COPR repository, which
has no console. Switch to the repository on the [Fedora](/docs/fedora#2-install-the-host) page.

### pacman: error: could not register 'punktfunk' database (database already registered)

The `[punktfunk]` block is in `/etc/pacman.conf` twice. The error does no harm. Delete the second
block to stop it.

### The desktop won't start, or "GPU … not supported by EGL"

A part of the NVIDIA driver that desktops need for drawing is missing, the GL/EGL userspace package.
[GNOME](/docs/gnome#the-glegl-userspace) shows how to install and check it.

### Streams fail right after I edited host.env [#the-session-fails-right-after-editing-hostenv]

A name in the file is misspelled, or a line sends the host to the wrong desktop. Check:

- **Names are written in capitals.** `punktfunk_gamescope_attach=1` sets nothing.
- **No `XDG_RUNTIME_DIR` line.** With another user's number in it, the host looks for that user's
  desktop. The service sets this line and the other
  [session variables](/docs/configuration#session-anchors) by itself, so delete them.
- **No `PUNKTFUNK_COMPOSITOR` line** on a computer that switches between Game Mode and the desktop.
  The line keeps the host on one of the two.

The host reads the file only when it starts. Restart it after every change:

```sh
systemctl --user restart punktfunk-host
```

## Windows

### Windows: the host or the web console won't start

The `PunktfunkHost` service runs both, and it restarts either one that stops. Open PowerShell with
**Run as administrator**, look at the service and restart it:

```powershell
punktfunk-host service status
punktfunk-host service restart
```

If the console still doesn't open, its log says why:

```powershell
Get-Content -Tail 50 $env:ProgramData\punktfunk\logs\web.log
```

Two `punktfunk-host.exe` processes in Task Manager are normal. Don't end either one.

### Windows: the status icon is missing after an update

The host brings the status icon back within a minute, unless **Tray autostart** is off under
**Host** → **System** in the web console. To start it at once, run this in a normal PowerShell, without
administrator rights:

```powershell
punktfunk-host tray start
```
