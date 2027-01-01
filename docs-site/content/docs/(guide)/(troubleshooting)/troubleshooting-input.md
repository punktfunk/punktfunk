---
title: Controllers, keyboard and mouse
description: Fixes for a controller that does nothing, a mouse stuck in the stream, wrong characters, pointer speed and copy and paste.
---

Fixes for controllers, keyboard, mouse and the shared clipboard.

## Controllers

### My controller does nothing

Find out first which side has the problem. Start a stream, open the host's
[web console](/docs/web-console) and go to **Diagnostics** → **Controllers**. Press buttons on the
controller. The page lights up everything that reaches the host.

**Nothing lights up, or the controller isn't there.** The problem is on the device you play on:

1. Check that the app sees the controller. Test it outside a stream:

   | App | Where |
   |---|---|
   | Controller interface, except on Samsung TV and in the browser | **Controllers** → **Test controller**, below the controller |
   | Mac, iPhone, iPad, Apple TV | **Settings** → **Controllers** → **Test controller…** |
   | Android | **Settings** → **Connected controllers** → **Test inputs** |

   If the test shows nothing either, connect the controller to the device again. On Android, the
   controller interface also has **Not showing?**, below **Add a controller**. It lists the access
   that some controllers need.
2. On Linux and Windows, click the picture. The app sends a controller only while its window is in
   front and has [captured your input](/docs/shortcuts#getting-your-input-back).
3. Check that **Forward controllers** is on in the app's settings under **Controllers**. The row
   shows when **Show advanced** is on, under **General**.
4. Check the device's access. In the web console, open **Devices** → the device's **Edit access**.
   With **View only**, a device sends nothing.

**The buttons light up, but the game ignores them.** The problem is on the host:

1. In the web console, open **Diagnostics** → **Troubleshooting** and fix what the health checks name.
   - On Linux it is usually **Virtual controller support**: see
     [Games see no controller](#a-controller-is-detected-but-games-dont-see-it-linux).
   - On Windows it is **Virtual controller driver**: run the Punktfunk installer again with
     **Controller drivers** on.
2. Try another **Controller type** in the app's settings under **Controllers**, then reconnect.
   [Controller types](/docs/controller-types) says what each type can do.
3. Restart the game. Some games look for controllers only when they start.

### Motion controls don't work

The stream says **Motion controls won't work in this stream. Set Controller type to DualSense.** An
Xbox controller has no motion sensor, so a game can't get motion from one. In the app's settings under
**Controllers**, set **Controller type** to **DualSense** and reconnect.

### Games see no controller on a Linux host [#a-controller-is-detected-but-games-dont-see-it-linux]

The host isn't allowed to create virtual controllers. The web console says so under **Diagnostics** →
**Troubleshooting**, in the health check **Virtual controller support**. Add your user to the `input`
group:

```sh
sudo usermod -aG input "$USER"        # most systems
ujust add-user-to-input-group add     # Bazzite, Bluefin, Aurora
```

Then restart the computer. Signing out isn't enough.

### My Steam Deck arrives as an Xbox 360 controller [#the-pad-works-but-arrives-as-an-xbox-360-controller-instead-of-a-steam-deck]

The host needs a kernel module and membership in the `punktfunk` group to create a virtual Steam Deck
controller. The health check **Virtual USB controllers** names what is missing. Usually it's the group:

```sh
sudo usermod -aG punktfunk "$USER"    # then restart the computer
sudo modprobe vhci-hcd                # only if the check says the module isn't loaded
```

Join the group only on a computer you trust, because its members can create any virtual USB device. The
same group lets the host take over
[Game Mode](/docs/troubleshooting-stream#game-mode-black-screen-on-connect-or-the-stream-is-stuck-at-the-boxs-resolution).

### My controller stopped working at the PC

The controller is given to a profile, so the PC's own desktop doesn't see it. In the web console, open
**Profiles**, find it under **Controllers on this host** and set **Used by** to **This host**. The
controller reconnects once.

To play with it on that profile's seat instead, start the seat.
[Give a controller to a profile](/docs/linux-seats#give-a-controller-to-a-profile) has the rest.

### A controller I gave to a profile doesn't work in its games

Check these in order:

1. The profile's seat runs. While it is stopped, nobody can use the controller. Start the seat from
   the profile's card on **Profiles**.
2. A controller with a cable is in the USB port it was in when you gave it. A controller without a
   serial number is recognized by its port.
3. The controller is connected the way it was when you gave it. One that you gave over Bluetooth has to
   be given again when you use it with a cable, and the other way round.
4. On a Linux host, run `sudo punktfunk-seats doctor`. If it says that the installed seat rule can't
   give controllers to profiles, reinstall the `punktfunk-seats` package.

### A controller plugged into the PC shows up on a seat (Windows)

The Punktfunk service keeps every controller that is plugged into the PC for the PC's own desktop. If
a seat lists one, the service isn't running. Run `punktfunk-host service restart` in PowerShell, opened
with **Run as administrator**.

A few games still list such a controller:
[Seats on Windows](/docs/windows-seats#a-controller-plugged-into-the-pc-appears-on-a-seat).

### My iPhone, iPad, Apple TV or Mac doesn't read my Steam Controller

On an iPhone, iPad or Apple TV, the controller doesn't show up. On a Mac, it plays as a plain controller
and also types or moves the mouse. Punktfunk isn't allowed to read it. Other controllers don't need this
permission.

| Device | Allow Punktfunk here |
|---|---|
| iPhone, iPad | **Settings** → **Apps** → **Punktfunk** → **Bluetooth** |
| Apple TV | **Settings** → **General** → **Privacy & Security** → **Bluetooth** |
| Mac, over Bluetooth | **System Settings** → **Privacy & Security** → **Bluetooth** |
| Mac, by cable or with its dongle | **System Settings** → **Privacy & Security** → **Input Monitoring** |

Also pair the controller in the device's own Bluetooth settings first, unless it uses a cable or its dongle.

### Steam doesn't list my Steam Controller 2

Only Steam can read this controller, so it does nothing in a game until Steam on the host lists it.

- **Windows host:** run the Punktfunk installer again with **Controller drivers** on. It reinstalls the
  driver.
- **Linux host:** search the host's log for `attached via usbip`.
  - The line is missing: the host couldn't create the controller. Fix
    [the `punktfunk` group and the module](#the-pad-works-but-arrives-as-an-xbox-360-controller-instead-of-a-steam-deck)
    first.
  - The line is there, but no `answering feature GET` follows: Steam isn't allowed to read the
    controller. Reinstall the Punktfunk package, which brings the rule for this. Then run
    `sudo udevadm control --reload && sudo udevadm trigger` and reconnect.

While Steam is closed, the controller's trackpads don't move the pointer. That is normal.

**The original Steam Controller (2015)** takes the same steps. If it arrives as an Xbox 360 controller
on a Windows host, the driver is older than the host, so reinstall it as above. To use the controller
over Bluetooth, let Steam install the Bluetooth firmware on it over a cable first. Then hold Y, press
the Steam button, and pair it in your device's Bluetooth settings.

### Stream lags, then freezes, with a DualSense (Bazzite, SELinux) [#stream-lags-then-freezes-with-a-dualsense-pad-bazzite-selinux]

SELinux, the security system of Bazzite and Fedora, blocks a part of SteamOS that looks at every
PlayStation controller. Each block is logged, and `setroubleshootd` keeps the processor busy with
these logs for minutes.

On Bazzite, install Punktfunk's rule that stops the logging:

```sh
sudo punktfunk-sysext reapply
```

If you layered the Punktfunk package or built your own image, install the rule yourself:

```sh
sudo semodule -i /usr/share/punktfunk/selinux/punktfunk-ds-inhibit.cil
```

If the freezes stay, turn the log helper off. Nothing depends on it:

```sh
sudo systemctl mask --now setroubleshootd
```

Setting **Controller type** to **Xbox 360** in the app avoids the problem too, but you lose the
adaptive triggers, the light bar and the touchpad.

## Keyboard and mouse

### My mouse and keyboard are stuck in the stream

The stream takes them on purpose, so that every key reaches the host. Press **Ctrl+Alt+Shift+Q**, or
**⌃⌥⇧Q** on a Mac, to get them back. To give them to the stream again, click the picture.
[Getting your input back](/docs/shortcuts#getting-your-input-back) lists the way for every app.

### My keyboard types the wrong characters

If `#` comes out as `\`, or Y and Z are swapped, the host uses another keyboard layout than your
keyboard. Punktfunk sends which key you pressed, and the host's layout decides the character.

- **Windows, Mac, KDE, GNOME:** set the layout in the host's keyboard settings.
- **Other Linux desktops (Sway, Hyprland, niri, …) and Game Mode:** set the layout for the whole
  system, then reconnect:

  ```sh
  sudo localectl set-x11-keymap de pc105 nodeadkeys   # your layout, model, variant
  ```

If Game Mode still types US characters, the host's log says `this build ignores XKB_DEFAULT_*`.
[Update](/docs/updating) `punktfunk-gamescope`.

### The pointer is too fast or too slow

With **Mouse input** set to **Capture (games)**, the host treats your mouse like one that is plugged
into it. The host's own mouse setting decides the speed. [Pointer speed](/docs/input#pointer-speed)
says where each host keeps that setting. A game on the host's desktop ignores it and reads the mouse
directly, so change the sensitivity in the game, or the DPI of your mouse.

On a Linux host, the stream uses a virtual mouse where the desktop accepts one. Two lines in
[`host.env`](/docs/configuration) change that after a restart of the host:

- `PUNKTFUNK_MOUSE=0` turns the virtual mouse off. The pointer then moves without acceleration.
- `PUNKTFUNK_MOUSE=1` always uses it. Set this only if the host's log says `reads_uinput=false` and
  your desktop does accept mice that you plug in. On a desktop that accepts none, such as one without
  a monitor, the pointer then doesn't move at all.

## Clipboard

### Copy and paste does nothing [#copy-and-paste-between-host-and-client-does-nothing]

Three switches must be on:

1. **On the host:** **Host** → **Streaming** → **Shared clipboard** in the web console.
2. **For your device:** **Devices** → the device's **Edit access** includes **Clipboard**. **Full
   control** does. **Controller only** and **View only** don't.
3. **In the app:** **Share clipboard** on the host's page, under **Connection**.

Then connect again. If it still does nothing, see
[Why the toggle does nothing](/docs/clipboard#why-the-toggle-does-nothing-or-is-greyed-out).
