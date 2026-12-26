---
title: KDE Plasma
description: Stream a KDE Plasma desktop, what it needs, and how to fix it when it doesn't work.
---

The host can stream a KDE Plasma desktop. It needs **Plasma 6** in a **Wayland** session, which you
pick on the login screen. Streams above 60 Hz need Plasma 6.6 or newer.

KWin is the part of Plasma that draws your windows and screens. It appears by name in some messages
on this page.

## What works

- Each device gets a virtual display of its own, at that device's resolution and refresh rate.
- Keyboard, mouse and touch work without a permission dialog.
- When you change the display scale while you stream, the same scale comes back the next time that
  device connects.
- On a PC with Steam's Game Mode, such as Bazzite, SteamOS or Nobara, the stream follows a switch to
  Game Mode and back: [Game Mode](/docs/gamescope).

## Set it up [#start-the-host]

1. Install the host: [Ubuntu](/docs/ubuntu), [Fedora](/docs/fedora), [Arch](/docs/arch) or
   [Bazzite](/docs/bazzite).
2. **Log out and back in once.** Plasma reads the host's permission to stream your desktop only when
   you log in.
3. Start the host from a terminal inside your Plasma session:

   ```sh
   systemctl --user enable --now punktfunk-host
   ```

4. Set the host to [restart with your desktop](/docs/running-as-a-service#restart-the-host-with-your-desktop).
   Without this, every stream fails after Plasma restarts, until you restart the host yourself.
5. If you switch this PC between the desktop and Game Mode, also run
   `sudo loginctl enable-linger "$USER"`. Otherwise the switch stops the host and ends the stream.
6. Open the [web console](/docs/web-console) and [pair a device](/docs/pairing).

You don't have to change `host.env`, the host's settings file. Leave `PUNKTFUNK_COMPOSITOR`,
`WAYLAND_DISPLAY` and `XDG_CURRENT_DESKTOP` out of it. With a desktop set there, the host no longer
finds your desktop by itself, and a stream ends when you switch to another desktop or to Game Mode.

## Known limits

- **Refresh rate:** streams above 60 Hz need Plasma 6.6 or newer.
- **HDR:** the desktop streams in SDR. A game that you start from the app's library can stream in HDR:
  [HDR](/docs/hdr#linux--gamescope).
- **X11:** a Plasma session on X11 can't stream.
- **Frames drop while the pointer moves:** turn on **KWin capture pacing** under **Host** → **Video** in
  the web console (advanced). It is off by default.

## Headless session

A PC with no monitor and nobody logged in can run a Plasma session of its own, only for streaming.
It needs Plasma 6.5.6 or newer, and none of the steps above except the installation:

```sh
mkdir -p ~/.config/punktfunk
cp /usr/share/punktfunk/host.env.kde ~/.config/punktfunk/host.env  # Debian, Ubuntu: /usr/share/punktfunk-host/
systemctl --user daemon-reload
systemctl --user enable --now punktfunk-kde-session punktfunk-host
sudo loginctl enable-linger "$USER"
```

The copied file replaces your `host.env` and sets the desktop on purpose. The rest of the setup is
under [A headless, always-on host](/docs/running-as-a-service#a-headless-always-on-host).

## Troubleshooting

This command says whether the host can stream your Plasma session, and why not if it can't. Run it in
a terminal inside the session:

```sh
punktfunk-host probe-compositor
```

### KWin does not expose `zkde_screencast_unstable_v1`

Plasma hasn't given the host permission to stream the desktop. Log out and back in once.

If the message stays, run `getcap /usr/bin/punktfunk-host`. It has to print nothing: Plasma can't
recognize a program that was given extra system rights. How to remove them is under
[GPU scheduling priority](/docs/running-as-a-service#gpu-scheduling-priority).

### "KWin virtual output failed: Could not find output"

Plasma refused to create the virtual display. The end of the message is in your system's language.

- **You use the [headless session](#headless-session), or run KWin in a window inside another
  desktop:** both need Plasma 6.5.6 or newer. Check with `kwin_wayland --version`.
- **You are logged in to Plasma:** Plasma 6.6 and newer can create the display turned off. The host
  then turns it on and tries again by itself. If the message keeps coming back:
  1. Run `punktfunk-host list-monitors` and look for a `Virtual-punktfunk-*` display marked
     `disabled`.
  2. If there is one, Plasma has saved it as turned off. Rename
     `~/.config/kwinoutputconfig.json`, then log out and back in. That file holds your monitor
     settings, so arrange your monitors again afterwards.
  3. If `journalctl --user -b -t kwin_wayland` says "Applying output configuration failed!", Plasma
     can't run one more display beside your monitors.

Until it works, you can stream one of your real monitors: on the **Displays** page of the web
console, click **Stream this monitor**. See [Stream a real monitor](/docs/stream-a-monitor).

### "Allow remote control?" appears, or input does nothing, with `PUNKTFUNK_INPUT_BACKEND=libei`

If you log in to Plasma yourself, delete the lines that set `PUNKTFUNK_INPUT_BACKEND` and
`PUNKTFUNK_COMPOSITOR` from `host.env` and restart the host. It then sends input to Plasma directly,
which needs no dialog.

If you need `libei`, or `PUNKTFUNK_VIDEO_SOURCE=portal`, give KDE's permission once with these
commands, then log out and back in:

```sh
bash /usr/share/punktfunk/bazzite/kde-desktop-setup.sh    # Fedora, Bazzite

mkdir -p ~/.local/share/flatpak/db                        # Debian, Ubuntu, Arch
cp /usr/share/punktfunk*/headless/kde-authorized ~/.local/share/flatpak/db/kde-authorized
```

### Black screen, no picture

Check that you logged in to a Wayland session. On an NVIDIA card, also check that the driver's
graphics library is installed: [Requirements](/docs/requirements#gpu-and-driver). More causes are in
[Troubleshooting](/docs/troubleshooting).
