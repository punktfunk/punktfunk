---
title: Samsung TV
description: Stream to a Samsung TV with the Punktfunk app for Tizen — turn on browser streaming on the host, put the set in Developer Mode, install the app, pair and play.
---

The Samsung TV app is the [browser client](/docs/browser-client) packaged for Tizen: the same
page, opening in the controller interface so you can drive it with the remote. It lives in its own
repository, [client-tizen](https://github.com/punktfunk/client-tizen), and runs on sets from 2024
on (Tizen 8.0). It is a preview, and Samsung's store doesn't carry it, so you sideload it.

Each copy has to be signed for the one set it goes on, so there is no ready-made package to
download. Apps2Samsung signs and installs it from your PC; the command-line route below does the
same by hand.

## 1. Turn on browser streaming on the host

1. In the host's [web console](/docs/web-console), open **Host** and turn on **Browser
   streaming**.
2. Leave **Browser origins** as it is. That list only applies to pages in a browser; the TV app
   gets in either way, and pairing is what lets it stream.
3. Click **Restart Punktfunk**.
4. Open TCP 47990 and UDP 9778 on the host. On Linux both are in the `punktfunk-native` firewall
   profile; on Windows the host opens them ([Ports](/docs/ports)).

## 2. Put the TV in Developer Mode

1. Open the **Apps** page from the TV's left menu (not Search).
2. Enter `12345` on a number pad. The remote has no digits: use the **123** or colour button, the
   SmartThings app's remote, or a USB keyboard.
3. Turn **Developer mode** on and enter your PC's IP address as the **Host PC IP**. Press **OK**.
4. Hold the power button until the Samsung logo shows. The set restarts with Developer Mode on.

`curl http://<tv address>:8001/api/v2/` shows `developerMode` and `developerIP` without touching
the set.

## 3. Install the app

**With Apps2Samsung (recommended).** [Apps2Samsung](https://github.com/Apps2Samsung/Apps2Samsung)
is a desktop app for Windows, macOS, Linux and Android that signs in to your Samsung account once,
makes the certificate for your set and installs apps on it.

1. Install Apps2Samsung and sign in to your Samsung account when it asks.
2. Pick **punktfunk** from its list and your TV as the target, then install.

**By hand, with Samsung's tools.** For developers, or a set Apps2Samsung does not reach.

1. Download `punktfunk-tizen-<version>.wgt` from the latest
   [client-tizen release](https://github.com/punktfunk/client-tizen/releases/latest). It is
   unsigned.
2. Clone [client-tizen](https://github.com/punktfunk/client-tizen) and build its Tizen CLI image:
   `docker build --platform linux/amd64 -t punktfunk-tizen-cli:10.0 tools/toolchain`.
3. Make a Samsung distributor certificate for your set: `sdb connect <tv address>:26101`, read the
   DUID with `sdb shell 0 getduid`, and run `samsung-tv-cert --duid <DUID> --profile punktfunk`
   (a browser login to your Samsung account is the one manual step).
4. Sign and install: `tools/sign.sh punktfunk-tizen-<version>.wgt`, then
   `TV=<tv address> tools/sign.sh install`.

## 4. Pair and stream

1. Open **punktfunk** from the Apps page. It opens in the controller interface.
2. Choose **Add host** and type the host's address with the remote (the on-screen keyboard opens).
3. In the host's web console, open **Devices** and click **Pair a device**, then type the PIN it
   shows on the TV ([Pair with a PIN](/docs/pairing#pair-with-a-pin)).
4. Pick a title, or stream the desktop.

In a stream, **Back** on the remote opens the quick menu with **Disconnect, keep the game running**
selected; **End stream** closes the title if the host [is set to](/docs/when-a-game-ends). The TV's
**Home** button leaves the stream the same way as **Disconnect**: the title keeps running on the
host, and the library offers **Resume**. Pressing **Back** on the app's home screen asks whether to
exit the app.

A controller paired with the TV works as it does on any other client. The TV stays paired until
you remove the app; installing it again over the old copy keeps the pairing.

## What the TV app does and does not do

- Video: H.264 and HEVC at the set's own resolution, up to 1080p60. No AV1, no HDR, no 4K.
- The set's game mode is on while the app runs.
- No host discovery: type the address. No Wake-on-LAN from the TV.

## Troubleshooting

### "Browser streaming is off on this host"

Do [step 1](#1-turn-on-browser-streaming-on-the-host). The host answers the TV only while
**Browser streaming** is on.

### "No answer"

The address is wrong, the host is off, or something between the TV and the host blocks TCP 47990.
The TV and the host don't need to be on the same subnet, as long as the TV can reach the host on
both ports.

### The install fails with `Invalid certificate chain`

The set refuses a certificate that wasn't made for it. Apps2Samsung makes the right one by itself.
By hand, check that the DUID in your distributor certificate is the one `sdb shell 0 getduid`
prints, not the one `webapis.productinfo.getDuid()` returns.

### The app is gone after a firmware update

A major firmware update can remove sideloaded apps. Install it again; the pairing is kept.

### The Frame

Some sets in Samsung's The Frame line on Tizen 9 refuse a certificate even when it was made for
them. There is no fix for this yet.
