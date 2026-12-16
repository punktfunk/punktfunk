---
title: Wake-on-LAN
description: Wake a sleeping host from a Punktfunk client — what has to happen first, the punktfunk wake command, and how to set up the host machine to wake.
---

Punktfunk clients wake a sleeping host by sending it a Wake-on-LAN magic packet. The clients do
this out of the box. The host machine has to be set up to wake, and that is where Wake-on-LAN
usually fails: see [Arming the machine](#arming-the-machine). To put the host to sleep, see
[Host power](/docs/host-power).

## Before you rely on it

- **The client has to see the host awake once.** It learns the host's network card address (MAC)
  from the host's announcement on the local network and keeps it. Open the client on the same
  network while the host is on, or run `punktfunk discover`. The Apple, Android, Linux and
  Windows apps also take a MAC that you type into the **Wake-on-LAN MAC** field.
- **The client and the host share a network.** Magic packets don't cross subnets, a VPN or a mesh
  network.
- **Wired Ethernet is the sure thing.** Wi-Fi works only when the adapter supports Wake on
  Wireless LAN (WoWLAN).

## Waking from a client

**Auto-wake on connect** is on by default ([Client settings](/docs/client-settings#behavior)).
When you open a saved host that doesn't answer, the client:

1. Sends a magic packet and dials anyway, because a host reached over a VPN never announces
   itself.
2. If the dial fails, shows **Waking ⟨host⟩…**, sends the packet again every 6 seconds and checks
   for the host every second.
3. Connects as soon as the host answers. After 90 seconds it says **⟨host⟩ didn't wake** and
   offers **Retry**.

Turn auto-wake off for hosts behind a VPN, which look asleep when they aren't.

You can also wake a host by hand while it is offline and its MAC is known:

| Client | How | **Wake-on-LAN MAC** field |
|---|---|---|
| Linux, Windows | **Wake host** in the host's menu sends the packet | On the host's page |
| Apple apps | **Wake host** in the host's menu sends it and waits on the waking screen | On the host's page |
| Android, Android TV | **Wake host** in the host's menu sends it and waits on the waking screen | Under **Edit…** |
| Controller interface | **Wake** under the host's card, or **Wake host** in its menu. On an asleep host's card the hint bar reads **Wake and connect** | Not offered |
| Browser | Clicking the sleeping host's card, or **Wake host** in its menu, in a browser paired with that host ([Browser client](/docs/browser-client#links-wake-and-power)) | — |

- The Apple apps add a **Wake Host** action to Shortcuts. On iPhone and iPad you can also tell
  Siri *"Wake ⟨host⟩ with Punktfunk"*.
- Android 17 and later asks for the local-network permission before the app can reach anything on
  your network, wake packets included.
- The [Steam Deck plugin](/docs/steam-deck) wakes through the client and follows its auto-wake
  setting.

### From the command line

With the [`punktfunk` command](/docs/clients#scripting-the-punktfunk-cli):

```bash
punktfunk wake <host-ref> [--wait]
```

`<host-ref>` is a saved host's id, name or address. Without `--wait`, the command sends the packet
and returns. With `--wait`, it sends the packet again every 6 seconds and returns when the host
answers, or after 90 seconds.

| Exit code | Meaning |
|---|---|
| `0` | Packet sent; with `--wait`, the host is up |
| `2` | With `--wait`, the host didn't answer within 90 seconds |
| `5` | No saved host matches, the name is ambiguous, or no MAC is known yet |
| `6` | That address isn't a saved host: pair it first |

`punktfunk launch` wakes the host by itself when auto-wake is on.

## Arming the machine

Punktfunk never changes these settings. On a PC, two things have to be on:

1. **BIOS/UEFI:** **Wake on LAN**, **Wake on PCIe**, or your vendor's name for it.
2. **The network card:** armed to wake on a magic packet, as shown below for Linux and Windows.

On a Mac, turn on **Wake for network access**: see [macOS](#macos).

### Check the host log first

A Linux host checks the network card it announces on, and a Mac host checks **Wake for network
access**. Each logs one line every time it starts announcing:

```text
Wake-on-LAN armed (magic packet) on host NIC
Wake-on-LAN is NOT armed on this host's NIC — clients cannot wake it from sleep.
Wake-on-WLAN armed (magic packet) on host Wi-Fi NIC
Wake-on-WLAN is NOT armed on this host's Wi-Fi NIC — clients cannot wake it from sleep.
Wake for network access is on (pmset womp 1)
Wake for network access is OFF on this Mac — clients can't wake it from sleep.
```

A warning goes on to name the fix. No line means the host couldn't tell (on Linux, `ethtool` or
`iw` is missing or the driver didn't answer) or local discovery is off. Read the log in the
console under **Diagnostics** → **Troubleshooting**, or on Linux with
`journalctl --user -u punktfunk-host`. Windows hosts don't run this check.

### Linux (wired)

`ethtool` shows the card's state: `Wake-on: g` means armed for a magic packet, `d` means off. The
second command arms it:

```bash
ethtool enp5s0
sudo ethtool -s enp5s0 wol g
```

On many systems that resets at reboot. Check again after the next boot, and make it permanent in
your distribution's network configuration.

### Linux (Wi-Fi)

`ethtool` reports `Wake-on: d` for most Wi-Fi cards whatever their state. Ask `iw` instead, using
the phy behind the interface (`cat /sys/class/net/wlan0/phy80211/name`, usually `phy0`):

```bash
iw phy phy0 wowlan show
sudo iw phy phy0 wowlan enable magic-packet
```

An armed card shows `* wake up on magic packet`. NetworkManager resets this on every connection,
so on a NetworkManager system set it on the connection instead:

```bash
sudo nmcli connection modify <connection> 802-11-wireless.wake-on-wlan magic
```

`command failed: Operation not supported` means the driver has no WoWLAN, and that adapter can't
wake over Wi-Fi.

If a wired host wakes but a Wi-Fi host never does, turn off your access point's broadcast
filtering ("multicast enhancement", IGMP snooping). Some laptops also cut the Wi-Fi card's power
in deep sleep, and no setting fixes that.

### Windows

In **Device Manager** → **Network adapters**, open the adapter's properties. On **Power
Management**, allow the device to wake the computer. On **Advanced**, enable **Wake on Magic
Packet** (sometimes **Wake on Wireless LAN**) if it's listed. `powercfg /devicequery wake_armed`
lists every device allowed to wake the machine: if the adapter isn't there, nothing on the network
can wake this host.

### macOS

In **System Settings** → **Energy**, turn on **Wake for network access**. On a Mac laptop it is
under **Battery** → **Options**. In Terminal, `sudo pmset -a womp 1` does the same, and
`pmset -g` shows `womp 1` while it is on.
