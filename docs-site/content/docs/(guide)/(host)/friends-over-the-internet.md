---
title: Friends over the internet
description: Send a friend an invite link, approve their device and play together, with no router setup and no VPN.
---

Send a friend a link, approve their device, and they stream from your host. Nobody opens a port,
installs a VPN or types an address, and your friend reaches nothing else on your network. For your
own devices away from home, use [a VPN](/docs/security#keep-it-on-a-trusted-network) instead.

## Invite a friend

1. In the [web console](/docs/web-console), click **Invite a friend** on **Home** or in
   **Devices**. The host's [status icon](/docs/install#good-to-know), or its menu bar item on a Mac,
   has the same entry.
2. The first time, the console asks **How should invites connect?** Pick **Use Punktfunk's invite
   server**, or **Set up your own server** and enter the address of
   [the one you run](/docs/run-an-invite-server). Then click **Next**. Your host contacts no
   invite server until you have picked one.
3. The dialog shows what the invite gives: **Controller only**, **Sees your screen** and
   **24 hours**. Click **Change** to pick another [access level](/docs/access-levels#the-three-presets),
   another end for the access, **A screen of their own**
   ([what each one shows](#what-your-friend-sees)), or **1 hour** or **7 days**.
4. Enter your console password and click **Create invite**.
5. Click **Copy link** and send the link to your friend in any chat. Under the link, the dialog
   says what your friend would see right now.
6. When your friend opens the link, their device asks to join, and its request appears in the
   dialog with a code. With the dialog closed, the request opens on whatever page of the console
   you are on. **Later** puts it away: it waits in **Devices** under **Open invites**. The host's
   status icon, or its menu bar item on a Mac, also shows a notification that opens **Devices**. On
   Linux and macOS it names the device and its code.
7. Compare the code with the one your friend sends you. If the two match, click **Approve**. If they
   differ, or you don't expect the device, click **Deny**: it can't ask again through this invite.

The stream then starts on your friend's device, and the dialog says that the device is connected
and what it sees. On a host with several profiles, your friend is asked
who is playing, like on any paired device, and can open every profile that isn't locked:
[Lock a profile](/docs/profiles#lock-a-profile).

On a host with [seats](/docs/profiles#what-a-seat-can-do), the profile your friend picks decides
where they play. Your own profile is your desktop. Any other profile is its seat, and your friend
sees that seat's screen: with **My screen** they share it with whoever plays there, and with
**A screen of their own** a seat in use tells them it is busy.

The stream never passes through the [invite server](/docs/how-it-works#a-friend-outside-your-network):
[what the server learns](/docs/security#what-the-invite-server-learns).

### Which link you send

With Punktfunk's invite server, **Copy link** copies a web link, because chat apps only make `https`
links clickable. With your own server it copies a link that opens the app; the **Web link** below it
is for a friend without the app. It opens a page on the Punktfunk website, which never receives the
invite itself.

## What your friend sees

With **My screen**, it depends on what the host shows when your friend connects:

| The host | Your friend sees |
|---|---|
| Streams to a device already | The same stream, shared as [Play together](/docs/play-together#what-everyone-gets) describes |
| Streams to nobody, and its desktop has a monitor on | Your main monitor, or another one while the main one is off |
| Streams to nobody, and every monitor is off | An empty screen, which the next friend shares |

- **Playing at the host itself?** Your friend sees everything on your monitor, notifications
  included. More friends can join, and they all see the same monitor. To show another monitor, open
  **Displays** and click **Stream this monitor** on its row before they connect
  ([Stream a real monitor](/docs/stream-a-monitor)).
- **Your friend sees only an empty desktop?** Start your own stream, or turn a monitor on. Then your
  friend disconnects and connects again.
- **Your stream is in HDR?** Your friend needs HDR on in their app to join it, unless you stream one
  of the host's monitors.
- **On a gamescope or Game Mode host**, a stream that was already running when you made the invite
  can't be joined: connect your own device again, then your friend can join. With seats on, that
  goes for a stream that was running when your friend was first let in.

**My screen** is saved in the device's **Display settings…** when you first let it in, and holds for
later visits until you change it there. A device that already has display settings keeps them.

With **A screen of their own**, the host's [display settings](/docs/virtual-displays) decide, as for
any device. Under the **Default** preset that can turn your monitors off. The invite's row shows which
one you chose: **Sees your screen** or **Gets a separate screen**.

## What your friend does

1. They open the link. On an iPhone, iPad, Mac or Android device that has the app, a web link
   opens it directly. Anywhere else it shows a page: **Open in Punktfunk** starts the app, and
   **Install Punktfunk** is for a friend without it. After installing, they open the link again.
2. The app names your host, and the invite server that learns their device's internet address. They
   choose **Join**.
3. The app shows a code, with **Copy code** or **Share code** under it. They send it to you. The
   app waits ten minutes for your answer.
4. You approve, and the stream starts by itself. A device that doesn't connect within ten minutes
   asks again.

Invites work in the Windows, Linux, Mac, iPhone, iPad and Android apps, version 1.0.0 or newer. The
friend's side in detail: [Join a friend's host](/docs/pairing#join-a-friends-host).

## While the invite is open

- **More friends, one link.** Any number of devices can join through it, and you approve each one.
- **Coming back.** The app saves your host. Your friend selects its card to join again, without a
  new approval while their access lasts.
- **When the time is up.** Nobody new can join. A friend who is playing keeps playing, and gets
  back in if the connection drops.
- **Ending it early.** **Close** on the invite's row stops the link at once. Friends who are
  playing stay connected and can't rejoin. To end a session too, use **End stream** on **Home**.
- **Next time.** Send a new invite. A device whose access outlasts the old one joins without asking.

## When an invite doesn't work

| What stands in the way | What to do |
|---|---|
| Your friend's app says **Couldn't connect directly from this network** | They try another network, such as Wi-Fi instead of mobile data. The direct path uses IPv4 and works through ordinary home routers. Some mobile carriers, hotels and campuses block it, and Punktfunk has no relay to go around them. If no other network is at hand, use [another way](#other-ways-in). |
| Your friend has a TV, a console, a Vision Pro or only a browser | Invites don't work there yet. Use [another way](#other-ways-in). |
| Your host runs with `--open` | Turn pairing [back on](/docs/security#pairing-policy-open-hosts-and-trust-on-first-use). An open host makes no invites. |
| The invite's row says **Couldn't reach the invite server** or **Couldn't reach your invite server** | Check the host's internet connection, or the address of your own server in **Host** → **Network**. |

## Other ways in

| Your friend streams from | Use |
|---|---|
| A phone, tablet, Apple TV or computer | [Tailscale](#tailscale): they install Tailscale |
| A browser, with nothing to install | [The browser client](/docs/browser-client#from-outside-your-network) at a domain you own |
| Anything, and you run your own router | [Port forwarding](#port-forwarding): not recommended, it exposes the host to the internet |

Tailscale and port forwarding open one port, UDP `9777`. With
[seats](/docs/profiles#what-a-seat-can-do) on, also open each seat's port: UDP `9779`–`9782`, and
`9787`–`9790` with more than four seats.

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

Pair a friend on Tailscale with a PIN that you read out over voice chat. Their device reaches the
host like a device on your network, so its row under **Waiting for approval** offers only
**Approve**.

1. In the console, open **Devices** and click **Pair a device**. Pick **Controller only** and
   **Until they disconnect**, so nothing is left to clean up after the evening
   ([Temporary access](/docs/access-levels#temporary-access)), then click **Show PIN**.
2. The friend picks your host and types the PIN instead of requesting access
   ([Pair with a PIN](/docs/pairing#pair-with-a-pin)).

**Expire now** or **Unpair** ends a running session at once.

## Port forwarding

Prefer an [invite](#invite-a-friend) or [Tailscale](#tailscale). A forwarded port stays open to the
whole internet, all the time.

Forward UDP `9777` to the host, and the seats' ports above with seats on. **Never forward `47990`, `47992`
or `9778`**: the management API, the web console and browser streaming.

Over the internet, a PIN from **Pair a device** doesn't work. The host only takes a PIN made for one
device, and it has to see that device first. Do this together, over voice chat:

1. You copy the **Deep link** from **Host**, put your public address in place of the local one, and
   send it. A bare address isn't enough: without `fp`, a device can't request access.

   ```
   punktfunk://connect/203.0.113.5?fp=<64 hex>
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

Strangers will try the open port too. An unpaired device gets nothing. If pairing keeps failing, a
stranger is usually using up the same attempt limit: wait a moment and try again.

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
