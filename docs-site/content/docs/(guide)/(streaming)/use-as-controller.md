---
title: Use a device as a controller
description: Turn a Steam Deck, a phone or a small PC into a controller for a host whose game is already on a screen in front of you.
---

Your device can be just a controller for the host. Its buttons, sticks and gyro play the game, and
no picture comes back. Use it when the game is already on a screen in front of you: a Steam Deck as
the controller for the PC under the TV, or a small PC that only has controllers plugged into it.

```mermaid Input goes to the host, feedback comes back
graph LR
  D[Your device<br/>and its controllers] -->|Buttons, sticks, triggers, gyro, touchpad| H[Host<br/>the game on its own screen]
  H -->|Rumble, lights, adaptive triggers| D
```

Nothing changes on the host: its monitors stay on, and a running game or a stream to another device
goes on. So one device can show the picture while another is the controller.

## Start it

The device must be [paired](/docs/pairing) with the host, and the host must be on. Then choose **Use
as controller**:

| App | Where it is |
|---|---|
| Linux, Windows, Android | The menu of the host's card |
| iPhone, iPad, Mac | The menu of the host's card, or the host's page |
| Controller interface, the Steam Deck included | The host's menu → **Host details…** → **Connection** |

The app then says that this device is a controller for the host. While it is:

- **On Linux and Windows**, your device doesn't go to sleep. Closing the Windows app ends it.
- **On Android, iPhone and iPad**, keep the app open. Switching to another app or locking the device
  ends it.
- **On a Mac**, keep Punktfunk in front. Only the app in front gets the controllers.
- **On iPhone and iPad**, **Virtual controller** puts a controller on the screen.

If it says **This host runs an older version of Punktfunk. Update the host, then connect again.**,
do that first.

## Leave

Hold **L1 + R1 + Start + Select** on a controller for a second, the same [shortcut that leaves a
stream](/docs/shortcuts#leaving-with-a-controller). All other buttons go to the game, **B**
included. There is a second way on each device:

| Device | Second way out |
|---|---|
| Controller interface on Linux, Windows and the Steam Deck | **Esc** on a keyboard |
| The app on Linux, Windows, Android, iPhone, iPad and Mac | **Disconnect** on the screen |
| Android | Go back twice |
| Mac | **⌃⌥⇧D** |
| Command line | **Ctrl+C** |

If you removed every way to leave from your own [shortcuts](/docs/shortcuts#changing-a-shortcut),
the one above still works here.

## What reaches the host

| | |
|---|---|
| Buttons, sticks, triggers, gyro, touchpad | Reach the game as in a stream |
| Rumble, light bar, adaptive triggers | Come back to the controller |
| [Controller speaker and haptics](/docs/controller-audio) | Work as in a stream, with the same settings |
| Keyboard and mouse | Aren't sent |
| The host's sound | Stays on the host, unless you [turn it on](#sound) |

The device's controllers join the ones that already play on the host, and stay when another device's
stream ends.

## Sound

The host's sound can play on the device too, for headphones on a Steam Deck for example. It is off
each time you connect. The host's own speakers keep playing.

- **In the apps**, turn on **Sound**, beside **Disconnect**.
- **In the controller interface** on Linux, Windows and the Steam Deck, tap or click the screen that
  says this device is a controller, or press **Enter** on a keyboard. Do it again to turn the sound
  off.
- **On the command line**, add `--sound`.

If there is no switch, or the app says **This host can't send its sound to a controller. Update the
host, then connect again.**, the host is too old for this. The controllers work either way.

## A computer with no screen [#a-box-with-no-screen]

A small Linux PC with controllers plugged in can do this by itself, without a window. [Install the
app](/docs/install-client) and pair the PC once with [`punktfunk
pair`](/docs/clients#scripting-the-punktfunk-cli). Then try it, with your host's address:

```sh
punktfunk-session --controller --connect 192.168.1.20
```

The command runs until you leave, the host ends it or the connection is lost. With `--redial` it
never gives up: it connects again five seconds later, so it finds the host after the host slept or
restarted.

To start it with the computer, save this as `~/.config/systemd/user/punktfunk-controller.service`:

```ini
[Unit]
Description=Punktfunk controller
After=network-online.target

[Service]
ExecStart=/usr/bin/punktfunk-session --controller --redial --connect 192.168.1.20
Restart=on-failure

[Install]
WantedBy=default.target
```

Then turn it on. The second line lets it start before anyone logs in:

```sh
systemctl --user enable --now punktfunk-controller
loginctl enable-linger "$USER"
```

If you leave with the shortcut, it stays off until the computer restarts or you run `systemctl
--user start punktfunk-controller`.

For scripts, [Embed the player](/docs/developers/session-process#controller-only) lists what the
command prints.

## On a host with several profiles [#which-desktop-gets-the-controllers]

Where [profiles](/docs/profiles) have a desktop of their own, the controllers go to the profile this
device last used on that host. On the command line, `--as` picks another one. That desktop must
already be running; a controller doesn't start it.

## Who may use it [#access]

A device with the [access level](/docs/access-levels) **Controller only** or **Full control** can
use this. A **View only** device can't.
