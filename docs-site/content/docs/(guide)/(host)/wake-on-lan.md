---
title: Wake a sleeping host
description: Set up your host so that Punktfunk apps can wake it with Wake-on-LAN, at home or from outside your network.
---

Punktfunk apps wake a sleeping host with Wake-on-LAN: a small message on the network, called a magic
packet, that tells a computer's network card to switch the computer on. The apps do this by
themselves. The host computer has to be set up to wake, and that is the part that usually fails: see
[Set up the computer to wake](#arming-the-machine).

To put the host to sleep, see [Host power](/docs/host-power).

## Before you rely on it

- **The app has to see the host awake once.** It learns the address of the host's network card (its
  MAC address) from the host and saves it. Open the app on the same network while the host is on.
  Some apps also let you [type it in](#wake-a-host-by-hand).
- **The app and the host have to be on the same network.** The magic packet doesn't travel through a
  VPN such as Tailscale: see [Wake it from outside your home](#wake-it-from-outside-your-home).
- **Connect the host by cable if you can.** Over Wi-Fi it works only if the host's Wi-Fi card
  supports Wake on Wireless LAN.

## What happens when you connect

**Auto-wake on connect** is on by default ([app settings](/docs/client-settings#behavior)). When you
open a saved host that doesn't answer, the app:

1. Sends the magic packet and tries to connect at the same time. The host may be awake although the
   app didn't see it.
2. Shows **Waking ⟨host⟩…** if it can't connect. It sends the packet again every 6 seconds and checks
   for the host every second.
3. Connects as soon as the host answers. After 90 seconds it says **⟨host⟩ didn't wake** and offers
   **Retry**.

Turn auto-wake off if you reach your hosts through a VPN. They look asleep to the app when they
aren't.

## Wake a host by hand

You can wake a host while it is offline, once the app knows its MAC address:

| App | How to wake it | Where to type the **Wake-on-LAN MAC** |
|---|---|---|
| Linux, Windows | **Wake host** in the host's menu | **Host details…** → **Connection** |
| Mac, iPhone, iPad, Apple TV | **Wake host** in the host's menu | **Host details…** → **Connection** |
| Android phone or tablet | **Wake host** in the host's menu | **Host details…** → **Connection** → **Edit…** |
| Controller interface, which Android TV always uses | **Wake** under the host's card, or **Wake host** in its menu | You can't. The app learns the address while the host is on. |
| [Browser client](/docs/browser-client#links-wake-and-power) | Click the sleeping host's card, or **Wake host** in its menu | You can't |

- On an iPhone or iPad, you can say to Siri *"Wake ⟨host⟩ with Punktfunk"*. The Apple apps also add a
  **Wake Host** action to Shortcuts.
- Android 17 and newer asks whether the app may reach devices on your network. Without that
  permission, the app can't wake a host.
- The [Steam Deck plugin](/docs/steam-deck) uses the app's own auto-wake setting.

### From the command line

With the [`punktfunk` command](/docs/clients#scripting-the-punktfunk-cli):

```bash
punktfunk wake <host-ref> [--wait]
```

`<host-ref>` is a saved host's id, name or address. Without `--wait`, the command sends the packet and
returns. With `--wait`, it sends the packet again every 6 seconds and returns when the host answers,
or after 90 seconds.

| Exit code | Meaning |
|---|---|
| `0` | The packet is sent. With `--wait`, the host is up. |
| `2` | With `--wait`, the host didn't answer within 90 seconds. |
| `5` | No saved host matches, two hosts have that name, or no MAC address is known yet. |
| `6` | That address isn't a saved host. [Pair it first](#from-any-computer-with-ssh). |

`punktfunk launch` wakes the host by itself while auto-wake is on.

## Wake it from outside your home

The magic packet has to come from a device on the host's own network. So you need a second computer
there that is always on, such as a NAS, a home server or a Raspberry Pi. Reach that computer through
your VPN, and let it wake the host. There are two ways.

If you have no such computer, turn off automatic sleep on the host instead
([Play away from home](/docs/away-from-home)). A friend you invited can't wake your host.

### From a browser

Run the [browser client](/docs/browser-client) on the computer that is always on. When you open its
page and click the sleeping host's card, that computer sends the packet.

1. At home, pair your browser with the host. Only a paired browser can wake it.
2. Set the page up [for use outside your network](/docs/browser-client#from-outside-your-network).
3. When you are away, open the page and click the host's card. The host has about a minute to answer.

### From any computer with SSH

Install the [Linux app](/docs/install-client#linux-desktop-flatpak) on the computer that is always on.
Do this once, while the host is on:

```bash
# With your host's address. It asks for the PIN:
flatpak run --command=punktfunk io.unom.punktfunk pair 192.168.1.50
# Learns the host's MAC address:
flatpak run --command=punktfunk io.unom.punktfunk discover
```

The PIN comes from **Devices** → **Pair a device** in the host's
[web console](/docs/web-console#arm-pairing). From then on, you wake the host from anywhere:

```bash
ssh <always-on computer> flatpak run --command=punktfunk io.unom.punktfunk wake 192.168.1.50 --wait
```

It returns when the host is up. If you installed the app from a package and not as a Flatpak, write
[`punktfunk`](/docs/clients#scripting-the-punktfunk-cli) in place of
`flatpak run --command=punktfunk io.unom.punktfunk`.

## Set up the computer to wake [#arming-the-machine]

Punktfunk never changes these settings. On a PC, two things have to be on:

1. **In the BIOS or UEFI:** **Wake on LAN**, **Wake on PCIe**, or your vendor's name for it.
2. **In the operating system:** the network card has to react to a magic packet. The sections below
   show how, for Linux and Windows.

On a Mac, turn on [**Wake for network access**](#macos).

### Check the host log first

Linux and Mac hosts check this setting each time they start, and write one line to the log. Open the
log in the web console under **Diagnostics** → **Troubleshooting**. Windows hosts don't check it.

| The log says | Meaning |
|---|---|
| `Wake-on-LAN armed` or `Wake-on-WLAN armed` | The network card is ready. WLAN is Wi-Fi. |
| `Wake for network access is on` | The Mac is ready. |
| `NOT armed` or `Wake for network access is OFF` | The host won't wake. The same line names the fix. |
| Nothing | The host couldn't find out, because `ethtool` or `iw` is missing or the driver didn't answer. The host also skips the check when it doesn't announce itself on your network. |

### Linux (wired)

`ethtool` shows the state of the card: `Wake-on: g` means that it reacts to a magic packet, and `d`
means off. The second command turns it on. Replace `enp5s0` with your card's name, which `ip link`
lists:

```bash
ethtool enp5s0
sudo ethtool -s enp5s0 wol g
```

On many systems a restart resets this. Check again after the next one, and set it permanently in your
distribution's network settings.

### Linux (Wi-Fi)

For most Wi-Fi cards `ethtool` shows `Wake-on: d` whatever their state. Ask `iw` instead. It needs the
card's internal name, usually `phy0`, which `cat /sys/class/net/wlan0/phy80211/name` shows:

```bash
iw phy phy0 wowlan show
sudo iw phy phy0 wowlan enable magic-packet
```

A card that is ready shows `* wake up on magic packet`. NetworkManager resets this each time it
connects. If your system uses NetworkManager, set it on the connection instead:

```bash
sudo nmcli connection modify <connection> 802-11-wireless.wake-on-wlan magic
```

`command failed: Operation not supported` means that this Wi-Fi card can't wake the computer.

If the card is ready and the host still never wakes, turn off broadcast filtering on your access
point ("multicast enhancement" or "IGMP snooping"). Some laptops also cut the power to the Wi-Fi card
in deep sleep, and no setting changes that.

### Windows

1. Open **Device Manager** → **Network adapters**, and open your adapter's properties.
2. On **Power Management**, allow the device to wake the computer.
3. On **Advanced**, turn on **Wake on Magic Packet** if it's listed. On a Wi-Fi card it can be called
   **Wake on Wireless LAN**.

To check it, run `powercfg /devicequery wake_armed`. It lists every device that may wake the computer.
If your adapter isn't there, no app can wake this host.

### macOS

In **System Settings** → **Energy**, turn on **Wake for network access**. On a Mac laptop it is under
**Battery** → **Options**. In Terminal, `sudo pmset -a womp 1` does the same, and `pmset -g` shows
`womp 1` while it is on.
