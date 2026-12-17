---
title: Updating the Host
description: See when a newer host is out, update it from the web console or with one command, and turn the check off.
---

The web console tells you when a newer host is out, and on most installs updates it for you.

## The Updates card

The top of **Host** in the [web console](/docs/web-console) shows the version you run and whether
it is current; **Check for update** checks right away. Once a newer release exists, the
**Updates** card opens below it. It shows the channel you follow, how the host was installed, and
either an **Update now** button or the way to update this install. The host checks a signed feed
on `git.unom.io` every six hours while the console is open or the status icon runs. Once a newer
release exists, the status icon's menu on Linux and Windows shows **Update to** and the version,
which opens this card; on a Mac the menu bar item says the version is available. The host also
fires `update.available` and `update.applied` on the
[event stream](/docs/host-events#the-event-stream).

The channel comes from the repository you installed from (on a Steam Deck, the branch
`~/punktfunk` follows), and the card never switches it — see [Release Channels](/docs/channels).

## Update now

| Install | Button |
|---|---|
| Windows installer | Always. |
| apt, dnf, zypper, Bazzite sysext, rpm-ostree layer | After a one-time opt-in: `sudo usermod -aG punktfunk-update $USER`, then restart the computer (logging out is not enough). rpm-ostree stages the update: reboot to finish. |
| Arch (pacman) | The same opt-in, plus `PACMAN_FULL_SYSUPGRADE=1` in `/etc/punktfunk/update.conf`: the button runs a full `pacman -Syu`. |
| Steam Deck on-device build | Always, except while **Reachable without logging in** is on: then run `update.sh --pull` in Konsole. It rebuilds on the Deck, which takes a while; the log is `~/.config/punktfunk/logs/update-steamos.log`. |
| Mac | No. The card links the new disk image instead. |
| Omarchy, NixOS, source builds, a sysext you built yourself | No. The card shows the command. |

The button asks for the console password and warns you if a stream is live, because updating ends
it. The host restarts at the end and the page reconnects by itself. On Linux the button runs your
package manager against its own signed repositories; it never picks a version.

On Windows every attempt writes `C:\ProgramData\punktfunk\logs\update-<version>.log` (open it from
an elevated PowerShell). If the new host keeps crashing at start, the service reinstalls the
previous version, says so in the card and writes `update-rollback-from-<version>.log`.

## From a paired client

Once a newer release exists, a paired client lists **Update host** with the host's
[power actions](/docs/host-power), on every install that has the **Update now** button above. It
does what the button does, and asks before it runs, because the host restarts and your stream
ends.

- The row appears only for a device with the **Manage host** grant, which Full control includes
  ([access levels](/docs/access-levels)).
- The host refuses while another device is streaming.
- Turning off **Console updates** removes the row too.

## Update by hand

| How you installed | Command |
|---|---|
| Windows installer | Run the newer `punktfunk-host-setup-<version>.exe` from the [releases page](https://git.unom.io/unom/punktfunk/releases), or `winget upgrade unom.PunktfunkHost` ([winget source](/docs/windows-host#winget), stable only) |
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
every enabled `/etc/yum.repos.d/punktfunk*.repo`, so enable only your channel's repo. If the box
also runs the sysext, the sysext wins: update that instead.

### Restart after a Linux package update

Every update restarts the running console, host and plugin runner for each signed-in user: apt,
dnf, zypper, pacman, a NixOS switch, **Update now**, the Windows installer,
`punktfunk-sysext update` and the Steam Deck script. A service you stopped stays stopped. A live
stream ends when the host restarts. A layered rpm-ostree install switches over at the reboot
instead.

A source build restarts by hand, console first:

```bash
systemctl --user restart punktfunk-web
systemctl --user restart punktfunk-host
systemctl --user try-restart punktfunk-scripting
```

A host left running on a replaced binary fails every new KDE desktop session with
`KWin does not expose zkde_screencast_unstable_v1 to this client` until it restarts.

### Bazzite sysext: channels, rollback and rebases

- `punktfunk-sysext status` shows the channel, the installed and the newest version.
- Switch channel: `sudo punktfunk-sysext install --channel canary` (or `stable`).
- Keep a build to go back to:

  ```sh
  sudo cp /var/lib/extensions/punktfunk.raw ~/punktfunk-known-good.raw   # before updating
  sudo punktfunk-sysext install --from-file ~/punktfunk-known-good.raw   # to go back
  ```

- After a Bazzite major rebase the old image refuses to load. A unit the install left in `/etc`
  fetches the image for the new base once the network is up, so the host is back a minute or two
  after the first boot. A host last updated before 0.47.0 lacks that unit: download the script
  again and update once:

  ```sh
  curl -fsSLO https://git.unom.io/unom/punktfunk/raw/branch/main/packaging/bazzite/punktfunk-sysext.sh
  sudo bash punktfunk-sysext.sh update
  ```

- `refusing to downgrade`: the feed's newest image is older than yours. Roll back on purpose with
  `sudo PUNKTFUNK_SYSEXT_ALLOW_DOWNGRADE=1 punktfunk-sysext update`, or the file you kept.
- The script checks the feed's signature with `gpg`. If it reports a bad signature, a foreign feed
  or an older serial, don't install: download the script again and retry.

## Turn the check off

Turn off **Check for updates** under **Host → System** (`PUNKTFUNK_UPDATE_CHECK=0` in
`host.env`). To keep the check but drop the button, turn off **Console updates** under
**Show advanced** (`PUNKTFUNK_UPDATE_APPLY=0`). The check contacts `git.unom.io`, which redirects
the download to Cloudflare R2.

## Troubleshooting

### The update feed hasn't changed in over 45 days

Checks work, but nothing new arrived. Usually there was no release. If the
[releases page](https://git.unom.io/unom/punktfunk/releases) lists a newer stable version than the
card, a proxy or DNS server between the host and `git.unom.io` serves old data. The releases page
lists stable releases only, so this comparison doesn't work on a canary host.

Anything else: [Troubleshooting](/docs/troubleshooting). The Linux and Windows apps offer their
own updates, with a [switch of their own](/docs/install-client#turn-the-check-off):
[Install a Client → Keeping a client up to date](/docs/install-client#keeping-a-client-up-to-date).
