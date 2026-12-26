---
title: Finding the host and pairing
description: Fixes for a host that isn't in the list, an app that can't connect or pair, and a web console or plugin page that doesn't answer.
---

Fixes for an app that can't find the host, can't connect or isn't let in. If it connects but shows no
picture, see [Picture and stutter](/docs/troubleshooting-stream).

## Finding the host

### My host isn't in the list [#the-host-isnt-found-on-the-network]

The app lists the hosts on your own network by itself. If yours is missing, you can usually
[add it by its address](/docs/pairing#add-a-host-by-its-address) and play. To get it into the list,
check in this order:

1. **The host is running.** On Windows, look for its status icon beside the clock. On a Mac, look for
   Punktfunk Host in the menu bar. On Linux, run `systemctl --user status punktfunk-host`.
2. **Both devices are on the same network.** Turn off a VPN on the device, and leave a guest Wi-Fi or
   mobile data. The list doesn't reach through a router or most VPNs.
3. **The app may use your local network.**
   - iPhone, iPad and Mac: in the system settings under **Privacy & Security** → **Local Network**,
     turn on **Punktfunk**. On a Mac host, turn on **Punktfunk Host** in the same place.
   - Android: tap **Allow…** under **Local network access is off** at the top of the host list.
4. **The host's firewall lets devices in.** On Windows, a network marked **Public** blocks them:
   [No device can reach a Windows host](/docs/troubleshooting#windows-firewall). On Linux, see
   [Ports & firewall](/docs/ports#enable-the-profiles).
5. **Local discovery** is on. You find it in the web console under **Host** → **Network**, with **Show
   advanced** on.

### The host is asleep and won't wake

The app can wake a host only after it has once seen that host awake. The network card must be set to
wake the computer too. A host that can't be woken says so in its log:

| The log says | Host |
|---|---|
| `Wake-on-LAN is NOT armed` or `Wake-on-WLAN is NOT armed`, with the command that fixes it | Linux |
| `Wake for network access is OFF` | Mac |

[Wake-on-LAN](/docs/wake-on-lan#arming-the-machine) has the steps for every host.

## Connecting and pairing

### The app can't connect, or pairing fails [#pairing-is-rejected--the-client-cant-connect]

Find the message:

| The app says | What to do |
|---|---|
| The host didn't answer, or: Connection timed out | The host is off or asleep, or a firewall blocks it. Go through [My host isn't in the list](#the-host-isnt-found-on-the-network) |
| Couldn't reach the host. | The same. Check also that the device isn't on a guest Wi-Fi, or on a VPN that doesn't lead to the host |
| Couldn't connect. Check the host's address and port. | The same. If you typed the address yourself, compare it with **Host address** on the console's **Host** page |
| Couldn't reach … — it may be asleep, or not paired yet. | Wake the host. If the device was never paired, [pair it](/docs/pairing) |
| This host only accepts paired devices. | [Pair the device](/docs/pairing) |
| Nobody approved the request in time. | Click **Approve** on **Devices** in the web console, then request access again |
| Pairing hasn't started on the host. | In the web console, open **Devices** → **Pair a device** and choose **Show PIN** |
| The PIN on the host is for a different device. | On **Devices** → **Pair a device**, choose **Pair any device instead** |
| Too many pairing attempts. | Wait a few seconds, then try again |
| Your access to this host has expired. | Connect once more, then approve the device again on **Devices** |
| The host is busy with another stream. | End that stream on **Home**, or [let a second device connect](/docs/virtual-displays#a-second-device-connects) |
| This device isn't allowed to start games on this host. | On **Devices** → **Edit access** → **Advanced**, turn on **Launch games** |
| This host runs an older version of Punktfunk. | [Update the host](/docs/updating) |
| This app and the host run versions of Punktfunk that don't work together. | Update both: [the host](/docs/updating) and [the app](/docs/update-client) |
| This host no longer accepts this version of the app. | [Update the app](/docs/update-client). If it then asks you to pair again, [use a PIN](/docs/pairing#move-a-device-to-the-new-key) |
| This device and the host no longer recognize each other. | [Pair again with a PIN](/docs/pairing#move-a-device-to-the-new-key) |
| The host accepted the connection but couldn't start the stream. | [Picture and stutter](/docs/troubleshooting-stream#the-host-accepted-the-connection-but-couldnt-start-the-stream) |

### A different host answered, or the host's identity changed

The wording depends on the app:

| App | It says |
|---|---|
| Android | A different host answered |
| Linux, Windows, controller interface | The host's identity changed. Pair again with a PIN. |
| iPhone, iPad, Mac, Apple TV | Couldn't reach … — it may be asleep, or its identity changed since you paired. |
| Browser | Something is answering at …, but it can't prove it is the host this browser paired with. |

The app remembers each host it is paired with. After you reinstall the host or delete its settings,
the app no longer recognizes it.

**If you did that,** pair again with a PIN: in the web console, open **Devices** → **Pair a device**
and choose **Show PIN**. In a browser, choose **Remove and pair again** first. You can't request access
without a PIN here.

**If the PC has two operating systems,** each one is a host of its own. Pair with each once. The app
keeps both, even though they have the same address.

**If you changed nothing on the host, don't pair.** Something else is answering at that address.

To reinstall without pairing every device again, [move the host's files](/docs/move-a-host).

### A request has no Approve button

The request came from outside your home network, or through a website your host doesn't know. It offers
**Pair with PIN** instead. The row says which:
[Requests without an Approve button](/docs/pairing#requests-without-an-approve-button).

From outside, a PIN from **Pair a device** fails: **Over the internet, this host only takes a PIN made
for this device.** Make one for the device:

1. Click **Pair with PIN** on the device's row under **Waiting for approval**.
2. If the device is yours, raise its access first. It starts at **Controller only** and **Until they
   disconnect**.
3. Type the PIN on the device.

Some VPNs count as outside:

| The VPN gives your device | It counts as |
|---|---|
| An address from Tailscale or NetBird | Home network |
| A private address: 10.x.x.x, 172.16.x.x to 172.31.x.x, or 192.168.x.x. WireGuard usually does. | Home network |
| An address from 100.64.x.x to 100.127.x.x from another VPN, or a public address | Internet |

### Another streaming host (Sunshine, Apollo, …) is installed

Sunshine and the programs based on it (Apollo, Vibeshine, …) use the same ports as Punktfunk. Pairing
then fails, the wrong host answers, or the host's log says `address already in use`. This also happens
with Punktfunk's Moonlight support off, because both programs want port 47990.

In the web console, the health check **Competing streaming server** names the other program. So does
the command `punktfunk-host detect-conflicts`. Uninstall the other program, or keep both and move
Punktfunk to another port: [Switching from Sunshine](/docs/switching-from-sunshine).

## The web console

### The console can't reach the host, or has no management token

| The console says | What to do |
|---|---|
| Couldn't reach the host. Check that it's running. | Start the host: [Keep the host running](/docs/running-as-a-service) |
| The console has no management token for the host. | Start the host first, then restart the console |
| The host didn't accept the console's management token. | Restart the console |

The console proves to the host who it is with a token, a secret that the host writes to a file. The
console reads the file once, when it starts. You don't have to set `PUNKTFUNK_MGMT_TOKEN` yourself,
although the message says so. To restart the console:

- **Linux:** `systemctl --user restart punktfunk-web`
- **Windows:** `punktfunk-host service restart` in PowerShell, opened with **Run as administrator**
- **Mac:** **Restart Punktfunk Host** in the menu bar item

If the console doesn't open at all, see [The web console](/docs/web-console#the-console-doesnt-open).

### A plugin's interface doesn't load

A plugin's own page comes from port 47993, next to the console's 47992.

- **The console says "Trust this plugin's port once":** your browser doesn't know the host's
  certificate on that port yet. Choose **Open in a new tab**, accept the warning and come back.
- **The panel stays empty:** the host's firewall blocks port 47993. Load its rules again:

  ```sh
  sudo ufw app update punktfunk-web && sudo ufw reload    # ufw
  sudo firewall-cmd --reload                               # firewalld
  ```

  On Windows, run the setup again. It adds the rules for both ports.
- **The console says "Plugin interfaces are unavailable":** another program uses the port. Set a free
  one with `PUNKTFUNK_UI_PLUGIN_PORT` in [`host.env`](/docs/configuration) and restart the console.
