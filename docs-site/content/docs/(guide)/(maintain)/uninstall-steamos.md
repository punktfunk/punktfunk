---
title: Uninstall a SteamOS host
description: Remove the Punktfunk host from a Steam Deck or another SteamOS PC.
---

Remove the Punktfunk host from a Steam Deck or another SteamOS PC. To remove only the app you play
with, see [Uninstall the app](/docs/uninstall-client).

## SteamOS / Steam Deck host (on-device build)

In Konsole, fetch the installer and run it with `--uninstall`:

```sh
curl -fsSLO https://punktfunk.unom.io/install.sh
sh install.sh --uninstall
```

It asks for your password once, and whether to delete Punktfunk's data as well. **Deleting the data
also deletes every [seat](/docs/linux-seats) with its games and saves, and the games folder that seats
share.** In a script, `--delete-data` answers yes.

This removes:

- the host with its services, programs, icons and status icon;
- the container it was built in, about 1 GB;
- [Reachable without logging in](/docs/linux-seats) with its services;
- the system files the installer put in `/etc` and `/opt/punktfunk`. A file in `/etc` that you edited
  stays, and the uninstaller names it.

## What stays behind

You can leave these alone, or remove them:

- The source checkout and its build: `rm -rf ~/punktfunk`. The build container shares your home,
  so `~/.cargo`, `~/.rustup` and `~/.bun` are there too. Delete them only if nothing else of yours
  uses Rust or bun.
- Lingering: `sudo loginctl disable-linger "$USER"`, if nothing else on the Deck needs it.
- A seat's account, if one is still there: `getent passwd | grep punktfunk-seat=` lists them for
  `sudo userdel`, and `sudo userdel punktfunk` removes the account that serves the console before
  anyone logs in. Then drop the groups:
  `sudo groupdel punktfunk-door; sudo groupdel punktfunk-update; sudo groupdel punktfunk-games`.
- Without `--delete-data`, your settings:
  `rm -rf ~/.config/punktfunk ~/.local/share/punktfunk ~/.local/state/punktfunk ~/.cache/punktfunk`.
- Your membership of the `punktfunk` group: `sudo gpasswd -d "$USER" punktfunk; sudo groupdel
  punktfunk`. If you had no KDE Remote Desktop permission before, the installer added
  `~/.local/share/flatpak/db/kde-authorized`; delete it if nothing else relies on it. Your `input`
  group membership is harmless to keep.
