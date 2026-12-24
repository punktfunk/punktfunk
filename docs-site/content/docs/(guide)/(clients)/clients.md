---
title: Clients
description: The Punktfunk apps for Apple devices, Linux, Windows, Android and LG TVs, the browser client, the Samsung TV app, Moonlight, and the punktfunk command — what each does and which to pick.
---

Pick the app for the device you stream *to*. Install steps for each are on
[Install a Client](/docs/install-client).

## Which should I use?

| You're streaming to… | Use |
|---|---|
| A Mac, iPhone, iPad, Apple TV or Apple Vision Pro | The [Apple app](#apple-app-mac-iphone-ipad-apple-tv-vision-pro) |
| A Linux desktop or laptop | The [Linux app](#linux-desktop-client-gtk4) |
| A Steam Deck | The [Decky plugin](/docs/steam-deck) in Gaming Mode, the Linux app in Desktop Mode |
| A Windows PC | The [Windows app](#windows-desktop-client) |
| An Android phone, tablet or TV | The [Android app](#android-app-phone--android-tv) |
| An LG webOS TV | The [webOS app](#webos-app-lg-tv) |
| A Samsung TV | The [Samsung TV app](/docs/samsung-tv) (preview) |
| A browser tab, with nothing to install | The [browser client](/docs/browser-client) (preview) |
| Any other device | [Moonlight](#moonlight-anything-else) |
| Scripts and home automation | The [`punktfunk` command](#scripting-the-punktfunk-cli) |

Every Punktfunk app [pairs](/docs/pairing) once and reconnects on its own, browses the host's
[game library](/docs/game-library), lets you pick which [profile](/docs/profiles#how-players-pick)
plays, and has a controller interface for the couch. All but the Samsung TV app find hosts on your
network by themselves. Their settings are on [Client settings](/docs/client-settings), and the
keys that get your input back during a stream are on
[Shortcuts](/docs/shortcuts#getting-your-input-back).

The Apple, Android, Linux and Windows apps also have [presets](/docs/presets-and-links) and open
[`punktfunk://` links](/docs/presets-and-links#punktfunk-links), and each host card has a host page
behind its ⓘ: presets, the [host screen](/docs/client-settings#screen), the address and Wake-on-LAN
MAC, pairing, power and a network speed test. On the PC that runs a host, the Linux and Windows
apps play its games there, with no stream: [Play on this device](/docs/play-on-this-device).

## Apple app (Mac, iPhone, iPad, Apple TV, Vision Pro)

One app for macOS, iOS, iPadOS, tvOS and visionOS. It adds:

- A **Library** tab (a sidebar row on the Mac) with a chip for each paired host and pinned preset.
- On Apple TV, the host page opens when you hold a card or press Play/Pause on it.
- Widgets for hosts and the game library, a Live Activity while you stream, and Shortcuts actions
  for Siri.
- DualSense rumble, adaptive triggers, lightbar, motion and touchpad.
- On a foldable iPhone, a stream that follows the fold: the cover screen, the inner screen, and the
  upright half when it sits half open like a laptop
  ([foldable iPhone](/docs/input#foldable-iphone)).

## Linux desktop client (GTK4)

`punktfunk-client` is a GTK4 app with hardware decode (Vulkan Video or VAAPI, or V4L2
[on ARM](/docs/linux-arm)), PipeWire audio and SDL3 controllers. It adds:

- **Hosts** and **Library** tabs, which move to the bottom when the window is narrow. The Library
  has a chip for each paired host and pinned preset, and sections you arrange with **Customize**.
- Streams from several hosts at once, each in its own window: connect to the next host from the
  same app. One host can stream [several profiles](/docs/profiles#two-profiles-of-one-host-at-once)
  too. A controller follows the window you're in.
- A banner while you stream, with **Disconnect**. With several streams it offers **Disconnect
  all**. **Disconnect** in a host card's menu ends every stream of that host.
- A list of the app's keys under **Keyboard shortcuts** in the menu.

For the couch, open **Punktfunk Console** from your app menu, click the gamepad button in the
header bar, or run `punktfunk-client --browse --fullscreen`. The **Controller interface** setting
opens it by itself when a controller connects.

## Windows desktop client

A WinUI 3 app for x64 and Arm64 with hardware decode (Vulkan Video or D3D11VA), HDR, WASAPI audio
and SDL3 controllers. It adds:

- **Hosts** and **Library** in a pane on the left, which narrows to icons in a small window. The
  Library has a chip for each paired host and pinned preset, a search box in the title bar, and
  sections you arrange with **Customize**.
- A list of the app's keys under **Keyboard shortcuts** in the pane.

For a TV or HTPC, open **Punktfunk Console** from the Start menu or **Controller interface** in the
pane. The **Controller interface** setting opens it by itself when a controller connects.

## Android app (phone + Android TV)

One app for phones, tablets and Android TV, with hardware decode, [HDR10](/docs/hdr#per-client), a
microphone uplink and D-pad navigation.

Plug a DualSense, DualSense Edge or DualShock 4 in by USB and allow the USB prompt, and the game's
rumble, adaptive triggers, lightbar and gyro work on it. **Settings → Controllers → DualSense over
USB** turns this off.

A DualSense or DualSense Edge paired over Bluetooth does the same on Android 12 to 14, Android 16
QPR2 and Android 17 or newer, once you allow the Bluetooth prompt. On other Android versions, and
for a DualShock 4, Bluetooth carries buttons, sticks, touchpad, gyro and rumble.

On a handheld with a second, smaller screen below the first (an Ayn Thor, a Retroid Pocket with the
Dual Screen add-on) or a foldable half-opened like a laptop, the stream takes the top screen and
the lower one shows a panel of controls
([dual-screen handhelds](/docs/input#dual-screen-handhelds)). **Settings → Display → Second
screen** turns it off. If the lower screen stays dark while you stream, end the stream and
[send your logs](/docs/report-an-issue).

## webOS app (LG TV)

[client-webos](https://github.com/punktfunk/client-webos) is the Punktfunk app for LG TVs on webOS 5
or newer. On webOS 3.5 to 4.x it streams H.264 only, without HDR. It uses the TV's hardware decoder
and works with the Magic Remote. It isn't in the LG Content Store:
[install it from the Homebrew Channel](/docs/install-client#lg-webos-tv-community).

## Moonlight (anything else)

Any [Moonlight](https://moonlight-stream.org/) client can stream once you turn on GameStream on the
host: see [Connect with Moonlight](/docs/moonlight). The host adapts the stream to a lossy link.
The speed test and jumbo frames need a Punktfunk app.

## Scripting: the `punktfunk` CLI

`punktfunk` is the command-line client. It ships with every Linux package and the Windows
installer. Under the Flatpak, run it as `flatpak run --command=punktfunk io.unom.punktfunk`.

```sh
punktfunk discover                            # hosts advertising on this network
punktfunk pair <host>[:port] --pin -          # pair this device; PIN on stdin
punktfunk join -                              # join a friend's host; invite link on stdin
punktfunk hosts list --probe                  # saved hosts, each checked live
punktfunk library <host-ref> --json           # the host's games
punktfunk launch <host-ref> --game <id>       # stream a game, waking the host first
punktfunk profiles <host-ref>                 # who plays on the host; --pick saves one
punktfunk launch <host-ref> --as <profile>    # stream as that profile, this time only
punktfunk end-game <host-ref> --game <id>     # close a game this device launched
punktfunk open 'punktfunk://connect/<host-ref>'
punktfunk speed-test <host-ref>               # throughput, loss and a recommended bitrate
punktfunk network-check <host-ref>            # the speed test, then what slows the link
```

A `<host-ref>` is a saved host's id, its name or its address. Also: `hosts add`, `hosts forget`,
`default-host`, [`wake`](/docs/wake-on-lan#from-the-command-line), `reachable`, `actions` (sleep,
restart or shut down the host), `screen` (this device's [host screen](/docs/client-settings#screen)),
`presets list`, `device-code` and `reset`. `punktfunk help <command>` lists a command's flags.

- `pair` reads the PIN from stdin with `--pin -`, or asks for it on a terminal. A PIN on the command
  line is refused.
- `join` reads the invite link from stdin with `-`, or from a file with `--link-file`. It prints this
  device's code, waits for the approval and saves the host. `launch` then streams from it.
- `open` asks before connecting unless the link names the host by its id. `--yes` answers for you;
  with no terminal and no `--yes` it exits 6.
- Exit codes: **0** ok, **2** connect failed, **3** trust rejected (pair again), **4** the renderer
  didn't start, **5** nothing matched, **6** needs a person (pairing or an unknown host).

Older scripts that run `punktfunk-client --connect <host>:9777` still work, and on Windows so do
`--discover` and `--headless --speed-test`. These don't wake a sleeping host.
