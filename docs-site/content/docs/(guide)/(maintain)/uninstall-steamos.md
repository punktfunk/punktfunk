---
title: Uninstalling a SteamOS Host
description: Remove the host you built on a Steam Deck or another SteamOS box — the services, the build container, the files under your home and the root-owned tuning.
---

Remove a Punktfunk host you built on a Steam Deck or another SteamOS box, including the files that
would otherwise survive every SteamOS update.

## SteamOS / Steam Deck host (on-device build)

In Konsole, fetch the installer and run it with `--uninstall`:

```sh
curl -fsSLO https://punktfunk.unom.io/install.sh
sh install.sh --uninstall
```

It turns the services off and runs `scripts/steamdeck/uninstall.sh` from your checkout in
`~/punktfunk`, which asks for your password once. That removes:

- the user services and the build container (about 1 GB);
- the programs, launchers, tray and icons the build put under your home;
- `/opt/punktfunk`, [Reachable without logging in](/docs/profiles#on-linux) with its services, and
  the system files the installer put in `/etc`, including the one that keeps the others through
  every SteamOS update.

A file in `/etc` that you edited stays, and the run names it. The installer asks whether to delete
Punktfunk's data as well; `--delete-data` answers yes in a script. That also deletes every seat's
home and the shared games folder.

These stay:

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
