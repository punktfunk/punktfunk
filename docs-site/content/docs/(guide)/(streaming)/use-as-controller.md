---
title: Use a device as a controller
description: Make a handheld, a phone or a small box a controller for a host — its buttons, sticks, gyro and rumble reach the game, and no picture is streamed back.
---

A device can be a controller for a host and nothing more. Its controllers play on the host, and
no picture comes back. The host's sound comes only if you [turn it on](#sound). Use it when the
game is already on a screen in front of you: a Steam Deck as the gamepad for the PC under the TV,
or a small box that only carries the controllers plugged into it.

```mermaid Input goes to the host, feedback comes back
graph LR
  D[Your device<br/>and its controllers] -->|Buttons, sticks, triggers, gyro, touchpad| H[Host<br/>the game on its own screen]
  H -->|Rumble, lights, adaptive triggers| D
```

The host starts no stream for it: no virtual display, no encoder, and its monitors stay as they
are. A running game and a stream to another device go on undisturbed, so one device can show the
picture while another is the controller.

## Start it

The device must be [paired](/docs/pairing) with the host, and the host must be on.

- **In the controller interface** on Linux, Windows, the Steam Deck, Android, iPhone, iPad and
  Mac: the host's options → **Host details…** → **Connection** → **Use as controller**. The
  screen then says that this device is a controller for the host, and how to leave.
- **In the Linux app**: open the menu of the host's card and pick **Use as controller**. The
  card then reads **Connected as controller**, and the bar above the hosts has **Disconnect**.
  The desktop stays awake while it runs.
- **In the Windows app**: open the menu of the host's card and pick **Use as controller**. The
  window then reads **Connected as controller** and has **Disconnect**. The PC stays awake while
  it runs, and closing the app ends it.
- **In the Android app**: open the menu of the host's card and pick **Use as controller**. The
  screen then names the host and has **Disconnect**.
- **On iPhone, iPad and Mac**: open the menu of the host's card, or the host's page, and pick
  **Use as controller**. The screen then names the host and has **Disconnect**. On iPhone and
  iPad, **Virtual controller** puts a controller on the screen.
- **From a command line**, with no window:

  ```sh
  punktfunk-session --controller --connect 192.168.1.20
  ```

  The command runs until you leave, the host ends the session, or the connection is lost.
  [A box with no screen](#a-box-with-no-screen) keeps it running.

A host older than this feature answers **This host runs an older version of Punktfunk. Update the
host, then connect again.** It never starts a stream instead.

## Leave

Hold **L1 + R1 + Start + Select** on a controller for a second: the
[shortcut that leaves a stream](/docs/shortcuts#leaving-with-a-controller). A controller's other
buttons go to the game, **B** included. Each device has a second way out:

| | |
|---|---|
| Controller interface on Linux, Windows and the Steam Deck | A keyboard's **Esc** |
| Linux app, Windows app, Android, iPhone, iPad, Mac | **Disconnect** on the screen |
| Android | Going back twice |
| Mac | **⌃⌥⇧D** |
| Command line | **Ctrl+C** |

A phone or tablet is a controller only while the app is open. Switching to another app or
locking the device ends the session.

If your own shortcuts leave no way out on a controller, this mode uses the default one.

## What reaches the host

| | |
|---|---|
| Buttons, sticks, triggers, gyro, touchpad | As in a stream, passed through unchanged |
| Rumble, light bar, adaptive triggers | Come back to the controller |
| [Controller speaker and haptics](/docs/controller-audio) | As in a stream, with the same settings |
| Keyboard and mouse | Not sent |
| The host's sound | Stays on the host, and plays on the device too once you [turn it on](#sound) |

The device's controllers join the ones already playing on the host. They stay when another
device's stream ends.

On a Mac, keep Punktfunk in front: controllers are sent only while it is the active app.

## Sound

The host's sound can also play on the device, for headphones on a Steam Deck or a speaker beside
the box. It is off each time you connect. Turning it on or off does not reconnect, and the host's
own speakers keep playing.

- **In the controller interface** on Linux, Windows and the Steam Deck: press the screen that says
  this device is a controller, with a finger or the mouse. **Enter** on a keyboard does the same.
  Press again to turn it off.
- **In the Linux app**: the **Sound** switch under the bar that has **Disconnect**.
- **In the Windows and Android apps, and on iPhone, iPad and Mac**: the **Sound** switch above
  **Disconnect**.
- **From a command line**: add `--sound`. In the [unit](#a-box-with-no-screen), add it to the
  `ExecStart` line.

The host needs this feature too. With an older host the screen offers no sound, the apps show
no switch, and `--sound` says **This host can't send its sound to a controller. Update the host,
then connect again.** The controllers work either way.

## A box with no screen

A small Linux box with controllers plugged in can be a controller and nothing else.
[Install the app](/docs/install-client), then pair the box once with
[`punktfunk pair`](/docs/clients#scripting-the-punktfunk-cli).

With `--redial` the command never gives up: when a dial fails, the host ends the session or the
connection is lost, it dials again five seconds later. So the box finds the host again after the
host sleeps or restarts.

```mermaid The box dials until it is told to stop
graph TD
  Dial[Dial the host] -->|Answered| Play[Controllers play]
  Dial -->|No answer, or refused| Wait[Wait 5 s]
  Play -->|Host ended it, or connection lost| Wait
  Wait --> Dial
  Play -->|Leave shortcut| Stop[Command ends]
```

To start it with the box, save this as `~/.config/systemd/user/punktfunk-controller.service`:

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

```sh
systemctl --user enable --now punktfunk-controller
loginctl enable-linger "$USER"     # start at boot, before anyone logs in
```

Holding the leave shortcut ends the command, and the unit leaves it ended.
`systemctl --user start punktfunk-controller` connects again, as does a restart of the box.
[Embed the player](/docs/developers/session-process#controller-only) lists what the command
prints.

## Which desktop gets the controllers

On a host where [profiles](/docs/profiles) have a desktop of their own, the controllers go where
a stream from this device would: to the desktop of the profile the device remembers for that
host, or the one `--as` names on the command line. That desktop must already be running. A
controller never starts it.

## Access

A device whose [access level](/docs/access-levels) is **Controller only** can use this mode: the
level limits what a device may send, and this mode sends nothing but controller input. A **View
only** device is refused.
