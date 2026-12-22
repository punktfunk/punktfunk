---
title: Umbriel
description: Stream an Umbriel session, the Noctalia project's compositor, through its own virtual outputs, and fix socket, capture and monitor problems.
---

Stream an [Umbriel](https://github.com/noctalia-dev/umbriel) session, the Noctalia project's
wlroots compositor. Umbriel creates virtual outputs itself, so it needs no fork or plugin. Install
the host first: [Arch](/docs/arch), [Ubuntu](/docs/ubuntu) or [Fedora](/docs/fedora).

## What works

- Each client gets its own virtual output at its size and refresh rate, with a
  [name your config can use](#output-name), created over Umbriel's IPC and removed when the
  client leaves. A resize mid-stream works.
- The host captures it straight from the compositor into the GPU encoder, with no copy. No chooser
  appears. A [real monitor](/docs/stream-a-monitor) streams the same way.
- Keyboard and mouse go in through the wlroots virtual pointer and keyboard protocols, so Umbriel's
  keybinds fire on keys from the client.
- Library launches open on a workspace of the streamed output, and the host switches back when the
  game ends: see [Automation](/docs/automation#a-launch-on-its-own-workspace).

## Install

Use an Umbriel built on **2026-09-28 or later**: older builds can't create virtual outputs.

| System | How to get it |
|---|---|
| Arch | AUR `umbriel-git` |
| Fedora | `umbriel-nightly` from the Terra repository |
| openSUSE | `umbriel-git` from the Noctalia repository on OBS |
| Debian trixie | `umbriel` from the NickH APT repository, through `trixie-backports` |
| Debian sid, Ubuntu 26.04 | `umbriel` from the NickH APT repository |
| NixOS | The `github:noctalia-dev/umbriel` flake: import its module and set `programs.umbriel.enable = true;` |
| Guix | `umbriel` from the `midnight` channel |

The repository lines and keys are in
[Umbriel's install guide](https://docs.noctalia.dev/umbriel/installation/). The host doesn't need
`xdg-desktop-portal-umbriel`.

## Noctalia

Noctalia's bar, and its dock when it is turned on, appear on the streamed output as on any
monitor. To keep the bar on your own monitors only, turn it off by default and back on for each
monitor, in a `.toml` file under `~/.config/noctalia/`:

```toml
[bar.default]
enabled = false

[bar.default.monitor."DP-1"]   # your monitor's connector
enabled = true
```

Use your bar's name in place of `default`. To scope the dock, set `enabled` the same way under
`[dock]` and `[dock.monitor."DP-1"]`. See
[Noctalia's bar settings](https://docs.noctalia.dev/noctalia/bar/).

## Configure the streamed output [#output-name]

An `[output.<name>]` section in Umbriel's config applies to the streamed output with that name.
To give each device its own name, the same on every connect, set
[Remember display settings](/docs/virtual-displays#remember-display-settings) to **Per device**:
the devices then stream on `PF-1`, `PF-2` and so on, Moonlight devices included. Under
**Shared**, every device streams on `PF-0`.

```toml
[output.PF-0]
scale = 1.5
```

`umbriel outputs` lists the name while a device streams. A device whose name is already in use,
such as a second shared device streaming at the same time, gets a `PF-<number>-<number>` name that
changes on every connect.

## host.env

Nothing is required: the host finds Umbriel on every connect, so you don't need to export
`UMBRIEL_SOCKET`.

Leave `PUNKTFUNK_COMPOSITOR` unset: a pin turns off detection and session following. It accepts
`umbriel` if you need it. Every other option is in [Configuration](/docs/configuration).

## Start the host

Pick **Umbriel** in your display manager, or run `start-umbriel` from a TTY. From inside that
session:

```sh
systemctl --user enable --now punktfunk-host
journalctl --user -u punktfunk-host -f    # watch it start and print its fingerprint
```

Open [the web console](/docs/web-console) to pair a [client](/docs/clients). To serve Moonlight
too, see [What the unit starts](/docs/running-as-a-service#what-the-unit-starts). To restart the
host with Umbriel, see
[Restart the host with your desktop](/docs/running-as-a-service#restart-the-host-with-your-desktop).

## Headless session

Umbriel starts with no monitor plugged in. Set your display manager to log you in to the
**Umbriel** session automatically, and enable lingering so the host starts at boot:
`sudo loginctl enable-linger "$USER"`.

## Known limits

- Streams need a GPU encoder. The host captures Umbriel only straight from the compositor, never
  through a screen cast: see [below](#no-direct-capture).
- SDR only. HDR on Linux needs [gamescope](/docs/gamescope#hdr-on-gamescope) or
  [Hyprland](/docs/hyprland) — see [HDR](/docs/hdr#other-linux-desktops).
- The host sets no scale: a device's **Scale its screen at** setting doesn't apply. Set a scale in
  the output's [config section](#output-name).
- Saving an output change in Umbriel's config turns your monitors back on mid-stream: see
  [below](#config-save).

## Troubleshooting

### "find the Umbriel IPC socket (no UMBRIEL_SOCKET, no umbriel-*.sock)"

The host found no running Umbriel for its user: it started outside your Umbriel session, or
`PUNKTFUNK_COMPOSITOR` pins Umbriel while another desktop runs. Start the host from inside the
session, as above, and leave the pin unset.

### "The host can't stream this Umbriel session without a GPU encoder" [#no-direct-capture]

**Encoder** is set to **Software**, or **Direct capture** is off, and Umbriel has no screen cast
to fall back to. Set **Encoder** to **Auto** and turn **Direct capture** back on
([Configuration](/docs/configuration)). If **Auto** finds no GPU encoder, see
[GPU and driver](/docs/requirements#gpu-and-driver).

### "The host can't talk to this version of Umbriel" [#ipc-mismatch]

This Umbriel changed how programs talk to it, and your version of the host doesn't speak the new
way. Update Punktfunk on the host. If no Punktfunk update covers it yet, go back to the last
Umbriel build that streamed.

### My monitors came back on after I saved my Umbriel config [#config-save]

When you save a change to any `[output.*]` section, Umbriel applies its config to every output
again, which turns on the monitors that **Turn off** switched off. Change output sections while
nobody streams; the next stream switches the monitors off again.

More fixes in [Troubleshooting](/docs/troubleshooting).
