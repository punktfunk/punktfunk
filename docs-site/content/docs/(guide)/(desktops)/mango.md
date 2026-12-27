---
title: mango
description: Stream a mango desktop, what it needs, and how to fix it when it doesn't work.
---

The host can stream a [mango](https://github.com/mangowm/mango) desktop. It needs **mango 0.17.1 or
newer** and a graphics card that can [encode video](/docs/requirements#gpu-and-driver).

## What works

- Each device gets a virtual display of its own, at that device's resolution and refresh rate. No
  dialog asks you which screen to share.
- Keyboard and mouse work.
- A game that you start from the app's library opens on a tag of its own on the virtual display. The
  host switches back when the game ends:
  [Automation](/docs/automation#a-launch-on-its-own-workspace).
- You can also [stream a real monitor](/docs/stream-a-monitor). If mango put that monitor to sleep, it
  wakes up for the stream.

## Set it up [#start-the-host]

1. Install the host: [Arch](/docs/arch), [Ubuntu](/docs/ubuntu) or [Fedora](/docs/fedora).
2. Log in to **mango** from the login screen, or run `mango` from a text console.
3. Start the host from a terminal inside that session:

   ```sh
   systemctl --user enable --now punktfunk-host
   ```

4. Open the [web console](/docs/web-console) and [pair a device](/docs/pairing).

You don't have to change `host.env`, the host's settings file. Leave `PUNKTFUNK_COMPOSITOR` out of it.
With a desktop set there, the host no longer finds your desktop by itself, and a stream ends when you
switch to another desktop or to Game Mode.

## Known limits

- **No streaming without a video encoder:** **Encoder** can't be set to **Software** on this desktop:
  [the message you get](#no-direct-capture).
- **HDR:** the desktop streams in SDR. A game that you start from the app's library can stream in HDR:
  [HDR](/docs/hdr#linux--gamescope).
- **Touch:** [Touch passthrough](/docs/input#touch-modes) doesn't work here. The app uses **Trackpad**
  instead and says so.
- **Display scale:** it comes only from your mango settings:
  [Scaling](/docs/virtual-displays#persistent-scaling).
- **Turning your monitors off while you stream:** if you reload your mango settings during a stream, the
  monitors turn back on and stay on. See
  [Your monitors while streaming](/docs/virtual-displays#topology).
- **Leftover displays:** when a device disconnects, its display stays in mango's list, turned off, until
  no device streams any more. The names start with `PF-`. If you have a headless display of your own in
  mango, they stay until mango restarts.

## Troubleshooting

### "no running mango IPC socket"

The host can't find a running mango. Start the host from a terminal inside your mango session, as in
[Set it up](#start-the-host). If `host.env` has a `PUNKTFUNK_COMPOSITOR` line, delete it.

### "The host can't stream this mango session without a GPU encoder" [#no-direct-capture]

On mango, the host needs the graphics card's video encoder. In the web console, under **Host** →
**Video**:

1. Set **Encoder** to **Auto**.
2. Turn **Direct capture** on (advanced).

If the message stays, the host found no encoder: check your
[graphics driver](/docs/requirements#gpu-and-driver).

### "mango … can't name a virtual output"

This mango is older than 0.17.1. Update it.

### "mango runs nested"

mango is running in a window inside another desktop, where it can't create a virtual display. Log in to
mango from the login screen instead.

### "mango listed no PF-… within 1.5s"

mango didn't create the virtual display. Its own log says why.

More causes are in [Troubleshooting](/docs/troubleshooting).
