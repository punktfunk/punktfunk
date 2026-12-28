---
title: Update the host
description: Update the Punktfunk host from the web console or with one command, and turn the update check off.
---

The web console tells you when a newer host is out, and on most systems it installs the update for you.
To update the app on the device you play on, see [Update the app](/docs/update-client).

Host and app don't need the same version, so you can update one device at a time. The safe order is
the host first. Paired devices stay paired.

The step to 1.0.0 has two limits. A device whose key is shown in amber on the **Devices** page can't
connect to a 1.0.0 host: [move it to the new key](/docs/pairing#move-a-device-to-the-new-key) before you
update the host. And an app on 1.0.0 needs a host on 0.49.0 or newer.

An update keeps your settings, library and console password. If you want a copy of them first, see
[Back up or move a host](/docs/move-a-host).

## The Updates card

Open **Host** in the [web console](/docs/web-console). The top shows the version you run and whether
it is the newest. **Check for update** looks right away.

When a newer version is out, the **Updates** card opens below. It has an **Update now** button, or it
says how to update this host. The status icon tells you too: its menu shows **Update to** and the
version on Linux and Windows, and the menu bar item says so on a Mac.

The host looks for updates every six hours while the console is open or the status icon runs. It asks
`git.unom.io` for a signed list of versions.

The host stays on the [release channel](/docs/channels) you installed it from, stable or canary. The
card shows which one that is, and never switches it.

## Update now

The button asks for the console password. If a stream is running, it warns you, because the update ends
it. The host restarts at the end, and the page comes back by itself.

| How you installed | Does the button work? |
|---|---|
| Windows installer | Yes. |
| apt, dnf, zypper, Bazzite sysext, layered RPMs | Yes, once you have [allowed it](#allow-the-button-on-linux). With layered RPMs, restart the PC to finish. |
| Arch (pacman) | Yes, once you have [allowed it](#allow-the-button-on-linux) with one more line. |
| Steam Deck on-device build | Yes, except while **Reachable without logging in** is on. Then run `bash ~/punktfunk/scripts/steamdeck/update.sh --pull` in Konsole. The Deck builds the new version itself, which takes a while. |
| Mac | No. The card links the new disk image instead. |
| Omarchy, NixOS, source builds, a sysext you built yourself | No. The card shows the command. |

### Allow the button on Linux

Add your user to the group that may update the host, then restart the PC. Logging out isn't enough.

```sh
sudo usermod -aG punktfunk-update $USER
```

On Arch, also put `PACMAN_FULL_SYSUPGRADE=1` in `/etc/punktfunk/update.conf`. The button then updates
the whole system with `pacman -Syu`, because Arch doesn't support updating a single package.

### If the update didn't work

- **Windows:** if the new host keeps crashing at start, the service goes back to the previous version
  and says so in the card. The logs are `update-<version>.log` and
  `update-rollback-from-<version>.log` in `C:\ProgramData\punktfunk\logs`. Open them as administrator.
- **Steam Deck:** the log is `~/.config/punktfunk/logs/update-steamos.log`.

## From a paired client

A device you play on can update the host too. When a newer version is out, **Update host** appears
with the host's [power actions](/docs/host-power) in the app, wherever the **Update now** button works.
It asks before it runs, because the host restarts and your stream ends.

- Only a device that may **Manage host** sees it. **Full control** includes that
  ([Access levels](/docs/access-levels)).
- The host refuses while another device is streaming.
- Turning off **Console updates** removes the row too.

## Update by hand

| How you installed | Command |
|---|---|
| Windows installer | Run the newer `punktfunk-host-setup-<version>.exe` from the [releases page](https://git.unom.io/unom/punktfunk/releases) and click **Update**, or `winget upgrade unom.PunktfunkHost` ([winget source](/docs/windows-host#winget), stable only) |
| Mac | Quit the host, download the new disk image and drag **Punktfunk Host** into **Applications** ([macOS host](/docs/macos-host)) |
| Debian, Ubuntu (apt) | `sudo apt update && sudo apt install --only-upgrade $(dpkg-query -W -f='${Package}\n' 'punktfunk*')` |
| Fedora (dnf) | `sudo dnf upgrade --refresh 'punktfunk*'` |
| openSUSE (zypper) | `sudo zypper refresh && sudo zypper update 'punktfunk*'` |
| Bazzite sysext | `sudo punktfunk-sysext update` |
| A sysext you built | Build the new package, run `packaging/arch/build-sysext.sh` on it again, copy the image to `/var/lib/extensions/`, then `sudo systemd-sysext refresh` |
| Bazzite / Fedora Atomic, layered RPMs | `sudo /usr/share/punktfunk/update-punktfunk.sh`, then reboot |
| Arch / CachyOS (pacman) | `sudo pacman -Syu` |
| Omarchy | `omarchy update` |
| Steam Deck on-device build | `bash ~/punktfunk/scripts/steamdeck/update.sh --pull` |
| NixOS (flake) | `nix flake update punktfunk` in your flake directory, then rebuild |

On a layered install, `rpm-ostree upgrade` alone reports no updates while the base image hasn't
changed; the script checks just the Punktfunk packages again. It takes the newest version from
every enabled `/etc/yum.repos.d/punktfunk*.repo`, so enable only your channel's repo. If the PC also
has the sysext, that is the one that runs, so update the sysext instead.

### Restart after a Linux package update

Every update restarts the host, the console and the plugin runner by itself, and ends a running
stream. A service you stopped stays stopped. With layered RPMs the new version starts after you
restart the PC.

A source build restarts by hand, console first:

```bash
systemctl --user restart punktfunk-web
systemctl --user restart punktfunk-host
systemctl --user try-restart punktfunk-scripting
```

Until you do, KDE streams have no picture, and the host log says
`KWin does not expose zkde_screencast_unstable_v1 to this client`.

### Bazzite sysext: channels, rollback and rebases

- `punktfunk-sysext status` shows the channel, the installed and the newest version.
- Switch channel: `sudo punktfunk-sysext install --channel canary` (or `stable`).
- Keep a build to go back to:

  ```sh
  sudo cp /var/lib/extensions/punktfunk.raw ~/punktfunk-known-good.raw   # before updating
  sudo punktfunk-sysext install --from-file ~/punktfunk-known-good.raw   # to go back
  ```

- After Bazzite moves to a new Fedora version, the old image no longer loads. Punktfunk downloads the
  right one by itself, so the host is back a minute or two after the first start. A host last updated
  before 0.47.0 can't do that yet. Download the script again and update once:

  ```sh
  curl -fsSLO https://git.unom.io/unom/punktfunk/raw/branch/main/packaging/bazzite/punktfunk-sysext.sh
  sudo bash punktfunk-sysext.sh update
  ```

- `refusing to downgrade`: the newest image on your channel is older than yours. If you do want the
  older one, run `sudo PUNKTFUNK_SYSEXT_ALLOW_DOWNGRADE=1 punktfunk-sysext update`, or use the file you
  kept.
- The script checks the signature of what it downloads. If it reports a bad signature, a foreign feed
  or an older serial, don't install. Download the script again and retry.

## Turn the check off

Turn off **Check for updates** under **Host → System** (`PUNKTFUNK_UPDATE_CHECK=0` in
`host.env`). To keep the check but remove the button, turn off **Console updates** under
**Show advanced** (`PUNKTFUNK_UPDATE_APPLY=0`). The check contacts `git.unom.io`, which sends the
download on to Cloudflare R2.

## Troubleshooting

### The update feed hasn't changed in over 45 days

The check works, but it found nothing new. Usually there was no release. If the
[releases page](https://git.unom.io/unom/punktfunk/releases) lists a newer stable version than the
card, a proxy or DNS server between the host and `git.unom.io` serves old data. The releases page
lists stable versions only, so you can't compare a canary host this way.

Anything else: [Troubleshooting](/docs/troubleshooting).
