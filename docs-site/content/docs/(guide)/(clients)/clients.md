---
title: What each app does
description: What every Punktfunk app can do, what is special on your device, and the punktfunk command for scripts.
---

See what you can do with the Punktfunk app on your device. To get it, start with
[install the app](/docs/install-client).

A few pages say **client** instead of app. A client is the app on the device you play on, and the
host is the computer your games run on.

## In every app

- [Pair](/docs/pairing) with a host once. After that the app connects on its own.
- Browse the host's [game library](/docs/game-library), and choose which
  [profile](/docs/profiles#how-players-pick) plays.
- Use the [controller interface](#the-controller-interface) from the couch.
- Find the hosts on your network without typing an address. Only the Samsung TV app needs one.
- Change the [settings](/docs/client-settings), and use the [shortcuts](/docs/shortcuts) during a
  stream.

The Apple, Android, Linux and Windows apps also have:

- **[Presets](/docs/presets-and-links)**, which keep a set of stream settings under a name.
- **[Links](/docs/punktfunk-links)** that start a stream from a bookmark, a script or another app.
- **A page for each host.** Choose **Host details…** in the menu of the host's card. It holds the
  host's preset, [screen](/docs/client-settings#screen), addresses, pairing and power, and a network
  speed test.

The Linux and Windows apps can also [play the games of a host on the same
PC](/docs/play-on-this-device), without a stream.

## The controller interface

The controller interface is a full-screen version of the app for a TV and a controller. How you open
it depends on the device:

| Device | How it opens |
|---|---|
| Linux, Windows | **Punktfunk Console** in the app menu or Start menu, or **Controller interface** in the app |
| Linux, Windows, Mac, iPhone, iPad, Apple TV, Android phone or tablet | By itself when you connect a controller |
| Android TV, LG TV, Samsung TV, PlayStation 5, Nintendo Switch | Always on |

To change when it opens by itself, use **Controller interface** and **Show it** in the app's
[settings](/docs/client-settings).

The bar at the top has four tabs, and shows the host in use and who plays there:

| In the bar | What it is for |
|---|---|
| **Home** | Your games in rows: **Continue** with the desktop and what you played last, then rows such as **Not played yet** and **Recently added** |
| **Games** | Every game of the host, with search, filters and **Sort** |
| **Controllers** | [Who is Player 1](/docs/players), and Bluetooth pairing |
| **Settings** | The app's [settings](/docs/client-settings), with **Home layout** and **Home rows** under **General** |
| The host's name | Opens **Hosts**: use another host, or **Add host**. **Y** on a host opens its options, with **Host details…** |
| The person's name | Who plays, on a host with two or more [profiles](/docs/profiles) |

On Linux and Windows, press **B** on the main screen until **Power** opens. There you put the device
in front of you to sleep, restart it, shut it down or leave the app. If the host in use is on and
[lets this device put it to sleep](/docs/host-power), one row sleeps both. In Steam's Gaming Mode, use
Steam's own power menu.

## A host with more than one address

A host can have several addresses: one at home, one in your VPN, and perhaps one on a direct cable or
a second network card. They all belong to one card in the app. The app uses the address where the
host answers, and tries the one on your home network first.

Open **Host details…** in the menu of the host's card. **Addresses** lists each address as **In use**,
**Added by you** or **Found automatically**.

- **Add an address**: type it under **Add address**. The address in use stays as it is. You can also
  use **Add host** on the main screen. When the address belongs to a host you already paired, the app
  adds it to that card.
- **Remove an address**: choose **Remove address** beside it. This works for an address you added
  that isn't in use.
- **Stay on one address**: turn on **Keep this address**. The app then never switches, even when that
  address doesn't answer. To move to another one, choose **Use this address** beside it.

These settings are in the Linux, Windows, Apple and Android apps. In the controller interface of the
same apps, **Keep this address** is in **Host details…** under **Connection**.

To reach your host over a VPN, follow [Play away from home](/docs/away-from-home).

## Mac, iPhone, iPad, Apple TV and Vision Pro [#apple-app-mac-iphone-ipad-apple-tv-vision-pro]

- **Library** shows the games of every paired host. It's a tab, and a sidebar row on the Mac.
- A DualSense gets rumble, adaptive triggers, the light bar, motion and the touchpad.
- On a [foldable iPhone](/docs/input#foldable-iphone), the stream follows the fold: the cover screen,
  the inner screen, or the upper half when it stands half open.
- On Apple TV, hold a host's card to open its menu. Play/Pause opens the host's page directly.

### Widgets, Siri and Shortcuts

On an iPhone or iPad you can start a stream without opening the app first:

- **Punktfunk hosts** is a widget for the Home Screen and the Lock Screen. It shows your recent
  hosts, and one tap starts a stream.
- **Game library** is a widget that opens one host's games. Choose the host in the widget, or leave it
  empty for the most recent one.
- **Siri** understands "Connect to *host* in Punktfunk", "Open *host* library in Punktfunk", "Wake
  *host* with Punktfunk" and "End the Punktfunk stream".
- **The Lock Screen** shows a running stream. When the app is in the background, you see how long the
  stream still lasts, and a button ends it.

The Shortcuts app has these actions, for your own automations. All but the last are on the Mac too:

| Action | What it does |
|---|---|
| **Connect to Host** | Starts a stream. You can add a game's id, such as `steam:570`, and a preset. |
| **Open Game Library** | Opens a host's games without a stream |
| **Wake Host** | Wakes a sleeping host that this device has connected to before |
| **End Punktfunk Stream** | Ends the running stream |

## Linux [#linux-desktop-client-gtk4]

- **Hosts** and **Library** are tabs. In the library, **Customize** arranges the sections.
- You can stream from several hosts at once, each in its own window: connect to the next host while
  the first one streams. Your controller follows the window you're in. One host can also stream
  [several profiles](/docs/profiles#two-profiles-of-one-host-at-once).
- While you stream, a banner in the app offers **Disconnect**, or **Disconnect all** for several
  streams.
- **Keyboard shortcuts** in the main menu lists the app's keys.
- To open the controller interface from a script, run `punktfunk-client --browse --fullscreen`.

On an ARM device, see [Linux on ARM](/docs/linux-arm).

## Windows [#windows-desktop-client]

- **Hosts** and **Library** are in the bar on the left. In the library, **Customize** arranges the
  sections, and the search box is in the title bar.
- **Keyboard shortcuts** in the same bar lists the app's keys.
- HDR works when Windows shows HDR on the screen you play on ([HDR](/docs/hdr#per-client)).

## Android phones, tablets and TVs [#android-app-phone--android-tv]

**DualSense and DualShock 4.** Connected by USB, a DualSense, DualSense Edge or DualShock 4 gets the
game's rumble, light bar and motion, and a DualSense its adaptive triggers. Allow the USB prompt when
you plug it in. Over Bluetooth it depends on the controller and the Android version:

| Over Bluetooth | What works |
|---|---|
| DualSense on Android 12 to 14, Android 16 QPR2, or Android 17 and newer | The same as by USB. Allow the Bluetooth prompt. |
| DualSense on another version, DualShock 4 | Buttons, sticks, touchpad, motion and rumble |

**Two screens.** On a handheld with a second screen, such as the Ayn Thor, the stream takes the upper
screen and the lower one shows [controls](/docs/input#dual-screen-handhelds). A foldable that stands
half open works the same way. To turn this off, use **Settings → Display → Dual screen**. If the
lower screen stays dark while you stream, end the stream and
[send your logs](/docs/report-an-issue).

## TVs, consoles and the browser [#webos-app-lg-tv]

Each of these has its own page, with what it can show and which buttons it uses:

- [LG TV](/docs/lg-tv)
- [Samsung TV](/docs/samsung-tv)
- [PlayStation 5](/docs/ps5)
- [Nintendo Switch](/docs/nintendo-switch)
- [Kodi](/docs/kodi)
- [Browser client](/docs/browser-client)

On Xbox Series X and S, there is [Duett](https://duett.tinyoverflow.me), a community app by
tinyoverflow. It isn't made by us.

## Moonlight [#moonlight-anything-else]

On any other device, use a [Moonlight](https://moonlight-stream.org/) app. Turn on GameStream on the
host first: [Connect with Moonlight](/docs/moonlight). On a poor connection the host lowers the
bitrate for Moonlight too, but the speed test needs a Punktfunk app.

## The `punktfunk` command [#scripting-the-punktfunk-cli]

`punktfunk` starts streams from a script or a home automation. It comes with every Linux package and
the Windows installer. With the Flatpak, run it as
`flatpak run --command=punktfunk io.unom.punktfunk`.

```sh
punktfunk discover                            # hosts on this network
punktfunk pair <host>[:port] --pin -          # pair this device; the PIN comes from stdin
punktfunk join -                              # join a friend's host; the invite link comes from stdin
punktfunk hosts list --probe                  # saved hosts, and whether each one answers
punktfunk library <host-ref> --json           # the host's games
punktfunk launch <host-ref> --game <id>       # stream a game, waking the host first
punktfunk profiles <host-ref>                 # who plays on the host; --pick saves one
punktfunk launch <host-ref> --as <profile>    # stream as that profile, this time only
punktfunk end-game <host-ref> --game <id>     # close a game this device launched
punktfunk open 'punktfunk://connect/<host-ref>'
punktfunk speed-test <host-ref>               # speed, loss and a recommended bitrate
punktfunk network-check <host-ref>            # the speed test, then what slows the network down
```

`<host-ref>` is a saved host's name, address or id. There are more commands: `hosts add`,
`hosts forget`, `default-host`, [`wake`](/docs/wake-on-lan#from-the-command-line), `reachable`,
`actions` (put the host to sleep, restart it or shut it down), `screen` (this device's
[host screen](/docs/client-settings#screen)), `presets list`, `device-code` and `reset`.
`punktfunk help <command>` lists what a command takes.

- `pair` takes the PIN from stdin with `--pin -`, or asks for it. It refuses a PIN on the command line.
- `join` takes the invite link from stdin with `-`, or from a file with `--link-file`. It prints this
  device's code, waits for the approval and saves the host. After that, use `launch`.
- `open` asks before it connects, unless the link names the host by its id. `--yes` answers for you.
- `launch` and `punktfunk-session` ask for a locked profile's account password or PIN with echo off
  on a Linux terminal (cancelling exits 0).

A script can read the exit code:

| Code | Meaning |
|---|---|
| 0 | It worked |
| 2 | It couldn't connect |
| 3 | The host no longer trusts this device. Pair again. |
| 4 | The stream's window didn't start |
| 5 | Nothing matched the host or game you named |
| 6 | Somebody has to answer: the device isn't paired, or the host is unknown |

Older scripts that run `punktfunk-client --connect <host>:9777` still work, but they don't wake a
sleeping host.
