---
title: Quick start
description: From nothing to streaming in five steps — install a host, open its console, pair a device, play.
---

Five steps take you from a fresh computer to a stream on your other device. The **host** is the
computer your games run on. Keep it on your home network; to play from somewhere else, see
[Away from home](/docs/away-from-home).

## 1. Install the host

On the computer you stream *from*, follow the page for its system:

| Linux | Windows | macOS |
|---|---|---|
| [Ubuntu](/docs/ubuntu) · [Debian](/docs/debian) · [Fedora](/docs/fedora) · [openSUSE](/docs/opensuse) · [Arch / CachyOS](/docs/arch) · [Omarchy](/docs/omarchy) · [Bazzite](/docs/bazzite) · [SteamOS](/docs/steamos-host) · [NixOS](/docs/nixos) | [Windows 11](/docs/windows-host) | [macOS](/docs/macos-host) |

On Linux, the [guided installer](/docs/install#guided-install) does the same with one command. If
your computer is older or unusual, check [Requirements](/docs/requirements) first.

## 2. Start it

- **Windows, SteamOS and the guided installer:** the host is already running, and it starts again
  on its own.
- **macOS:** opening **Punktfunk Host** starts it. It starts again every time you log in, unless
  you turned **Start at Login** off in its setup window.
- **Linux, installed by hand:** the **Start it** step on your install page starts the host and the
  console. Both start again every time you log in.

The host finds your desktop and announces itself on your network. You don't need to set anything
up for a first stream.

## 3. Open the web console

The web console is the host's own page in a browser. There you let devices in and change settings.

### On the host itself

- **Windows and Linux:** right-click the status icon beside the clock and choose **Open web
  console**. No icon? Open `https://127.0.0.1:47992` in a browser.
- **Mac:** choose **Open Web Console** in the menu bar item. It signs you in, so go on to step 4.

### From another device

Use a phone or laptop on the same network, for example when the host is in Game Mode and shows no
browser. Open **`https://<address>:47992`**, and put the host's address in place of `<address>`,
such as `192.168.1.50`. You can find the address in any of these places:

- The guided installer prints the whole link on its last screen.
- The Punktfunk app from step 4 shows it under **On this network**, on the card of a host you haven't
  paired yet, as `192.168.1.50:9777`. Leave out `:9777`.
- On a Windows host, run `ipconfig` and take the **IPv4 Address**.
- On a Linux host, run `ip route get 1.1.1.1` and take the address after `src`.
- Your router lists the address of every device on your network.

### Sign in

The browser warns you about the certificate, because the host made it itself. Continue anyway, then
sign in with the console password:

| Host | Password |
|---|---|
| Linux | The one you typed in the guided installer. Otherwise print the generated one: `sed -n 's/^PUNKTFUNK_UI_PASSWORD=//p' ~/.config/punktfunk/web-password` |
| SteamOS | `sed -n 's/^PUNKTFUNK_UI_PASSWORD=//p' ~/.config/punktfunk/web.env` |
| Windows | The installer's last page shows it. Or run `punktfunk-host web password` in PowerShell opened as administrator. |
| macOS | The last page of the setup window shows it. You need it only from another device. |

Copy the password before you sign in. After the first sign-in the host no longer keeps it in
readable form, so these commands can't show it again. Lost it?
[Reset it](/docs/forgot-password).

## 4. Install the app and pair it

On the device you want to play on, [install the app](/docs/install-client).
Moonlight works too once you [turn GameStream on](/docs/moonlight).

1. Open the app. Your host is in its list, under **On this network**.

   ![The app's host list on an iPhone: a new host waits under On this network, below the saved ones](/img/client-hosts.png)

2. Select the host and choose **Request access**.
3. In the console, open **Devices**. The device waits under **Waiting for approval**.

   ![The console's Devices page: a Steam Deck waits for approval, with Approve beside it](/img/console-devices.png)

4. Click **Approve**, enter your console password and click **Approve** again.

A device pairs once and connects on its own after that. To pair with a PIN instead, or to give a
device less than full control: [Pair a device](/docs/pairing).

**The host isn't in the list?** [Add it by its address](/docs/pairing#add-a-host-by-its-address).
With a phone, you can also open **Host** in the console, click **Show QR code** and scan it.

## 5. Stream

Select the host and start streaming. The host makes a screen for your device, at that device's
resolution and refresh rate.

A desktop app captures your mouse and keyboard. **Ctrl+Alt+Shift+Q** (⌃⌥⇧Q on a Mac) releases them.

**The host's own monitors turn off while a device streams**, and they come back when the stream
ends. On a Mac host they show the stream's picture instead. To keep them as they are, open
**Displays** in the console and pick the **Desk PC** preset. The stream is then an extra, empty
screen beside your monitors. To have your apps open on the device instead, set
[Your monitors while streaming](/docs/virtual-displays#topology) to **Stay on, stream is main**.

## Next

- Launch games from the stream: [Game library](/docs/game-library) and its
  [plugins](/docs/plugins).
- Set resolution, bitrate, codec and HDR for each device: [Client settings](/docs/client-settings).
  Its **Start in** setting can open the app straight into this host.
- Several people on one host: [Which way fits you](/docs/several-people).
- Stream with nobody logged in, or start the host only when you need it:
  [Keep the host running](/docs/running-as-a-service).
- Coming from Sunshine or Apollo: [Switching from Sunshine](/docs/switching-from-sunshine).
- Something wrong: [Troubleshooting](/docs/troubleshooting).
