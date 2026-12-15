---
title: Quick Start
description: From nothing to streaming in five steps — install a host, open its console, pair a device, play.
---

Five steps take you from a fresh computer to a stream on your other device. Keep the host on your
home network, or reach it over a VPN ([Security](/docs/security)).

## 1. Install the host

On the computer you stream *from*, follow the page for its system:

| Linux | Windows | macOS |
|---|---|---|
| [Ubuntu](/docs/ubuntu) · [Debian](/docs/debian) · [Fedora](/docs/fedora) · [openSUSE](/docs/opensuse) · [Arch / CachyOS](/docs/arch) · [Omarchy](/docs/omarchy) · [Bazzite](/docs/bazzite) · [SteamOS](/docs/steamos-host) · [NixOS](/docs/nixos) | [Windows 11](/docs/windows-host) | [macOS](/docs/macos-host) |

If your computer is older or unusual, check [Requirements](/docs/requirements) first.

## 2. Start it

- **Windows, SteamOS and the guided installer:** the host is already running, and it starts again
  on its own.
- **macOS:** opening **Punktfunk Host** starts it. Turn on **Start at login** in its setup window
  and it starts every time you log in.
- **Linux, installed by hand:** the **Start it** step on your install page starts the host and the
  console. Both start again every time you log in.

The host finds your desktop and announces itself on your network. You don't need to set anything
up for a first stream.

## 3. Open the web console

In a browser, open **`https://<host-ip>:47992`**. The host signs its own certificate, so the
browser warns you once: continue anyway. Sign in with the console password:

| Host | Password |
|---|---|
| Linux | The one you typed in the guided installer. Otherwise print the generated one: `sed -n 's/^PUNKTFUNK_UI_PASSWORD=//p' ~/.config/punktfunk/web-password` |
| SteamOS | `sed -n 's/^PUNKTFUNK_UI_PASSWORD=//p' ~/.config/punktfunk/web.env` |
| Windows | The one you set in the installer, or run `punktfunk-host web password` in an elevated PowerShell |
| macOS | The last page of the setup window shows it |

Copy the password before you sign in: after the first sign-in the console keeps only a hash of
it, and these commands can't show it again. Lost it? [Reset it](/docs/forgot-password).

![The console sign-in card: one password field](/img/console-login.png)

## 4. Install a client and pair it

On the device you stream *to*, install the app from [Install a Client](/docs/install-client).
Moonlight works too once you [turn GameStream on](/docs/moonlight).

Open the app. Your host is already in its list.

![The client's host list: saved hosts with their pairing state, and unpaired hosts found on this network](/img/client-hosts.png)

Select the host and connect. Then, in the console, open **Devices** and click **Approve** next to
the device. To pair with a PIN instead, click **Pair a device** in the console and type the code
into the app. A device pairs once and connects on its own after that. More:
[Pairing & Trust](/docs/pairing).

![The console's Devices page: two devices waiting for approval, and an armed PIN](/img/console-pairing.png)

## 5. Stream

Select the host and start streaming. The host creates a display at your device's resolution and
refresh rate. A desktop app captures your mouse and keyboard; **Ctrl+Alt+Shift+Q** (⌃⌥⇧Q on a
Mac) releases them.

## Next

- Launch games from the stream: [Game library](/docs/game-library) and its
  [plugins](/docs/plugins).
- Set resolution, bitrate, codec and HDR for each device: [Client settings](/docs/client-settings).
  Its **Start in** setting can open the app straight into this host.
- Stream with nobody logged in: [Running as a service](/docs/running-as-a-service).
- Coming from Sunshine or Apollo: [Switching from Sunshine](/docs/switching-from-sunshine).
- Something wrong: [Troubleshooting](/docs/troubleshooting).
