---
title: Requirements
description: What a Punktfunk host needs — system, desktop, graphics card and network.
---

Check your host against this list before you install. What each combination can do, feature by
feature, is in the [Support matrix](/docs/support-matrix).

## Systems [#the-floor-for-a-working-host]

| System | Oldest version that works |
|---|---|
| [Ubuntu](/docs/ubuntu) | 26.04 or newer |
| [Pop!_OS](/docs/cosmic) | 26.04 or newer, for games only |
| [Debian](/docs/debian) | 13 or newer, including LMDE 7 |
| [Fedora](/docs/fedora) | 43, 44 or 45 |
| [Arch](/docs/arch), CachyOS | current |
| [Bazzite](/docs/bazzite), Fedora Atomic | current Bazzite; Fedora Atomic 43 or newer |
| [SteamOS](/docs/steamos-host) | SteamOS 3 |
| [NixOS](/docs/nixos) | 24.11 or newer, `x86_64-linux` |
| [Windows](/docs/windows-host) | Windows 11 22H2 (build 22621) or newer, x64. Windows 10 isn't supported |
| [macOS](/docs/macos-host) | macOS 15 or newer, on a Mac with Apple silicon |

On Linux, the desktop has to be new enough too: see [Desktop](#desktop).

- **Ubuntu 24.04 and Pop!_OS 24.04:** the host installs but can't stream, because their KDE and GNOME
  are too old and there is no gamescope for them.
- **Debian 12:** the host doesn't install.

### Cinnamon, Linux Mint and LMDE

**Cinnamon can't stream its desktop**, because it can't create the extra screen a stream needs. A
computer with Cinnamon can still stream games: the host runs each game in gamescope, the program
Steam's Game Mode runs in. To stream a desktop, log into a GNOME or Sway session instead.

| Edition | Base | Can it host? |
|---|---|---|
| **LMDE 7** | Debian 13 | ✅ Games through gamescope ([Debian](/docs/debian#cinnamon-linux-mint-and-lmde)) |
| **Linux Mint 22.x** | Ubuntu 24.04 | ❌ No gamescope, and its KDE and GNOME are too old |
| **Linux Mint 23** | Ubuntu 26.04 | ✅ Games through gamescope |

## Desktop

This applies to Linux only. The host streams a **Wayland** desktop you log into. If yours runs on
X11, pick the Wayland session on the login screen.

Without a desktop, the host can start games in gamescope. On a computer that starts without any
desktop, set `PUNKTFUNK_COMPOSITOR=gamescope` in
[`host.env`](/docs/configuration), or set up a
[desktop that starts without a monitor](/docs/running-as-a-service#a-headless-always-on-host).

| Desktop | Oldest version that works |
|---|---|
| [KDE Plasma](/docs/kde) | Plasma 6. More than 60 Hz needs KWin 6.6; a session without a monitor needs KWin 6.5.6 |
| [GNOME](/docs/gnome) | GNOME 48 |
| [Sway](/docs/sway), scroll | sway 1.8 |
| [Hyprland](/docs/hyprland) | Any version, with `xdg-desktop-portal-hyprland` installed |
| [niri](/docs/niri) | The [biri](/docs/niri#get-biri) fork, built 2026-09-04 or later; stock niri can't host |
| [Umbriel](/docs/umbriel) | Built 2026-09-28 or later. Needs a graphics card that encodes video |
| [mango](/docs/mango) | 0.17.1. Needs a graphics card that encodes video |
| [Aqueous](/docs/aqueous) | 1.8.0. Needs a graphics card that encodes video |
| [Omarchy](/docs/omarchy) | Omarchy 4.0 |
| [gamescope](/docs/gamescope) | 3.16.22; 3.16.23 for the Steam overlay; HDR needs `punktfunk-gamescope` |
| [COSMIC](/docs/cosmic) | Games only, through gamescope |
| Cinnamon | Games only, through gamescope ([above](#cinnamon-linux-mint-and-lmde)) |

On Hyprland with `ecosystem.enforce_permissions` turned on, the host needs a permission rule, or
the stream shows black frames with no error: [Hyprland](/docs/hyprland#permission-system).

## Graphics card and driver [#gpu-and-driver]

The host turns each picture into video on the graphics card (GPU). The part that does this is the
card's **encoder**.

- **Windows:** any card with a hardware encoder: [Windows](/docs/windows-host#what-you-need).
- **Mac:** the encoder is built in.
- **Linux:** your system's install page names the driver packages for this table.

| Card in a Linux host | Encoder | You need |
|---|---|---|
| NVIDIA | NVENC | Driver 535 or newer with its GL/EGL userspace, and `nvidia-drm modeset=1` |
| AMD | Vulkan Video (HEVC, AV1), VAAPI (H.264 and fallback) | Current Mesa with its Vulkan driver, and the VAAPI driver |
| Intel | VAAPI (H.264, HEVC), Vulkan Video (AV1) | Current Mesa with its Vulkan driver, and Intel's VAAPI driver (`intel-media-driver`) |
| None | Software H.264 | `PUNKTFUNK_ENCODER=software` in `host.env`. It works, but it is slow and loads the processor |

**Intel, 11th generation (Tiger Lake, Rocket Lake) and older, on Linux:** the card's own video
hardware works only with the HuC firmware, which these processors don't load by default. Without it,
encoding slows your game down. Add `i915.enable_guc=2` to the kernel command line and restart;
`sudo dmesg | grep -i huc` then says it is authenticated.

HDR on Linux needs gamescope with `punktfunk-gamescope`, Hyprland with Punktfunk's capture plugin,
or GNOME 50 mirroring a real HDR monitor: [HDR](/docs/hdr).

## Two graphics cards

A laptop, or a desktop whose processor has graphics of its own, has two cards. The host picks one for
each stream. To choose it yourself, open **Host** → **Video** → **GPUs** in the
[web console](/docs/web-console) and pick a card instead of **Automatic**. The change applies to the
next stream, and the row shows which card is in use.

| Host | With **Automatic** | When you pick a card |
|---|---|---|
| Windows | The card with the most video memory | That card |
| Linux, streaming the desktop you are logged into | The card the desktop draws on | The desktop's card is still used. To change it, change the card in the desktop's settings or in the computer's firmware (BIOS) |
| Linux, Game Mode or a game on a screen of its own | The card the desktop draws on, else the one the computer starts on | That card |

`PUNKTFUNK_RENDER_ADAPTER` (Windows) and `PUNKTFUNK_RENDER_NODE` (Linux) in
[`host.env`](/docs/configuration#core) choose a card without the console. A card picked in the
console wins.

- **"The chosen GPU … isn't available":** the card you picked is gone or turned off, so the host uses
  the one it would pick itself. Pick another card, or **Automatic**.
- **The health check "Graphics card for streams" warns** that the last stream copied each frame
  through the processor. This happens on Linux when one card draws the picture and the other one
  encodes it, or when the desktop doesn't say which card it draws on. The stream works, with a
  little more delay. To avoid the delay, let the desktop or the game run on the card that encodes.

## Network

Put the host and the device on the same network. A network cable or fast Wi-Fi works best. To play
from somewhere else, connect the two with a VPN: [Away from home](/docs/away-from-home). Which ports
have to be open is under [Ports & firewall](/docs/ports).

To let a friend in from outside, send them [an invite](/docs/friends-over-the-internet) instead of
opening a port on your router. Both networks, yours and your friend's, need this for an invite:

- **IPv4 and an ordinary home router.** Some mobile carriers, hotels and campuses don't allow the
  direct connection.
- **Outgoing UDP.** A firewall that limits outgoing traffic must let it through, to port 9770 of the
  invite server and to the other end.

## A device to play on

Anything the [app](/docs/install-client) runs on, or a web browser.
