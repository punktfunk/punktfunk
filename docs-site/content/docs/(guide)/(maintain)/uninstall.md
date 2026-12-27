---
title: Uninstall
description: Remove the Punktfunk host or an app from any system, and clear what stays behind.
---

Remove Punktfunk the way you installed it. Find your system here:

- **Linux host:** [Linux hosts](#linux-hosts), below.
- **Steam Deck or another SteamOS PC as the host:**
  [Uninstall a SteamOS host](/docs/uninstall-steamos).
- **Windows host:** [Uninstall the Windows host](/docs/uninstall-windows).
- **Mac host:** [macOS host → Uninstall](/docs/macos-host#uninstall).
- **The app, on any device:** [Uninstall the app](/docs/uninstall-client).
- **Plugins, on any host:** [Plugins and the script runner](#plugins-and-the-script-runner), before
  you remove the host.

Your settings and paired devices stay unless you ask for them to be deleted, so a reinstall picks up
where you left off. They are in `~/.config/punktfunk` on Linux and macOS, and in
`%ProgramData%\punktfunk` on Windows. To take them to another PC, see
[Back up or move a host](/docs/move-a-host).

## Linux hosts

The [guided installer](/docs/install#guided-install) also uninstalls. It covers apt, dnf, zypper,
pacman, the Bazzite sysext and the SteamOS build, and removes the Flatpak app too:

```sh
curl -fsSLO https://punktfunk.unom.io/install.sh
sh install.sh --uninstall
```

It asks whether to delete Punktfunk's data as well. In a script, `--delete-data` answers yes.
Deleting the data removes:

- your settings, paired devices, library and plugins;
- profiles with their own account, together with the games and saves in those accounts;
- emulators that Punktfunk installed. Their saves are elsewhere in your home folder and stay. An
  emulator installed as a Flatpak stays too.

A folder with a drive mounted inside it stays, and so do the groups, lingering and the firewall
ports from the steps below.

### Remove it by hand

If you use [Reachable without logging in](/docs/linux-seats) or profiles with their own desktop,
open **Profiles** in the console first. Remove those profiles, which deletes the accounts made for
them, and turn **Reachable without logging in** off.

1. Stop the services and turn them off. Otherwise they fail at every login once the program is gone:

   ```sh
   systemctl --user disable --now punktfunk-host punktfunk-web punktfunk-scripting
   ```

   Add `punktfunk-kde-session` if you set up the [headless KDE session](/docs/kde#headless-session).

2. Remove every Punktfunk package and the repository:

   | How you installed | Remove |
   |---|---|
   | Debian, Ubuntu (apt) | `sudo apt purge $(dpkg-query -W -f='${Package}\n' 'punktfunk*')`, then `sudo rm -f /etc/apt/sources.list.d/punktfunk.list /etc/apt/keyrings/punktfunk.asc && sudo apt update` |
   | Fedora (dnf) | `sudo dnf remove 'punktfunk*'`, then `sudo rm -f /etc/yum.repos.d/punktfunk.repo` |
   | openSUSE (zypper) | `sudo zypper remove 'punktfunk*'`, then `sudo rm -f /etc/zypp/repos.d/punktfunk.repo` |
   | Bazzite / Fedora Atomic, layered RPMs | `sudo rpm-ostree uninstall` with the Punktfunk packages `rpm-ostree status` lists, such as `punktfunk punktfunk-web`, then remove `/etc/yum.repos.d/punktfunk.repo` and reboot |
   | Bazzite sysext | [See below](#bazzite--fedora-atomic-systemd-sysext) |
   | Arch / CachyOS (pacman) | `sudo pacman -Rns $(pacman -Qq \| grep '^punktfunk')`, then delete the `[punktfunk]` (or `[punktfunk-canary]`) section from `/etc/pacman.conf` |
   | Omarchy | `punktfunk-omarchy remove` first, then as Arch |
   | Steam Deck on-device build | [Uninstall a SteamOS host](/docs/uninstall-steamos) |
   | NixOS | [See below](#nixos) |

3. To delete your settings and everything else that stays behind, run the commands below. They also
   delete the emulators that Punktfunk installed, but not those emulators' saves.
   `/var/lib/punktfunk` holds the homes of seats and their shared games folder. If a drive is mounted
   inside it, unmount the drive first.

   ```sh
   rm -rf ~/.config/punktfunk ~/.config/systemd/user/punktfunk-*.service.d
   rm -rf ~/.local/share/punktfunk ~/.local/state/punktfunk ~/.cache/punktfunk
   rm -f ~/.config/autostart/io.unom.punktfunk.tray.desktop
   sudo rm -rf /var/lib/punktfunk /var/lib/punktfunk-seats /var/lib/punktfunk-update
   sudo groupdel punktfunk-update
   sudo groupdel punktfunk-door
   sudo gpasswd -d "$USER" punktfunk; sudo groupdel punktfunk
   sudo loginctl disable-linger "$USER"      # only if nothing else needs it
   ```

   Don't keep the `punktfunk` group: its members can attach emulated USB devices. If **Reachable
   without logging in** was ever on, run `sudo userdel punktfunk` first. Otherwise
   `groupdel punktfunk-door` refuses, because it is the `punktfunk` user's primary group.
   Seats leave a `punktfunk-games` group: `sudo groupdel punktfunk-games`.

4. Close the firewall ports you opened:

   | Firewall | Close |
   |---|---|
   | ufw | `sudo ufw delete allow punktfunk-native`, and `punktfunk-gamestream` / `punktfunk-web` if you allowed them |
   | firewalld | `sudo firewall-cmd --permanent --remove-service=punktfunk-native` (and the other two), then `sudo firewall-cmd --reload` |

   If setup moved the management port because Sunshine runs on the same PC, also remove
   `47991/tcp`.

On Arch you can drop the repository key too:
`sudo pacman-key --delete E0CA04465C99C936E0B0C6510A317015A34DDD69`.

### Bazzite / Fedora Atomic (systemd-sysext)

Stop the services (step 1) before you remove Punktfunk:

```sh
sudo punktfunk-sysext remove
```

`remove` deletes the image, `/etc/punktfunk-sysext.conf` and the SELinux modules the install may
have added. It also deletes the gamescope session drop-in, `/etc/modules-load.d/punktfunk.conf`
and `/etc/udev/rules.d/60-punktfunk.rules`, unless you edited them. Then do steps 3 and 4.

### SteamOS / Steam Deck host (on-device build)

`sh install.sh --uninstall` removes the on-device build too: see
[Uninstall a SteamOS host](/docs/uninstall-steamos).

### NixOS

Remove what you declared: the `services.punktfunk.*` options, `punktfunk.nixosModules.default` and
the `punktfunk` flake input. Then `sudo nixos-rebuild switch`. The unit, udev rules, tuning,
firewall ports and group memberships go with the generation; store paths stay until you
garbage-collect, and `~/.config/punktfunk` stays regardless.

## Plugins and the script runner

Plugins are in the host's settings folder, so they stay when you remove the host. Remove them first,
or delete the folder afterward:

```sh
punktfunk-host plugins list             # what's installed
punktfunk-host plugins remove <name>    # uninstall one
punktfunk-host plugins disable          # stop and disable the runner
```

On Windows, run these in a PowerShell opened as administrator. `plugins remove` leaves each plugin's
settings in `plugin-state/<plugin>/`, including any API keys you entered. Deleting the settings
folder removes them. The plugin runner goes together with the host.

## Removing the pairing, not the software

- **On the host:** unpair the device in the [web console](/docs/web-console). It can't connect any
  more from that moment.
- **On a Linux or Windows client:** `punktfunk hosts forget <host>` drops one saved host;
  `punktfunk reset` drops all of them and the stream settings but keeps the client's identity.
  The Linux desktop app also takes `punktfunk-client --forget-host <fingerprint|host[:port]>`.

More about paired devices: [Pairing](/docs/pairing).
