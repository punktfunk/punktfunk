---
title: Samsung TV
description: Install the Punktfunk app on a Samsung TV from 2024 or newer, pair it with your host and play. Includes the TV's Developer Mode and the setting your host needs.
---

Stream games from your Punktfunk host to a Samsung TV from 2024 or newer (Tizen 8.0 and up). The app
is a preview. It isn't in Samsung's store, so you install it from a computer or a phone.

The app is the [browser client](/docs/browser-client), packaged for the TV. It opens in the
[controller interface](/docs/clients#the-controller-interface), so you can use it with the remote.

## 1. Turn on browser streaming on the host

1. In the host's [web console](/docs/web-console), open **Host** and turn on **Browser
   streaming**.
2. If you have filled in **Browser origins** for the browser client, add `file://` to that list. The
   host refuses the TV otherwise. If the list is empty, leave it empty.
3. Click **Restart Punktfunk**.
4. Open TCP 47990 and UDP 9778 on the host. On Linux both are in the `punktfunk-native` firewall
   profile. On Windows the host opens them itself ([Ports](/docs/ports)).

## 2. Put the TV in Developer Mode

1. Open the **Apps** page from the TV's left menu, not from Search.
2. Enter `12345` with number keys. If your remote has none, press its **123** or color button for a
   number pad on the screen. The remote in the SmartThings app and a USB keyboard work too.
3. Turn **Developer mode** on. As **Host PC IP**, enter the IP address of the computer or phone you
   install from. Press **OK**.
4. Hold the TV's power button until the Samsung logo shows. The TV restarts with Developer Mode on.

## 3. Install the app

A Samsung TV only installs an app that was signed for that one TV.
[Apps2Samsung](https://github.com/Apps2Samsung/Apps2Samsung) does this for you. It runs on Windows,
macOS, Linux, Android and iPhone.

1. Install Apps2Samsung on a device in the same network as the TV, and open it.
2. Pick your TV. If the TV isn't ready, Apps2Samsung shows what is still missing.
3. In its **Settings**, under **Installing**, add `punktfunk/client-tizen` to **Your sources**.
   **punktfunk** then appears in the list of apps.
4. Pick **punktfunk** and install it. The first time, sign in with your Samsung account.

Instead of steps 3 and 4, you can download `punktfunk-tizen-<version>.wgt` from the
[latest release](https://github.com/punktfunk/client-tizen/releases/latest) and choose **Install a
file…** on the **Install** tab.

If you develop for Samsung TVs and sign apps yourself, the scripts are in
[client-tizen](https://github.com/punktfunk/client-tizen).

## 4. Pair and stream

1. Open **punktfunk** from the TV's Apps page.
2. Choose **Add host** and type the host's IP address. The TV's on-screen keyboard opens.
3. In the host's web console, open **Devices** and click **Pair a device**. Type the PIN it shows into
   the TV ([Pair with a PIN](/docs/pairing#pair-with-a-pin)).
4. Pick a game, or stream the desktop.

A controller paired with the TV works as it does in any other Punktfunk app.

**To leave a stream**, press **Back** on the remote. A menu opens:

- **Disconnect, keep the game running** is already selected. Press **OK** and you can go back to the
  game later: it stands in the library with **Resume**.
- **End stream** closes the game too, if the host [is set to](/docs/when-a-game-ends). Press it twice.

The TV's **Home** button and standby also end the stream and keep the game running. **Back** on the
app's first screen asks whether to exit the app.

## What works and what doesn't

| | On a Samsung TV |
|---|---|
| Resolution | Up to 1920 × 1080 at 60 Hz |
| Codecs | H.264 and HEVC. No AV1 |
| HDR | No |
| Finding hosts | No. You type the host's address |
| Waking a sleeping host | No |

The TV's own game mode is on while the app runs.

## Update

In Apps2Samsung, open **On the TV** and click **Update** beside **punktfunk**. The TV stays paired. If
you installed the app from a file, download the new version and install it the same way.

## Remove

1. Delete **punktfunk** from the TV's **Apps** page, or in Apps2Samsung under **On the TV**.
2. In the host's web console, open **Devices** and unpair the TV.

## Troubleshooting

### "Browser streaming is off on this host"

Do [step 1](#1-turn-on-browser-streaming-on-the-host). The host only answers the TV while **Browser
streaming** is on.

### "No answer"

The address is wrong, the host is off, or a firewall between the TV and the host blocks TCP 47990. The
TV and the host can be on different networks, as long as the TV can reach the host on both ports from
[step 1](#1-turn-on-browser-streaming-on-the-host).

### Browser streaming is on, but the TV still can't connect

Look at **Browser origins** on the host. If that list has entries, `file://` has to be one of them. See
[step 1](#1-turn-on-browser-streaming-on-the-host).

### The install fails with `Invalid certificate chain`

The TV refuses a certificate that wasn't made for it. Apps2Samsung makes the right one by itself. If
you sign the app yourself, make the certificate for the TV ID that `sdb shell 0 getduid` prints.

### Apps2Samsung says "Author certificate not match"

The app on the TV was signed with another certificate, for example from another computer. Remove the
app from the TV, install it again and pair it again.

### The TV doesn't accept an install

Check that Developer Mode is still on. From a computer, `curl http://<tv address>:8001/api/v2/` shows
the TV's `developerMode` and `developerIP`. The IP address has to be the one of the device you install
from.

### The app is gone after a firmware update

A major firmware update can remove apps that didn't come from Samsung's store. Install the app again.

### A TV from The Frame line refuses the certificate

Some TVs from Samsung's The Frame line with Tizen 9 refuse a certificate even when it was made for
them. There is no fix for this yet.
