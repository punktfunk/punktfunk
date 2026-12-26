---
title: Requirements
description: What a Punktfunk host needs — system, desktop, GPU and network.
---

Check your host against this list before you install. What each combination can do, feature by
feature, is in the [Support matrix](/docs/support-matrix).

## The floor for a working host

| System | Floor |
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

On Linux the desktop sets the floor, not the package. **Ubuntu 24.04**, and Pop!_OS 24.04 built on
it, install `punktfunk-host` but can't stream: KWin 5.27 and GNOME 46 are below the
[desktop floors](#desktop), COSMIC can't stream its desktop, and there is no gamescope for them.
**Debian 12** is below the package's glibc (2.39).

### Cinnamon, Linux Mint and LMDE

**Cinnamon can't stream its desktop.** Its compositor, Muffin, can't create a virtual display, and
no setting changes that. A Cinnamon box can still stream games through a headless gamescope, or
you can log into a GNOME or Sway session instead.

| Edition | Base | Can it host? |
|---|---|---|
| **LMDE 7** | Debian 13 | ✅ Games through gamescope ([Debian](/docs/debian#cinnamon-linux-mint-and-lmde)) |
| **Linux Mint 22.x** | Ubuntu 24.04 | ❌ No gamescope, and its KWin and GNOME are below the floors |
| **Linux Mint 23** | Ubuntu 26.04 | ✅ Games through gamescope |

## Desktop

On Linux, the host needs a **Wayland** session: a desktop you log into, a
[headless session](/docs/running-as-a-service), or none at all with gamescope, which the host
starts for each client. On a box that boots to no session, set `PUNKTFUNK_COMPOSITOR=gamescope` in
`host.env`.

| Desktop | Floor |
|---|---|
| [KDE Plasma](/docs/kde) | Plasma 6. Above 60 Hz needs KWin 6.6; the headless session needs KWin 6.5.6 |
| [GNOME](/docs/gnome) | GNOME 48 |
| [Sway](/docs/sway), scroll | sway 1.8 |
| [Hyprland](/docs/hyprland) | Any version, with `xdg-desktop-portal-hyprland` installed |
| [niri](/docs/niri) | The [biri](/docs/niri#get-biri) fork, built 2026-09-04 or later; stock niri can't host |
| [Umbriel](/docs/umbriel) | Built 2026-09-28 or later; streams need a GPU encoder |
| [Omarchy](/docs/omarchy) | Omarchy 4.0 |
| [gamescope](/docs/gamescope) | 3.16.22; 3.16.23 for the Steam overlay; HDR needs `punktfunk-gamescope` |
| [COSMIC](/docs/cosmic) | Games only, through gamescope |
| Cinnamon | Can't host ([above](#cinnamon-linux-mint-and-lmde)) |

On Hyprland with `ecosystem.enforce_permissions` turned on, the host needs a permission rule, or
the stream shows black frames with no error: [Hyprland](/docs/hyprland#permission-system).

## GPU and driver

On Linux:

| GPU | Encoder | You need |
|---|---|---|
| NVIDIA | NVENC | Driver 535 or newer with its GL/EGL userspace, and `nvidia-drm modeset=1` |
| AMD | Vulkan Video (HEVC, AV1), VAAPI (H.264 and fallback) | Current Mesa with its Vulkan driver, and the VAAPI driver |
| Intel | VAAPI (H.264, HEVC), Vulkan Video (AV1) | Current Mesa with its Vulkan driver, and Intel's VAAPI driver (`intel-media-driver`) |
| None | Software H.264 | `PUNKTFUNK_ENCODER=software`, a fallback rather than a daily driver |

Your distro's install page names the driver packages to install. Intel encodes on its video engine
only with the HuC firmware loaded; without it, encoding borrows the GPU your game renders on. Tiger
Lake, Rocket Lake and older don't load it by default: add `i915.enable_guc=2` to the kernel command
line, and `dmesg | grep -i huc` then reports it authenticated. GeForce cards cap how many NVENC
sessions run at once, which matters only when many devices stream together.

A Windows host needs a GPU with a hardware encoder: [Windows](/docs/windows-host#what-you-need). A
Mac uses its built-in encoder: [macOS](/docs/macos-host#what-you-need).

HDR on Linux needs gamescope with `punktfunk-gamescope`, Hyprland with Punktfunk's capture plugin,
or GNOME 50 mirroring a real HDR monitor: [HDR](/docs/hdr).

## Network

Put the host and client on the same network: your LAN, or a VPN that joins them. Wired or fast
Wi-Fi works best. Ports: [Ports & firewall](/docs/ports).

Don't port-forward the host to let a friend in from outside; send them
[an invite](/docs/friends-over-the-internet). An invite needs this from both networks, the host's
and the friend's:

- **IPv4 and an ordinary home router.** No port to open. Some mobile carriers, hotels and campuses
  don't allow the direct path.
- **Outgoing UDP.** A firewall that limits outgoing traffic must let it through, to port 9770 of the
  invite server and to the other end.

## A client

Something to stream *to*: [Install a Client](/docs/install-client).
