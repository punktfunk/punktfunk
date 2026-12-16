---
title: Pairing & Trust
description: Admit a new device once — approve it from the web console or type a PIN — and it reconnects on its own from then on.
---

Let a new device in once, from the host's [web console](/docs/web-console), and it reconnects on
its own after that. There are no accounts and nothing leaves your network.

## Approve it from the console (no PIN)

1. On the new device, pick the host and choose **Request access**.
2. In the console, open **Devices**. The device is listed under **Waiting for approval**.
3. Click **Approve**. If the device shows a **Device code** while it waits, check that
   **Approve this device** shows the same code.
4. Set its [access](#choosing-access-when-you-admit-a-device), enter your **Console password** and
   click **Approve**. The device is now paired, even while another device is streaming. Pick the
   host on it to start streaming.

**Deny** only dismisses the request; the device can ask again. Requests expire after 10 minutes.

**Request access** is offered for a host the device found on your network or opened from a
[link](/docs/presets-and-links). A host added by its address pairs with a PIN.

## Pair with a PIN

1. In the console, open **Devices**, click **Pair a device**, enter your console password and
   click **Show PIN**. It shows a 4-digit PIN for two minutes.
2. On the device, pick the host, choose **Pair with PIN…** (**Or pair with a PIN** in the
   controller interface, **Use a PIN instead…** on a Steam Deck), and type the PIN.
3. The host now shows as paired. Pick it again to start streaming.

If the PIN runs out, click **Pair a device** again. A `punktfunk://` link can't pair a device.

**Moonlight** works the other way round: Moonlight shows the PIN and you type it into the console.
See [Connect with Moonlight → Pair](/docs/moonlight#3-pair).

## Choosing access when you admit a device

![Approve this device: device code, name, access level, expiry, console password, and the one-click Approve as guest](/img/console-approve-device.png)

- **Access level**: **Full control**, **Controller only** or **View only**. **Advanced** opens the
  individual permissions ([Access levels](/docs/access-levels)).
- **Access expires**: **Never**, **Until they disconnect**, 1, 4 or 8 hours, or **Custom…**.
- **Approve as guest**: Controller only, for 4 hours. Use it for a friend's device.

**Pair a device** has the same two controls; they apply to whichever device uses the PIN.

**Until they disconnect** removes the device a minute after its last session ends. To come back, it
pairs again.

A request marked **From the internet**, **Through the web client** or **From an unknown website**
can't be approved, because its name proves nothing. Click **Pair with PIN** on its row to make a
PIN only that device can use, and pass the PIN on. See
[Friends over the internet](/docs/friends-over-the-internet).

An unknown website is a public website that isn't in the host's **Browser origins** and that no
paired device has come from yet. Once one device pairs from it, the next one can be approved.

## Managing paired devices

**Devices** lists every paired device with its access and any expiry countdown. **Edit access**
in its row changes its access or expiry; **Unpair** cuts it off at once, even mid-stream. On a
phone they sit in the row's **⋯**.

Moonlight clients all report the same name. Name one as you enter its PIN, or later with
**Rename** in its row.

Can't pair at all? See [Troubleshooting → Pairing is rejected](/docs/troubleshooting-connect#pairing-is-rejected--the-client-cant-connect).

## How it works

The host has a stable certificate, and each side pins the other's fingerprint. Someone without the
PIN gets one guess, online, and nothing to attack offline. If a host's fingerprint changes, the
client refuses it and asks you to pair again. To run without pairing on a fully trusted network,
see [Security → Pairing policy](/docs/security#pairing-policy-open-hosts-and-trust-on-first-use).
To pair from a script, use [`punktfunk pair`](/docs/clients#scripting-the-punktfunk-cli).
