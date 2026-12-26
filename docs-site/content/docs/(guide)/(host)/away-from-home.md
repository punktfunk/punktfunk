---
title: Play away from home
description: Reach your own host from a hotel, a friend's house or mobile data, over Tailscale or another VPN.
---

Play on your own PC from anywhere. A VPN joins your device and your PC into one private network over
the internet, and streaming then works much as it does at home. You don't change anything on your
router, and you shouldn't: a forwarded port is open to the whole internet. To let a friend in, send
them [an invite](/docs/friends-over-the-internet) instead.

The steps use [Tailscale](https://tailscale.com), a VPN that sets itself up once you sign in.
[Other VPNs](#another-vpn) work too.

## Set it up before you leave

1. [Pair the device](/docs/pairing) with your host at home, as usual.
2. Install Tailscale on the host computer and on the device, and sign in to the same Tailscale
   account on both. LG and Samsung TVs can't run Tailscale.
3. Find the host's Tailscale address. The Tailscale app shows it beside the computer's name, and it
   starts with `100.`. In a terminal on the host, `tailscale ip -4` prints it.
4. In the Punktfunk app, choose **Add host** and enter that address under **Address**. Leave
   **Port** at 9777. The app recognizes your host, needs no PIN, and tells you with the host's name:
   **This address belongs to Gaming PC and was added to it.** You still have one card for the host.
5. Try it while you're still at home. Turn Wi-Fi off on a phone, or connect another device to the
   phone's hotspot. Check that Tailscale is connected, then start a stream.
6. Turn off automatic sleep on the host computer. The app can't wake it from outside your home.

After that you open the host's card as always. The app uses the home address at home and the
Tailscale address everywhere else
([A host with more than one address](/docs/clients#a-host-with-more-than-one-address)).

## What is different away from home

- **The computer has to be on and awake.** The signal that wakes a sleeping host doesn't travel
  through Tailscale. Another device at home can
  [send it for you](/docs/wake-on-lan#wake-it-from-outside-your-home).
- **After a restart, the host may wait for a login.** A Windows host comes back by itself. A Linux or
  Mac host waits until someone logs in. On Linux you can
  [start it without a login](/docs/running-as-a-service).
- **Your home's upload speed limits the picture.** Leave **Bitrate** on **Automatic**, and the
  stream adapts to it. If you set a fixed bitrate or PyroWave for home, make a
  [preset](/docs/presets-and-links) without them and use that one while you travel.
- **Hosts don't appear by themselves.** They announce themselves on the home network only. That is
  why you type the address once.
- **The web console has the same address.** Open `https://100.x.y.z:47992`, with the host's Tailscale
  address in place of `100.x.y.z`.

## Pair a new device while you're away

1. Install Tailscale on the device and sign in to your account.
2. In a browser, open the [web console](/docs/web-console) at the host's Tailscale address, as above.
3. Open **Devices**, click **Pair a device**, enter your console password and click **Show PIN**.
4. In the Punktfunk app, choose **Add host** and enter the host's Tailscale address. Then open the
   host and type the PIN. **Request access** isn't offered for a host you add by its address.

## Another VPN

WireGuard, NetBird and the VPN built into many routers work the same way. In step 4, enter the
address the host has in that VPN. If the VPN puts your device straight into your home network, as a
router's own VPN usually does, the host keeps its home address and you can skip step 4.

The host looks at the device's address to tell whether it's on a network you trust:

| The device's address in the VPN | The host treats the device |
|---|---|
| Starts with `10.` or `192.168.`, or is between `172.16.` and `172.31.` | Like one at home |
| Is between `100.64.` and `100.127.`, over Tailscale or NetBird | Like one at home |
| Any other | Like one from the internet |

A device that counts as one from the internet still streams once it's paired, so pair it at home.
It can't open the web console, and pairing it from outside takes
[extra steps](/docs/friends-over-the-internet#port-forwarding). Choose **Full control** for your own
device there, because such a device starts at **Controller only**.

## In a browser

On a computer where you can't install the app, use the browser client:
[over Tailscale](/docs/browser-client#from-outside-your-network), or at a web address of your own.

## The app can't reach the host

The app tells you to check that this device is **not on a VPN or guest Wi-Fi**. That advice is for
home, where some VPNs hide the host from your device. Away from home, the VPN has to be on. Check
that:

- the VPN is connected on the host computer and on the device
- the host computer is on and awake, and Punktfunk is running on it
- on a Windows host, the VPN's network isn't marked **Public**, because the firewall blocks devices
  there ([change it](/docs/troubleshooting#windows-firewall))
- **Auto-wake on connect** is off in the app's settings, if the app shows the host as offline while
  it's on
