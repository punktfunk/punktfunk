---
title: Aqueous
description: Stream an Aqueous desktop, what it needs, and how to fix it when it doesn't work.
---

The host can stream an [Aqueous](https://github.com/Seafoam-Labs/Aqueous) desktop. It needs **Aqueous
1.8.0 or newer** and a graphics card that can [encode video](/docs/requirements#gpu-and-driver).

## What works

- Each device gets a virtual display of its own, at that device's resolution and refresh rate. No
  dialog asks you which screen to share.
- Keyboard and mouse work.
- A game that you start from the app's library opens on a workspace of its own on the virtual display.
  The host switches back when the game ends:
  [Automation](/docs/automation#a-launch-on-its-own-workspace).
- You can also [stream a real monitor](/docs/stream-a-monitor).

## Set it up [#start-the-host]

1. Install the host: [Arch](/docs/arch), [Fedora](/docs/fedora) or [NixOS](/docs/nixos).
2. Log in to **Aqueous** from the login screen.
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
- **Display scale:** it comes only from your Aqueous settings:
  [Scaling](/docs/virtual-displays#persistent-scaling).
- **Turning your monitors off while you stream:** if you reload your Aqueous settings during a stream,
  a monitor that `outputs.toml` turns on comes back on and stays on. See
  [Your monitors while streaming](/docs/virtual-displays#topology).
- **A monitor that is asleep:** the host can't wake a monitor that Aqueous put to sleep. Wake it
  before you [stream it](/docs/stream-a-monitor).

## Troubleshooting

### "find the Aqueous IPC socket"

The host can't find a running Aqueous. Start the host from a terminal inside your Aqueous session, as
in [Set it up](#start-the-host). If `host.env` has a `PUNKTFUNK_COMPOSITOR` line, delete it.

### "The host can't stream this Aqueous session without a GPU encoder" [#no-direct-capture]

On Aqueous, the host needs the graphics card's video encoder. In the web console, under **Host** →
**Video**:

1. Set **Encoder** to **Auto**.
2. Turn **Direct capture** on (advanced).

If the message stays, the host found no encoder: check your
[graphics driver](/docs/requirements#gpu-and-driver).

### "this Aqueous can't make a virtual output"

This Aqueous is older than 1.8.0. Update it.

### "aqueous listed no PF-… within 1.5s"

Aqueous didn't create the virtual display. Its own log says why.

More causes are in [Troubleshooting](/docs/troubleshooting).
