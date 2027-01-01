---
title: Release channels
description: Choose between tested releases and the newest builds, switch between them, or go back to an older version.
---

Choose which versions a host or app gets: finished releases, or every new build.

- **Stable** gets each release, once it is finished. Every install guide uses it, and it is the right
  choice for most people.
- **Canary** gets each change as soon as it is built. It is sometimes broken, so use it on a PC where
  that doesn't matter.

You choose per device. A stable install never picks up a canary build by itself. Canary is always one
minor version ahead of stable, so going back to stable means installing an older version. The console's
**Updates** card shows the channel of the host ([Updating](/docs/updating)).

## Subscribe

To move a host that is already installed, use the commands under
[Switch an installed host](#switch-an-installed-box-between-channels). This table shows where each
channel lives. `…` stands for `https://git.unom.io/api/packages/unom`.

| Platform | Canary | Stable |
|---|---|---|
| **apt** | `canary main` at the end of the line in `/etc/apt/sources.list.d/punktfunk.list` | `stable main` |
| **dnf / rpm-ostree** | baseurl ending in `-canary`: `…/rpm/fedora-44-canary`, `…/rpm/fedora-45-canary`, or `…/rpm/bazzite-canary` on Fedora 43 and Bazzite | the same without `-canary` |
| **zypper** | baseurl `…/rpm/opensuse-tumbleweed-canary` | `…/rpm/opensuse-tumbleweed` |
| **Bazzite sysext** | `sudo punktfunk-sysext install --channel canary` | `sudo punktfunk-sysext install` |
| **pacman** | a `[punktfunk-canary]` section in `/etc/pacman.conf` | `[punktfunk]` |
| **Flatpak client** | `https://flatpak.unom.io/io.unom.punktfunk.canary.flatpakref` | `…/io.unom.punktfunk.flatpakref` |
| **NixOS** | flake input `git+https://git.unom.io/unom/punktfunk?ref=nix-canary`, built nightly | `?ref=nix-stable` |
| **Decky plugin** | `https://unom.io/pf-decky-canary` | `https://unom.io/pf-decky` |
| **SteamOS on-device build** | `~/punktfunk` on the `main` branch | `~/punktfunk` on the `stable` branch |
| **Windows host and client** | `canary/` in the download URL, e.g. `…/generic/punktfunk-host-windows/canary/punktfunk-host-setup.exe` | `latest/` in the URL, the releases page, or winget |
| **Mac host** | `…/generic/punktfunk-host-macos/canary/Punktfunk-Host.dmg` | `…/generic/punktfunk-host-macos/latest/Punktfunk-Host.dmg` |
| **Android** | Google Play open testing, or `…/generic/punktfunk-android/canary/punktfunk-android.apk` | [Google Play](https://play.google.com/store/apps/details?id=io.unom.punktfunk), the [Amazon Appstore](https://punktfunk.unom.io/dl/android-amazon) for Fire TV, or `latest/` |
| **Apple** | TestFlight | [App Store](https://apps.apple.com/app/id6779991756); for the Mac also the [disk image](https://git.unom.io/api/packages/unom/generic/punktfunk-client-macos/latest/Punktfunk.dmg) |

The [releases page](https://git.unom.io/unom/punktfunk/releases) and winget carry stable only.

## Go back to an older version, or stay on one [#pin-a-version-or-roll-back]

Put the version you want in place of `<version>`. The
[releases page](https://git.unom.io/unom/punktfunk/releases) lists the stable ones, and some rows have a
command that lists what your system can install.

| How you installed | What to do |
|---|---|
| **apt** | `apt-cache madison punktfunk-host` lists versions; `sudo apt install punktfunk-host=<version>`. `sudo apt-mark hold punktfunk-host` stays there, `apt-mark unhold` resumes. |
| **dnf** | `sudo dnf --showduplicates list punktfunk` lists versions; `sudo dnf install punktfunk-<version>` or `sudo dnf downgrade punktfunk`. |
| **zypper** | `zypper search -s punktfunk` lists versions; `sudo zypper install --oldpackage punktfunk-<version>`. `sudo zypper addlock punktfunk` stays there, `removelock` resumes. |
| **pacman** | `sudo pacman -U /var/cache/pacman/pkg/punktfunk-host-<version>-x86_64.pkg.tar.zst`, then `IgnorePkg = punktfunk-host` in `/etc/pacman.conf` so `-Syu` leaves it. |
| **Bazzite sysext** | `punktfunk-sysext status` prints the feed URL; download `punktfunk-<version>-x86-64.raw` from it and `sudo punktfunk-sysext install --from-file punktfunk-<version>-x86-64.raw`. |
| **Windows installer** | Run the older `punktfunk-host-setup-<version>.exe` over the current install. |
| **winget** | `winget install unom.PunktfunkHost --version <x.y.z>`, or `unom.PunktfunkClient` |
| **Decky plugin** | Install from URL: `…/generic/punktfunk-decky/<version>/punktfunk.zip`. |
| **SteamOS on-device build** | `git -C ~/punktfunk checkout v<x.y.z>`, then `bash ~/punktfunk/scripts/steamdeck/update.sh`. Updates stop until you switch back to a branch. |
| **NixOS** | `sudo nixos-rebuild switch --rollback`, or set the flake input to a `v<x.y.z>` tag and rebuild. |

Your settings, console password and paired devices stay, in both directions. One limit is the
[new key](/docs/pairing#move-a-device-to-the-new-key) of paired devices. A device on the new key has to
pair again with a host older than 0.49, and a device on the old key has to pair again with a host on
1.0.0 or newer.

## Switch an installed host between channels [#switch-an-installed-box-between-channels]

On a Linux host the guided installer switches either way, and asks before it moves:

```sh
curl -fsSLO https://punktfunk.unom.io/install.sh
sh install.sh --channel canary    # or: --channel stable
```

Without `--channel` it stays on the channel the host already has. On a Steam Deck, the plugin
switches itself and the Flatpak app ([Updating](/docs/steam-deck#updating)). By hand:

```sh
# apt
sudo sed -i 's/ stable main/ canary main/' /etc/apt/sources.list.d/punktfunk.list
sudo apt update && sudo apt upgrade

# dnf (Fedora): add -canary to the end of the baseurl line
sudo sed -i '/^baseurl=/s/$/-canary/' /etc/yum.repos.d/punktfunk.repo
sudo dnf upgrade punktfunk punktfunk-web punktfunk-scripting

# zypper (openSUSE Tumbleweed): --from also installs an older version, for the way back to stable
sudo sed -i '/^baseurl=/s/$/-canary/' /etc/zypp/repos.d/punktfunk.repo
sudo zypper refresh punktfunk && sudo zypper dist-upgrade --from punktfunk

# rpm-ostree layer (Bazzite / Fedora Atomic)
sudo sed -i '/^baseurl=/s/$/-canary/' /etc/yum.repos.d/punktfunk.repo
sudo /usr/share/punktfunk/update-punktfunk.sh

# pacman: rename the section, then -Sy and -S (-Syu never installs an older version)
sudo sed -i 's/^\[punktfunk\]$/[punktfunk-canary]/' /etc/pacman.conf
sudo pacman -Sy && sudo pacman -S punktfunk-host punktfunk-web punktfunk-scripting

# Bazzite sysext
sudo punktfunk-sysext install --channel canary

# SteamOS on-device build: follow main, then rebuild
git -C ~/punktfunk fetch && git -C ~/punktfunk switch main
bash ~/punktfunk/scripts/steamdeck/update.sh --pull

# Flatpak client
flatpak install --user https://flatpak.unom.io/io.unom.punktfunk.canary.flatpakref

# NixOS: change ?ref=nix-stable to ?ref=nix-canary on the flake input, then
nix flake update punktfunk && sudo nixos-rebuild switch
```

To go back to stable, undo the same edit. Then tell the package manager to install the older version:

| System | Undo the edit | Install the older version |
|---|---|---|
| **apt** | `canary main` back to `stable main` | `sudo apt install --allow-downgrades punktfunk-host=<version>`, with a version from `apt-cache madison punktfunk-host` |
| **dnf** | `sudo sed -i '/^baseurl=/s/-canary$//' /etc/yum.repos.d/punktfunk.repo` | `sudo dnf distro-sync punktfunk punktfunk-web punktfunk-scripting` |
| **zypper** | The same `sed` line on `/etc/zypp/repos.d/punktfunk.repo` | The same `zypper` line as above |
| **rpm-ostree layer** | The same `sed` line as dnf | The same script as above |
| **pacman** | `[punktfunk-canary]` back to `[punktfunk]` | The same `pacman` line as above |
| **Bazzite sysext** | Nothing | `sudo punktfunk-sysext install --channel stable` |
| **SteamOS on-device build** | `git -C ~/punktfunk switch stable` | The same script as above |

Cutting a release is on [Releasing](/docs/developers/releasing).
