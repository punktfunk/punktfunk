---
title: Input & controllers
description: Fixes for stuck input, wrong characters, controllers games can't see, the virtual Steam Deck pad and the shared clipboard.
---

Fixes for keyboard, mouse, controller and clipboard problems.

## Keyboard and mouse

### My mouse and keyboard are stuck in the stream

The stream captures them on purpose. **Ctrl+Alt+Shift+Q** (**⌃⌥⇧Q** on a Mac) hands them back;
every client's shortcut is in [Getting your input back](/docs/shortcuts#getting-your-input-back).

### My keyboard types the wrong characters (`#` comes out as `\`)

The host session's keyboard layout doesn't match your keyboard. Punktfunk sends which key you
pressed, and the host's layout decides the character.

- KDE, GNOME: set the layout in the desktop's keyboard settings.
- Every other desktop (sway, Hyprland, niri, …) and Game Mode: set it for the whole system, then
  reconnect.

  ```sh
  sudo localectl set-x11-keymap de pc105 nodeadkeys   # your layout, model, variant
  ```

  Game Mode with an older `punktfunk-gamescope` still types US, and the host log warns
  `this build ignores XKB_DEFAULT_*`. [Update](/docs/updating) it.

### The pointer is too fast or too slow

In **Capture (games)** the host treats your mouse as one plugged into it, so the host's mouse
setting decides the speed. [Pointer speed](/docs/input#pointer-speed) lists where each host keeps
that setting. In a game, change the game's sensitivity or your mouse's DPI instead: games read the
mouse's raw movement and ignore the pointer setting, on the host too.

On a Linux host, the log line `asked the compositor whether it reads uinput devices` says whether
the stream's virtual mouse is in use. Two switches in [`host.env`](/docs/configuration) change
that; the host reads them when it starts:

- `PUNKTFUNK_MOUSE=0` turns the virtual mouse off. The pointer then moves one pixel per count,
  with no acceleration.
- `PUNKTFUNK_MOUSE=1` uses the virtual mouse even though the desktop answered
  `reads_uinput=false`, for a desktop that does read input devices. On a headless session it
  leaves the pointer dead.

## Controllers

### A controller is detected but games don't see it (Linux)

The host can't open `/dev/uinput`, where it creates virtual pads. The console's
**Troubleshooting** page flags it under **Virtual controller support**. Join the `input` group, then
restart the computer:

```sh
sudo usermod -aG input "$USER"    # Bazzite: ujust add-user-to-input-group add
```

### The pad works, but arrives as an Xbox 360 controller instead of a Steam Deck

The virtual Steam Deck pad attaches through `vhci_hcd`, and only members of the `punktfunk` group
may attach it. The console's **Troubleshooting** page names what's missing under **Virtual USB
controllers**. Usually it's the group:

```sh
sudo usermod -aG punktfunk "$USER"    # then restart the computer
sudo modprobe vhci-hcd                # only if the check says the module isn't loaded
```

Join it only on a machine you trust, because the group can attach any emulated USB device. The
same group lets the host take over [Game Mode](/docs/troubleshooting-stream#game-mode-black-screen-on-connect-or-the-stream-is-stuck-at-the-boxs-resolution).

### Stream lags, then freezes, with a DualSense pad (Bazzite, SELinux)

On a host with SELinux, `steamos-manager` sets off a flood of SELinux denials each time the virtual
DualSense opens, and `setroubleshootd` keeps the CPU busy with that flood for minutes after the pad
is gone.

```sh
sudo punktfunk-sysext reapply                 # Bazzite: installs the drop-in that silences it
sudo systemctl mask --now setroubleshootd     # any host; nothing depends on it
```

On a layered or bootc host, install the drop-in yourself:
`sudo semodule -i /usr/share/punktfunk/selinux/punktfunk-ds-inhibit.cil`. Setting the client's
**Controller type** to **Xbox 360** avoids it too, but you lose the adaptive triggers, the lightbar
and the touchpad.

### A Steam Controller 2 is captured, but Steam's controller list stays empty

Only Steam reads this pad, through its `hidraw` node, so the pad does nothing until Steam can open
it.

- Windows host: run the Punktfunk installer again with **Controller drivers** on; it reinstalls
  the gamepad driver.
- Linux host: no `attached via usbip` in the host log means the pad never attached; fix
  [the Steam Deck pad](#the-pad-works-but-arrives-as-an-xbox-360-controller-instead-of-a-steam-deck)
  first. `attached via usbip` without a later `answering feature GET` means Steam can't open the
  node: install the packaged udev rules (`60-punktfunk.rules`), run
  `sudo udevadm control --reload && sudo udevadm trigger`, and reconnect.

While the pad is captured, its trackpads don't move the pointer as long as Steam is closed. That's
normal.

The original Steam Controller (2015) takes the same steps on either host. On a Windows host whose
gamepad driver is older than the host, it arrives as an Xbox 360 pad until you reinstall the
driver. To use it over Bluetooth, it needs Valve's Bluetooth firmware, which Steam installs over
the cable. Then pair it in your device's Bluetooth settings: hold Y while you press the Steam
button.

### My controller stopped working at the PC

It's given to a profile, and the PC's own desktop doesn't see a controller that belongs to a
profile. On **Profiles**, set **Used by** on its row under **Controllers on this host** to **This
host**; it reconnects once. To play it on that profile's seat instead, start the seat.
[Give a controller plugged into the PC to a profile](/docs/profiles#give-a-controller-plugged-into-the-pc-to-a-profile)
has the rest.

### A controller I gave to a profile doesn't work in its games

Check these in order:

- The profile's seat must be running. While it's stopped, nobody can use the controller. Start
  the seat from the profile's card on **Profiles**.
- A controller without a serial number is recognized by its USB port. Plug it back into the port
  it was in when you gave it.
- Only USB controllers can be given. Bluetooth controllers paired to the PC aren't covered.
- On a Linux host from an older install, reinstall the `punktfunk-seats` package so its udev rule
  is current. `sudo punktfunk-seats doctor` tells you when it isn't.

### A controller plugged into the PC shows up on a seat (Windows)

The Punktfunk service reserves every controller plugged into the PC for the PC's own desktop, so
seats don't list it. If a seat still lists one, the service isn't running: run
`punktfunk-host service restart` from an elevated PowerShell. What Windows still shows despite this
is under [Seats](/docs/windows-seats#a-controller-plugged-into-the-pc-appears-on-a-seat).

## Clipboard

### Copy and paste between host and client does nothing

Sharing needs two switches: **Host** → **Shared clipboard** in the web console, and the toggle for
that host in your client.
[Why the toggle does nothing](/docs/clipboard#why-the-toggle-does-nothing-or-is-greyed-out) covers
both, and the setups where nothing crosses.
