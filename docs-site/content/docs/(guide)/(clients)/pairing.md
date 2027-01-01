---
title: Pair a device
description: Let a new phone, TV or computer in once, by approving it in the web console or by typing a PIN. After that it connects on its own.
---

A new device needs your permission once. After that it connects to your host on its own. You don't
need an account, and pairing on your own network sends nothing outside it.

## Approve the device, no PIN [#approve-it-from-the-console-no-pin]

1. On the new device, open Punktfunk, pick your host and choose **Request access**. The device
   waits about three minutes for your answer.
2. Open the host's [web console](/docs/web-console) in a browser and go to **Devices**. The device
   is listed under **Waiting for approval**.
3. Click **Approve**. If the device shows a **Device code** while it waits, check that you see the
   same code here.
4. Type your **Console password** and click **Approve**. The device can then do everything on the
   host. To allow less, [choose its access](#choosing-access-when-you-admit-a-device) first.
5. On the device, pick the host again to start streaming.

The **✕** beside **Approve** turns the request down. The device can ask again. A request nobody
answers leaves the list after 10 minutes.

Your host isn't in the app's list? [Add it by its address](#add-a-host-by-its-address). The app
offers **Request access** only for a host it found on your network or opened from a QR code or a
[link](/docs/punktfunk-links). For a host you added by its address, use a PIN.

## Pair with a PIN

1. In the web console, open **Devices** and click **Pair a device**. Type your **Console password**
   and click **Show PIN**. The console shows a 4-digit PIN for two minutes.
2. On the device, pick the host and type the PIN. If the app doesn't ask for the PIN right away,
   choose **Pair with PIN…** first (**Use a PIN instead…** in the Steam Deck's Punktfunk panel).
3. The host now shows as paired. Pick it again to start streaming.

If the PIN runs out or was typed wrong, click **Pair a device** again to get a new one.

**Moonlight** works the other way round: Moonlight shows the PIN, and you type it into the console.
See [Connect with Moonlight → Pair](/docs/moonlight#3-pair).

## Add a host by its address

Apps find hosts on your own network by themselves. If yours doesn't show up, choose **Scan again**
first. A host on another network or behind a VPN never shows up on its own, so add it yourself.

**On a phone or tablet**, scan a code: in the web console, open **Host**, click **Show QR code**
beside **Deep link**, and point the device's camera at it. Punktfunk opens with your host, and you
can choose **Request access**.

**On any device**, type the address. The web console shows it under **Host** as **Host address**.

| App | Where to add a host |
|---|---|
| Windows | **Add host** at the top of **Hosts** |
| Linux | The **+** button in the header bar |
| Mac, iPhone, iPad, Vision Pro | The **+** button at the top of **Hosts** |
| Apple TV | **Add host**, below your hosts |
| Android | **Add host**, at the bottom right |
| Controller interface | The **Add host** tile, after your hosts |
| Command line | `punktfunk hosts add <address>` |

**Name** is optional. **Address** takes an IP address or a host name. Leave **Port** at 9777 unless
you changed it on the host. Then pick the new host and [pair with a PIN](#pair-with-a-pin).

## Join a friend's host

When a friend sends you an invite link, you need no PIN, and their host can be on any network. Use
the Windows, Linux, Mac, iPhone, iPad or Android app, version 1.0.0 or newer.

1. Open the link. On an iPhone, iPad, Mac or Android device it opens the app directly. If it
   shows a web page, choose **Open in Punktfunk**. If you don't have the app, choose **Install
   Punktfunk** on that page, then open the link again. If the link doesn't open the app, copy it,
   choose **Add host** in the app and paste it as the address.
2. Check the host's name on the join screen and choose **Join**. The person who invited you and the
   invite server on that screen then learn this device's internet address.
3. The app shows a code of 16 digits and letters. Send it to the person who invited you, in the
   chat the link came from. **Copy code** or **Share code** does that. The code isn't a password.
   Your friend compares it with the code in their console, to know which device is yours.
4. The stream starts by itself once they approve. If they don't answer within ten minutes, open the
   link again.

The app keeps the host as a card marked **By invite**. Select the card to join again. You need no
new approval while your access lasts. When the card says **This invite has ended. Ask for a new
one.**, ask your friend for a new link. The app can't show the library of a host you joined this
way, and it can't wake that host.

If you see **Couldn't connect directly from this network**, try another network, such as Wi-Fi
instead of mobile data. To invite someone yourself, see
[Friends over the internet](/docs/friends-over-the-internet).

## Choosing access when you admit a device

You choose what a device may do, and for how long, when you approve it. **Pair a device** has the
same two settings, and they apply to whichever device uses the PIN.

![Approve this device: the device code, its name, access level, expiry, the console password, and Approve as guest](/img/console-approve-device.png)

- **Access level** is **Full control**, **Controller only** or **View only**. **Advanced** opens the
  individual permissions ([Access levels](/docs/access-levels)).
- **Access expires** is **Never**, **In 1 hour**, **In 4 hours**, **In 8 hours**, **Until they
  disconnect** or **Custom…**. **Until they disconnect** removes the device a minute after its last
  stream ends. To come back, it has to pair again.
- **Approve as guest** gives a friend's device **Controller only** for 4 hours, in one click. Type
  your console password first.

## Requests without an Approve button

Some requests offer **Pair with PIN** instead of **Approve**. They came from outside your network or
through a website your host doesn't know, so the name on the row could be anybody's.

| The row says | The device |
|---|---|
| **From the internet** | Reached the host from outside your network |
| **Through the web client** | Runs the [browser client](/docs/browser-client), and its connection goes through the machine that serves the page |
| **From an unknown website** | Runs the browser client from a public website that isn't in the host's **Browser origins** list. Once one device has paired from that website, you can approve the next one. |

If you know whose device it is, click **Pair with PIN**. Only that device can use the PIN. Its
access starts at **Controller only** and **Until they disconnect**, so raise it first if the device
is yours. For a friend, an [invite](/docs/friends-over-the-internet) is easier.

## Managing paired devices

**Devices** lists every paired device, with what it may do and how long its access lasts.

- **Change its access**: click the access shown in its row, such as **Full control**. That opens
  **Edit access**.
- **Remove it**: click **Unpair**, the icon at the end of its row. The device is cut off at once,
  even in the middle of a stream. **Unpair all** is in the **⋯** at the top of the page.
- **Name a Moonlight device**: click its name. Moonlight reports the same name on every device.

Can't pair at all? See [Troubleshooting → Pairing is rejected](/docs/troubleshooting-connect#pairing-is-rejected--the-client-cant-connect).

## Move a device to the new key

A paired device proves who it is with a key. **A host on Punktfunk 1.0.0 no longer accepts the old
kind of key.** Move each device before you update the host to 1.0.0:

1. Update the host and the app on the device to 0.49.0 or newer.
2. Start a stream from the device once. It moves to the new key by itself, without a PIN.
3. Check **Devices** in the web console. The device's row now says **ML-DSA-87 key**.

A device that is still on the old key says **P-256 key**, with an amber line below it. A device you
pair on 0.49.0 or newer gets the new key right away. A browser can also show **P-384 key**, which
keeps working. Moonlight devices aren't affected.

**If the host is already on 1.0.0**, a device on the old key can't connect:

| The app says | What to do |
|---|---|
| "This device and the host no longer recognize each other. Pair again with the PIN the host shows." | [Pair with a PIN](#pair-with-a-pin). |
| "This host no longer accepts this browser's key. Pair this browser with the host again." | [Pair with a PIN](#pair-with-a-pin). |
| "This host no longer accepts this version of the app", or that the app and the host run versions that don't work together | Update the app, then pair with a PIN. |

The device then has a new row in **Devices**. The old row still says **P-256 key** and "This pairing
no longer works." Click **Unpair** on it.

**If only the app is on 1.0.0**, it can say "This host runs an older version of Punktfunk. Update the
host, then connect again." The app needs a host on 0.49.0 or newer, and **Request access** needs one
on 1.0.0.

After your devices moved, don't go back to a host older than 0.49.0. The devices connect only with
their new key, so you would have to pair each one again.

## How it works

When you pair, the host and the device each save the other's identity. They check it every time you
connect. If something else answers at the host's address, the app refuses to connect.

A reinstalled host has a new identity, so the app asks you to pair again with a PIN. On a computer
with two operating systems, each system is a host of its own. Pair with each one once, and the app
keeps both.

A PIN is good for one try. Nobody can go through all the PINs until one works.

To run a host without pairing on a network you fully trust, see
[Security → Pairing policy](/docs/security#pairing-policy-open-hosts-and-trust-on-first-use). To
pair from a script, use [`punktfunk pair`](/docs/clients#scripting-the-punktfunk-cli).
