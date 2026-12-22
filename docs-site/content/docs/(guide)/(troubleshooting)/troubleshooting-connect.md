---
title: Connection & discovery
description: Fixes for a client that can't find or reach the host — other streaming hosts, discovery, wake, pairing and plugin pages.
---

Fixes for a client that can't find or reach the host. For a Windows host on a network marked
**Public**, see [No client can reach a Windows host](/docs/troubleshooting#windows-firewall).

## Finding the host

### Another streaming host (Sunshine, Apollo, …) is installed

Sunshine and its forks (Apollo, Vibeshine, …) use the same ports as Punktfunk. Even with GameStream
off, both want TCP 47990. You see `address already in use` in the host log, pairing fails, or the
wrong host answers.

Run `punktfunk-host detect-conflicts`, or read **Competing streaming server** on the console's
**Troubleshooting** page. Then uninstall the other host, or keep both by moving Punktfunk's port:
[Switching from Sunshine](/docs/switching-from-sunshine).

### The host isn't found on the network

Clients find the host with mDNS on the local network, and anything that blocks mDNS hides the
host. Check these:

- The host is running: `systemctl --user status punktfunk-host` on Linux,
  `punktfunk-host service status` from an elevated PowerShell on Windows, and the Punktfunk Host
  item in the menu bar on a Mac.
- The apps are allowed to use the local network. Under **Privacy & Security** → **Local Network**
  in the system settings, **Punktfunk Host** is on for a Mac host and **Punktfunk** for an iPhone,
  iPad or Mac client. On Android, tap **Allow…** under **Local network access is off** at the top
  of the host list.
- Both devices are on the same subnet. mDNS doesn't cross routers or most VPNs, so add the host by
  its IP address instead.
- The host's firewall lets discovery in: [Ports → Enable the profiles](/docs/ports#enable-the-profiles).
- **Local discovery** is on under **Host** → **Network** (an advanced setting).

### The host is asleep and won't wake

A client can wake only a host it has seen awake before, and only if the host's network card is set
to wake the machine. A Linux host logs `Wake-on-LAN is NOT armed` (`Wake-on-WLAN` on Wi-Fi) with the
command that fixes its card. A Mac host logs `Wake for network access is OFF`. How to set up each
host: [Wake-on-LAN → Arming the machine](/docs/wake-on-lan#arming-the-machine).

### Pairing is rejected / the client can't connect

The host lets in only paired devices. Approve the device in the web console, or pair it with a
PIN: [Pairing](/docs/pairing). A host that lost its identity, because its config was deleted or its
OS reinstalled, needs every device paired again.

Over a VPN other than Tailscale or NetBird, the host can treat the device as one on the internet.
Its row under **Waiting for approval** then has no **Approve**, and a PIN from **Pair a device**
fails with "Over the internet, this host only takes a PIN made for this device." Request access from
the device, then click **Pair with PIN** on its row
([the steps](/docs/friends-over-the-internet#port-forwarding)). That PIN's access starts at **Controller only**, **Until they disconnect**, so raise it
before you pair if the device is yours.

## After connecting

### A plugin's interface doesn't load

Plugin pages come from their own port, TCP 47993, next to the console's 47992.

- **Trust this plugin's port once**: your browser hasn't accepted the host's certificate for that
  port. Press **Open in a new tab**, accept the warning, and come back.
- **The panel stays empty**: a firewall rule saved before the host used 47993 blocks it. Refresh the
  rule:

  ```sh
  sudo ufw app update punktfunk-web && sudo ufw reload    # ufw
  sudo firewall-cmd --reload                               # firewalld
  ```

  On Windows, run the setup again; it adds both console rules.
- **Plugin interfaces are unavailable**: the console couldn't open that port. Set a free port with
  `PUNKTFUNK_UI_PLUGIN_PORT` in `host.env` and restart the console.
