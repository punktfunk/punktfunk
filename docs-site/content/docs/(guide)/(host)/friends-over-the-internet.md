---
title: Friends over the internet
description: Let a friend stream from your host without joining your home network — Porthole for PC friends, Tailscale sharing for everyone else.
---

Let a friend outside your home stream from your host, and reach nothing else on your network.
[Pairing](/docs/pairing) and [access levels](/docs/access-levels) already decide what their device
may do; this page only gets them to the host. To share your screen with them once they're in, see
[Play together](/docs/play-together). Your own devices don't need any of this: put them and the
host on [a VPN](/docs/security#keep-it-on-a-trusted-network).

## Pick a path

| Your friend streams from | Use |
|---|---|
| A PC, Mac or Steam Deck with Steam | [Porthole](#porthole): nothing to set up on your router |
| A phone, tablet or Apple TV, or a computer without Steam | [Tailscale machine sharing](#tailscale): they install Tailscale |
| Anything, and you run your own router | [Port forwarding](#port-forwarding): not recommended, the only path that exposes the host to the internet |
| A browser, with nothing to install | [The browser client](/docs/browser-client#from-outside-your-network) at a domain you own |

The paths on this page open one port: UDP `9777` carries the stream, video and audio included. With
[seats](/docs/profiles#what-a-seat-can-do) on, also open UDP `9779`–`9782`, and `9787`–`9790`
with more than four seats. When the host puts your friend on a seat, it sends them to that seat's
port.

## Porthole

[Porthole](https://porthole.sestudio.org/) is a free Steam app that shares the ports you pick with
Steam friends, behind any router.

1. You both install Porthole from Steam.
2. You create a lobby and share UDP `9777`, without remapping. Add TCP `47990` if the
   friend should browse your game library.
3. The friend joins with your share code or from the friends list, accepts the ports, and adds
   `127.0.0.1:9777` as a host in their Punktfunk client.
4. [Admit them as a guest](#admit-them-as-a-guest).

## Tailscale

Tailscale shares one machine with someone outside your tailnet. The default access rule still lets
them reach every port on it, so step 2 matters.

1. In the [admin console](https://login.tailscale.com/admin/machines), open the host's **⋯**
   menu → **Share** and send the invite. Any free Tailscale account can accept it. The friend
   installs Tailscale on the device they stream from. LG and Samsung TVs can't run it.
2. In [access controls](https://login.tailscale.com/admin/acls), replace the default `"src": ["*"]`
   rule (it includes shared users) with one rule for members and one for shared users, using the
   host's Tailscale IP:

   ```jsonc
   "acls": [
     { "action": "accept", "src": ["autogroup:member"], "dst": ["*:*"] },
     { "action": "accept", "src": ["autogroup:shared"], "dst": ["100.x.y.z:9777"] }
   ]
   ```

   Add `47990` only if the friend should browse your game library.
3. The friend adds `100.x.y.z:9777` as a host, or opens a
   [link](/docs/presets-and-links#punktfunk-links) you send: `punktfunk://connect/100.x.y.z:9777`.
4. [Admit them as a guest](#admit-them-as-a-guest).

## Admit them as a guest

Pair the friend with a PIN that you read out over voice chat. Through Porthole or Tailscale, their
device reaches the host like a device on your network, so its row under **Waiting for approval**
offers only **Approve**.

1. In the console, open **Devices** and click **Pair a device**. Pick **Controller only** and
   **Until they disconnect**, so nothing is left to clean up after the evening
   ([Temporary access](/docs/access-levels#temporary-access)), then click **Show PIN**.
2. The friend picks your host and types the PIN instead of requesting access
   ([Pair with a PIN](/docs/pairing#pair-with-a-pin)).

**Expire now** or **Unpair** ends a running session at once.

## Port forwarding

Prefer [Porthole](#porthole) or [Tailscale](#tailscale): both keep the host unreachable from the
internet, and this doesn't.

Forward UDP `9777` to the host, and the seats' ports above with seats on. **Never forward `47990`, `47992`
or `9778`**: the management API, the web console and browser streaming.

Over the internet, a PIN from **Pair a device** doesn't work. The host only takes a PIN made for one
device, and it has to see that device first. Do this together, over voice chat:

1. You copy the **Deep link** from **Host**, put your public address in place of the local one, and
   send it. A bare address isn't enough: without `fp`, a device can't request access.

   ```
   punktfunk://connect/<id>?host=203.0.113.5&fp=<64 hex>
   ```

2. Your friend opens the link on the device they stream from and picks **Request access**. The app
   then asks for a PIN.
3. You open **Devices**. Their device is under **Waiting for approval**, marked **From the
   internet**. Click **Pair with PIN** on that row and read the PIN out. There is no **Approve**,
   because the device chose the name it shows.
4. Your friend types the PIN before it runs out. Their access starts at **Controller only**, **Until
   they disconnect**.

The row goes away after ten minutes. If it's gone, or the app closed, your friend opens the link
and requests access again.

Once the port is open, strangers will try to connect too. An unpaired device gets nothing. If
pairing keeps failing, a stranger is usually using up the same attempt limit. Wait a moment and try
again.

## Voice chat while they play

With Discord running on a Linux or Windows host, friends who stream in hear their own voices a beat
late, because the stream captures Discord's playback. In **Host** → **Audio**:

- **Where audio plays**: **Device and host**, so you hear the game too.
- **Voice chat**: **On the host**. Discord, Vesktop, WebCord, ArmCord, Legcord, TeamSpeak and
  Mumble then play on your speakers and stay out of the stream.
- **Voice chat apps**: add your browser (`firefox`) if you use Discord in a browser tab.

On Windows this needs Steam installed. To keep one friend from hearing the game at all, mute their
session on the **Home** page.

## What not to use

ZeroTier, Hamachi and Radmin VPN work, but expose every port on the host to the friend.
playit.gg, ngrok and Cloudflare Tunnel can't carry a video stream.
