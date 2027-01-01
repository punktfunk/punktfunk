---
title: Friends over the internet
description: Send a friend an invite link, approve their device and play together, with no router setup and no VPN.
---

Send a friend a link, approve their device, and they play on your host. Nobody opens a port,
installs a VPN or types an address, and your friend reaches nothing else on your network. For your
own devices, see [Play away from home](/docs/away-from-home).

## Invite a friend

1. Open the [web console](/docs/web-console) and click **Invite a friend** on **Home**.
2. The first time, the console asks **How should invites connect?** Pick **Use Punktfunk's invite
   server** and click **Next**. The server only helps the two computers find each other. The stream
   never passes through it.
3. Enter your console password and click **Create invite**. Your friend will be able to use a
   controller and see your screen, and the link works for 24 hours.
   [Change what they get](#change-what-the-invite-gives)
4. Click **Copy link** and send the link to your friend in any chat.
5. When your friend opens the link, their app shows a code, and they send it to you. The console
   opens a request that shows a code too.
6. Compare the two codes. If they match, click **Approve**, and the stream starts on your friend's
   device. If they differ, or you don't expect the device, click **Deny**. That device can't ask
   again through this invite.

If you click **Later**, the request waits in **Devices** under **Open invites**. Your host's
[status icon](/docs/install#good-to-know) (the menu bar item on a Mac) also tells you when somebody
asks to join, and its menu has **Invite a friend**.

## What your friend does

1. They open the link. On an iPhone, iPad, Mac or Android device with the app, it opens the app.
   Anywhere else it opens a page: **Open in Punktfunk** starts the app, and **Install Punktfunk** is
   for a friend without it. After installing, they open the link again. They can also paste the
   link into the app, as the address under **Add host**.
2. They choose **Join**. The app names your host first, and says that the invite server learns their
   device's internet address.
3. They send you the code the app shows, with **Copy code** or **Share code**.
4. Once you approve, the stream starts by itself. If you don't answer within ten minutes, they open
   the link again.

Your friend needs the Windows, Linux, Mac, iPhone, iPad or Android app, version 1.0.0 or newer. You
can send them [Join a friend's host](/docs/pairing#join-a-friends-host), which explains their side.

## What your friend sees

An invite shares **your screen** unless you [change it](#change-what-the-invite-gives). What that is
depends on the moment your friend connects, and the dialog tells you under the link:

| When your friend connects | They see |
|---|---|
| You are streaming to a device | The same stream, shared as [Play together](/docs/play-together#what-everyone-gets) describes |
| Nobody is streaming, and a monitor on the host is on | Your main monitor, or another one if the main one is off |
| Nobody is streaming, and every monitor is off | An empty screen, which the next friend shares |

- **Playing at the host itself?** Your friend sees everything on your monitor, notifications
  included. More friends can join, and they all see the same monitor. To show another monitor, open
  **Displays** and click **Stream this monitor** on its row before they connect
  ([Stream a real monitor](/docs/stream-a-monitor)).
- **Your friend sees only an empty desktop?** Start your own stream, or turn a monitor on. Then your
  friend disconnects and connects again.
- **Is your stream in HDR?** Your friend needs HDR on in their app to join it, unless you stream one
  of the host's monitors.
- **Does the host run Steam's Game Mode or gamescope?** A stream that was already running when you
  made the invite can't be joined. Connect your own device again, then your friend can join. With
  [seats](/docs/profiles#what-a-seat-can-do) on, this is true for a stream that was running when you
  first approved your friend.

If your host has several profiles, your friend's app asks who is playing. Your friend can open every
profile that isn't [locked](/docs/lock-a-profile). On a host with seats, your own profile opens your
desktop. Any other profile opens its seat, whose screen your friend shares with whoever plays there.

## Change what the invite gives

Click **Change** while you make the invite:

| Setting | At first | Other choices |
|---|---|---|
| **Access level** | **Controller only** | **Full control**, **View only**, or single permissions ([Access levels](/docs/access-levels#the-three-presets)) |
| **Access expires** | **When the invite ends** | A number of hours, **Until they disconnect** or **Never** |
| **What your friend sees** | **My screen** | **A screen of their own** |
| **Open for** | **24 hours** | **1 hour** or **7 days** |

With **A screen of their own**, the host's [display settings](/docs/virtual-displays) decide what
your friend sees, as for any device. Under the **Default** preset that can turn your monitors off.
A [seat](/docs/profiles#what-a-seat-can-do) has only one screen. When somebody already plays there,
your friend joins if **A second device connects** is **Shares the screen**, and otherwise is told that
someone is already playing. A friend never takes a profile over
([When another device is playing](/docs/profiles#when-another-device-is-playing)).

**My screen** is saved in the device's **Display settings…** when you first let it in, and stays for
later visits until you change it there or approve the device through an invite with **A screen of
their own**. A device that already has display settings keeps them.

In step 2 you can pick **Set up your own server** instead and enter the address of
[an invite server you run](/docs/run-an-invite-server). **Copy link** then copies a link that only
opens the app. Send a friend without the app the **Web link** below it. You can change the server
later in **Host** → **Network**. Your host contacts no invite server until you have picked one, and
[Security](/docs/security#what-the-invite-server-learns) lists what the server learns.

## While the invite is open

- **More friends, one link.** Any number of devices can join through it, and you approve each one.
- **Coming back.** The app saves your host. Your friend selects its card to join again, without a
  new approval while their access lasts.
- **When the time is up.** Nobody new can join. A friend who is playing keeps playing, and gets
  back in if the connection drops.
- **Ending it early.** In **Devices**, **Close** on the invite's row stops the link at once. Friends
  who are playing stay connected and can't rejoin. To end their stream too, use **End stream** on
  **Home**.
- **Next time.** Send a new invite and approve your friend's device again. What the new invite gives
  replaces what the old one gave.

## When an invite doesn't work

| What you or your friend see | What to do |
|---|---|
| Your friend's app says **Couldn't connect directly from this network** | They try another network, such as Wi-Fi instead of mobile data. The two devices connect directly over IPv4, which works through ordinary home routers. Some mobile carriers, hotels and campuses block it, and Punktfunk has no relay to go around them. If there is no other network, use [another way](#other-ways-in). |
| Your friend has a TV, a game console, an Apple Vision Pro or only a browser | Invites don't work there yet. Use [another way](#other-ways-in). |
| **Home** has no **Invite a friend**, and the console says **This host lets devices in without pairing** | The host runs with `--open`. Turn pairing [back on](/docs/security#pairing-policy-open-hosts-and-trust-on-first-use): an open host makes no invites. |
| The invite's row says **Couldn't reach the invite server** or **Couldn't reach your invite server** | Check the host's internet connection, or the address of your own server in **Host** → **Network**. |
| The invite's row says that this host or the invite server is too old | [Update the host](/docs/updating), or [your own server](/docs/run-an-invite-server#update-the-server). An invite that is open carries on. |

## Voice chat while they play

When Discord runs on a Linux or Windows host, friends who stream from it hear their own voices again
a moment later, because the stream carries Discord's sound. Change these in **Host** → **Audio**:

- **Voice chat**: **On the host**. Discord, Vesktop, WebCord, ArmCord, Legcord, TeamSpeak and
  Mumble then play on your speakers and stay out of the stream.
- **Where audio plays**: **Device and host**, so you hear the game too.
- **Voice chat apps**: add your browser (`firefox`) if you use Discord in a browser tab.

On Windows this needs Steam installed. To keep one friend from hearing the game at all, mute their
stream on the **Home** page.

## Other ways in

| Your friend streams from | Use |
|---|---|
| A phone, tablet, Apple TV or computer | [Tailscale](#tailscale): your friend installs it too |
| A browser, with nothing to install | [The browser client](/docs/browser-client#from-outside-your-network) at a domain you own |
| Anything else, and you run your own router | [Port forwarding](#port-forwarding): not recommended, because it opens the host to the internet |

## Tailscale

This VPN can share one computer with a friend. Without step 2, your friend reaches every port on it.

1. In the [admin console](https://login.tailscale.com/admin/machines), open the host's **⋯**
   menu → **Share** and send your friend the invite. They accept it with a free Tailscale account of
   their own, and install Tailscale on the device they stream from. LG and Samsung TVs can't run it.
2. In [access controls](https://login.tailscale.com/admin/acls), replace the default rule that has
   `"src": ["*"]` with two rules: one for you and one for the people you share with. Use the host's
   Tailscale address for `100.x.y.z`:

   ```jsonc
   "acls": [
     { "action": "accept", "src": ["autogroup:member"], "dst": ["*:*"] },
     { "action": "accept", "src": ["autogroup:shared"], "dst": ["100.x.y.z:9777"] }
   ]
   ```

   Port 9777 carries the stream. Add `47990` only if your friend should browse your game library,
   and the [ports of the seats](/docs/ports) if they play on one.
3. Your friend chooses **Add host** in the app and enters `100.x.y.z`, or opens a
   [link](/docs/punktfunk-links) you send: `punktfunk://connect/100.x.y.z:9777`.
4. In the console, open **Devices** and click **Pair a device**. Choose **Controller only** and
   **Until they disconnect**, click **Show PIN** and read the PIN out to your friend, who types it
   in the app. Their access ends by itself when they leave
   ([Temporary access](/docs/access-levels#temporary-access)).

## Port forwarding

A forwarded port stays open to the whole internet, all the time. Use an [invite](#invite-a-friend)
or [Tailscale](#tailscale) if you can.

On your router, forward UDP `9777` to the host, and the [ports of the seats](/docs/ports) if you use
seats. **Never forward `47990`, `47992` or `9778`**: the management API, the web console and browser
streaming.

A PIN from **Pair a device** doesn't work over the internet. The device has to ask first, and then
gets a PIN of its own. Do this together, over voice chat:

1. In the console, open **Host** and copy the **Deep link**. Replace the address in it with your
   public address and keep everything after the `?`. That part is the host's fingerprint, which the
   app needs to check that it reached your host. Send the whole link:

   ```
   punktfunk://connect/203.0.113.5?fp=<64 digits and letters>
   ```

2. Your friend opens the link on the device they stream from and chooses **Request access**. The app
   then asks for a PIN.
3. Open **Devices**. Their device is under **Waiting for approval**, marked **From the internet**.
   Click **Pair with PIN** on that row and read the PIN out. There is no **Approve**, because
   anybody can give their device a name you know.
4. Your friend types the PIN before it runs out. Their access is **Controller only**, **Until they
   disconnect**, unless you chose something else.

The row goes away after ten minutes. If it's gone, your friend opens the link and requests access
again. If pairing keeps failing, wait a moment and try again: attempts by strangers count toward the
same limit.

## What not to use

ZeroTier, Hamachi and Radmin VPN work, but your friend then reaches every port on the host.
playit.gg, ngrok and Cloudflare Tunnel can't carry a video stream.
