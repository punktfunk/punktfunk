---
title: Umbriel
description: Stream an Umbriel desktop, what it needs, and how to fix it when it doesn't work.
---

The host can stream an [Umbriel](https://github.com/noctalia-dev/umbriel) desktop. It needs an Umbriel
built on **2026-09-28 or later** and a graphics card that can
[encode video](/docs/requirements#gpu-and-driver).

## What works

- Each device gets a virtual display of its own, at that device's resolution and refresh rate. No
  dialog asks you which screen to share.
- Keyboard and mouse work.
- A game that you start from the app's library opens on a workspace of its own on the virtual display.
  The host switches back when the game ends:
  [Automation](/docs/automation#a-launch-on-its-own-workspace).
- You can give each device its own [display settings](#output-name) in Umbriel's config, such as the
  scale.

## Install Umbriel [#install]

| System | How to get it |
|---|---|
| Arch | AUR `umbriel-git` |
| Fedora | `umbriel-nightly` from the Terra repository |
| openSUSE | `umbriel-git` from the Noctalia repository on OBS |
| Debian trixie | `umbriel` from the NickH APT repository, through `trixie-backports` |
| Debian sid, Ubuntu 26.04 | `umbriel` from the NickH APT repository |
| NixOS | The `github:noctalia-dev/umbriel` flake: import its module and set `programs.umbriel.enable = true;` |
| Guix | `umbriel` from the `midnight` channel |

How to add each repository is in
[Umbriel's install guide](https://docs.noctalia.dev/umbriel/installation/).

## Set it up [#start-the-host]

1. Install the host: [Arch](/docs/arch), [Debian](/docs/debian), [Ubuntu](/docs/ubuntu) or
   [Fedora](/docs/fedora).
2. Log in to **Umbriel** from the login screen, or run `start-umbriel` from a text console.
3. Start the host from a terminal inside that session:

   ```sh
   systemctl --user enable --now punktfunk-host
   ```

4. Set the host to [restart with your desktop](/docs/running-as-a-service#restart-the-host-with-your-desktop),
   so that it starts again whenever Umbriel does.
5. Open the [web console](/docs/web-console) and [pair a device](/docs/pairing).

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
- **Display scale:** the console's **Scale its screen at** doesn't work here. Set the scale in
  [Umbriel's config](#output-name).
- **Turning your monitors off while you stream:** they turn back on when you change a display in
  Umbriel's config: [why](#config-save).

## Settings for a device's display [#output-name]

Each device has a virtual display with a name of its own, which stays the same every time it connects:
`PF-1`, `PF-2` and so on. `umbriel outputs` lists the name while the device streams. Use it in Umbriel's
config like the name of a monitor:

```toml
[output.PF-1]
scale = 1.5
```

- To use one section for all devices, set
  [Remember display settings](/docs/virtual-displays#remember-display-settings) to **Shared** and call it
  `[output.PF-0]`.
- When two devices that share a name stream at the same time, the second one gets a name such as
  `PF-4242-1`, which changes every time.

## Noctalia's bar [#noctalia]

Noctalia shows its bar on the virtual display, as on any monitor. To keep the bar on your own monitors
only, turn it off, then turn it on for each monitor. This goes in a `.toml` file under
`~/.config/noctalia/`:

```toml
[bar.default]
enabled = false

[bar.default.monitor."DP-1"]   # your monitor's connector
enabled = true
```

If your bar has another name, use that instead of `default`. For the dock, set `enabled` the same way
under `[dock]` and `[dock.monitor."DP-1"]`. See
[Noctalia's bar settings](https://docs.noctalia.dev/noctalia/bar/).

## Headless session

Umbriel runs without a monitor. Let your login manager log you in to Umbriel when the PC starts, and
let the host start with the PC: `sudo loginctl enable-linger "$USER"`. The rest of the setup is under
[A headless, always-on host](/docs/running-as-a-service#a-headless-always-on-host).

## Troubleshooting

### "find the Umbriel IPC socket (no UMBRIEL_SOCKET, no umbriel-*.sock)"

The host can't find a running Umbriel. Start the host from a terminal inside your Umbriel session, as in
[Set it up](#start-the-host). If `host.env` has a `PUNKTFUNK_COMPOSITOR` line, delete it.

### "The host can't stream this Umbriel session without a GPU encoder" [#no-direct-capture]

On Umbriel, the host needs the graphics card's video encoder. In the web console, under **Host** →
**Video**:

1. Set **Encoder** to **Auto**.
2. Turn **Direct capture** on (advanced).

If the message stays, the host found no encoder: check your
[graphics driver](/docs/requirements#gpu-and-driver).

### "The host can't talk to this version of Umbriel" [#ipc-mismatch]

Umbriel changed how other programs talk to it, and your host is older than that change. Update
Punktfunk on the host. If the newest Punktfunk has the same problem, go back to the last Umbriel build
that worked.

### My monitors came back on after I saved my Umbriel config [#config-save]

When you save a change to an `[output.…]` section, Umbriel sets up every monitor again. That turns on
the monitors that the host had turned off for the stream. Change these sections while nobody streams.
The next stream turns your monitors off again.

More causes are in [Troubleshooting](/docs/troubleshooting).
