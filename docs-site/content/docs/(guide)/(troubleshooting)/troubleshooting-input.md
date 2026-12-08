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

The host session's keyboard layout doesn't match your keyboard. Punktfunk sends the key you press,
and the host's layout picks the character.

- KDE, GNOME: set the layout in the desktop's keyboard settings.
- sway, Hyprland and Game Mode: set it for the system, then reconnect.

  ```sh
  sudo localectl set-x11-keymap de pc105 nodeadkeys   # your layout, model, variant
  ```

  Game Mode on an older `punktfunk-gamescope` still types US, and the host log warns
  `this build ignores XKB_DEFAULT_*`. [Update](/docs/updating) it.

### The pointer is too fast or too slow

In **Capture (games)** the host treats your mouse as one plugged into it, so the speed is the
host's mouse setting; [Pointer speed](/docs/input#pointer-speed) lists where each host keeps it.
In a game, change the game's sensitivity or your mouse's DPI: the game reads the mouse's counts
and skips the pointer setting, on the host as well.

On a Linux host the log line `asked the compositor whether it reads uinput devices` says
whether the stream's mouse is in use. Two switches in [`host.env`](/docs/configuration), read
when the host starts:

- `PUNKTFUNK_MOUSE=0` moves the pointer one pixel a count again, with no acceleration.
- `PUNKTFUNK_MOUSE=1` uses the mouse on a desktop that reads input devices and answered
  `reads_uinput=false`. On a headless session it leaves the pointer dead.

## Controllers

### A controller is detected but games don't see it (Linux)

The host can't open `/dev/uinput`, where it creates virtual pads. The console's
**Troubleshooting** page flags it under **Virtual controller support**. Join the `input` group, then
restart the computer:

```sh
sudo usermod -aG input "$USER"    # Bazzite: ujust add-user-to-input-group
```

### The pad works, but arrives as an Xbox 360 controller instead of a Steam Deck

The virtual Steam Deck pad attaches through `vhci_hcd`, and only members of the `punktfunk` group may
attach it. The console's **Troubleshooting** page names what's missing under **USB/IP
controllers**. Usually it's the group:

```sh
sudo usermod -aG punktfunk "$USER"    # then restart the computer
sudo modprobe vhci-hcd                # only if the check says the module isn't loaded
```

Join only on a machine you trust: the group can attach any emulated USB device. The same group lets
the host take over [Game Mode](/docs/troubleshooting-stream#game-mode-black-screen-on-connect-or-the-stream-is-stuck-at-the-boxs-resolution).

### Stream lags, then freezes, with a DualSense pad (Bazzite, SELinux)

On an SELinux host, `steamos-manager` floods SELinux denials each time the virtual DualSense opens,
and `setroubleshootd` turns the flood into a CPU storm that outlasts the pad by minutes.

```sh
sudo punktfunk-sysext reapply                 # Bazzite: installs the drop-in that silences it
sudo systemctl mask --now setroubleshootd     # any host; nothing depends on it
```

On a layered or bootc host, install the drop-in yourself:
`sudo semodule -i /usr/share/punktfunk/selinux/punktfunk-ds-inhibit.cil`. Setting the client's
**Controller type** to **Xbox 360** avoids it too, without adaptive triggers, lightbar and touchpad.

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

The trackpads don't move the pointer while Steam is closed. That's normal while the pad is captured.

A 2015 Steam Controller takes the same steps on either host. A Windows host whose gamepad driver
is older than the host gives it an Xbox 360 pad until the driver is reinstalled. On Bluetooth it
needs Valve's Bluetooth firmware, which Steam installs over its cable; pair it in your device's
Bluetooth settings by holding Y while you press the Steam button.

### My controller stopped working at the PC

It is given to a profile, and the PC's desktop doesn't see a controller a profile has. On
**Profiles**, set **Used by** on its row of **Controllers on this host** to **This host**; it
reconnects once. To play it on that profile's seat instead, start the seat.
[Give a controller plugged into the PC to a profile](/docs/profiles#give-a-controller-plugged-into-the-pc-to-a-profile)
has the rest.

### A controller I gave to a profile doesn't work in its games

Check these in order:

- The profile's seat must be running. While it is stopped, nobody can use the controller. Start
  the seat from the profile's card on **Profiles**.
- A controller without a serial number is recognised by its USB port. Plug it back into the port
  it was in when you gave it.
- Only USB controllers can be given. Bluetooth controllers paired to the PC aren't covered.
- On Linux, on an older install, reinstall the `punktfunk-seats` package so its udev rule is
  current. `sudo punktfunk-seats doctor` says when it isn't.

### A controller plugged into the PC shows up on a seat (Windows)

Punktfunk marks every controller plugged into the PC for the console session, so seats don't
list it. If a seat still does, the host isn't running on the PC: restart it from the console.
What Windows does past that mark is under
[Seats](/docs/windows-seats#a-controller-plugged-into-the-pc-appears-on-a-seat).

## Clipboard

### Copy and paste between host and client does nothing

Sharing needs two switches: **Host → Shared clipboard** on the host, and the per-host
toggle in your client.
[Why the toggle does nothing](/docs/clipboard#why-the-toggle-does-nothing-or-is-greyed-out) covers
both, and the setups where nothing crosses.
