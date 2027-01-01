---
title: Update the app
description: How to get the newest Punktfunk app on each device, and how the Windows and Linux apps update themselves.
---

Bring the Punktfunk app on your device up to date. Your saved hosts, pairing and settings stay.

The app and the host don't need the same version. An app on 1.0.0 or newer needs a host on 0.49.0 or
newer, so update an older host first: [Update the host](/docs/updating).

## On your device

| Device | How to update |
|---|---|
| Windows PC | [In the app](#update-from-the-app), or with `winget upgrade unom.PunktfunkClient` |
| Linux computer | [In the app](#update-from-the-app), or with your normal system updates |
| Steam Deck | **Update Punktfunk** in the plugin's panel ([Steam Deck](/docs/steam-deck#updating)) |
| iPhone, iPad, Apple TV, Vision Pro | The App Store, or TestFlight for the beta |
| Mac | The App Store, or TestFlight for the beta. For the disk image, drag the newer app over the old one. |
| Android, Android TV, Fire TV | Google Play or the Amazon Appstore. For the APK, open the newer file and install it over the old app. |
| LG TV | The Homebrew Channel, or install the newer version from your computer ([LG TV](/docs/lg-tv#update)) |
| Samsung TV | In Apps2Samsung, open **On the TV** and click **Update** beside **punktfunk** ([Samsung TV](/docs/samsung-tv#update)) |
| PlayStation 5 | Close Punktfunk, then upload the newer folder over the old one ([PlayStation 5](/docs/ps5#update)) |
| Nintendo Switch | Replace `punktfunk.nro` on the SD card ([Nintendo Switch](/docs/nintendo-switch#update)) |
| Kodi | Kodi updates the add-on by itself |
| Xbox | The Microsoft Store |
| Browser client | On the machine that runs the page, in the folder with `compose.yaml`: `docker compose pull`, then `docker compose up -d` |

If you installed an `.ipa` yourself, install the newer one the same way.

## Update from the app

The Windows and Linux apps look for a newer version when they start and every six hours after that,
but never during a stream. When there is one, a notice appears.

1. Choose **Show update** in the notice. To look right away, choose **Check now** under **Settings →
   About** on Windows, or **Check for updates** in the main menu on Linux.
2. Read what changed. **Release notes** opens the full list.
3. Choose **Update now**. The app installs the update and starts again.

Nothing is installed until you choose **Update now**. **Later** hides the notice for that version.

**While you stream.** An update never interrupts a stream unless you choose **End stream and
update**. If a stream starts after you chose **Update now**, the update finishes when the stream
ends.

**If the computer is also your host.** On Linux, installing the update from a package also updates
and restarts the host. The window tells you before you choose **Update now**.

**What you may be asked.** This depends on how you installed the app:

| You installed it with | What happens |
|---|---|
| Windows installer, winget | It installs without asking for anything. |
| Windows portable zip, MSIX | **Download** opens the release page. Then [update by hand](#update-by-hand). |
| Flatpak | Your desktop asks once whether Punktfunk may update itself. |
| apt, dnf, zypper | You type your administrator password. |
| rpm-ostree | You type your administrator password, then restart the computer. |
| pacman | The app shows the command. To let it update the whole system itself, put `PACMAN_FULL_SYSUPGRADE=1` in `/etc/punktfunk/update.conf`. |
| NixOS | The app shows the command. |

A copy from the Microsoft Store and one you built yourself never show the notice.

### The app shows a command

Sometimes the app can't install the update itself. It then shows the command to run, with a **Copy**
button. This happens when:

- You answered **Deny** when your desktop asked about updates, or closed the password window.
- Your desktop has no window for that question. Some tiling window managers don't.
- You're in Game Mode, where no password window can open. To update a package from there anyway,
  [join the `punktfunk-update` group](#from-a-terminal).
- The new Flatpak needs a permission the old one didn't have.

## Turn the check off

Turn **Check for updates** off in the app's settings: under **General** on Linux, under **About** on
Windows and in the [controller interface](/docs/clients#the-controller-interface). You can still
look for an update by hand. The switch counts for this device only.

To turn off the check by hand as well, set `PUNKTFUNK_UPDATE_CHECK=0` in the app's environment. For
the Flatpak:

```sh
flatpak override --user --env=PUNKTFUNK_UPDATE_CHECK=0 io.unom.punktfunk
```

A second variable, `PUNKTFUNK_UPDATE_APPLY=0`, keeps the check but never installs. The app then
shows the command.

**What a check sends.** The app downloads a small signed file from `git.unom.io`, which is stored
with Cloudflare. The request names the app and its version. It carries nothing that identifies you,
your device or your host. The app checks the signature and hash of every update it downloads, and
discards a file that doesn't match.

## Update by hand

| You installed it with | How to update |
|---|---|
| Windows installer | Run the [newer installer](/docs/install-client#windows) and click **Update**. |
| Windows portable zip | Unzip the newer build over the old one. |
| Windows MSIX | Install the newer `.msix`. For one named `unom.Punktfunk`, [remove it first](#from-the-msix-to-the-installer). |
| Flatpak | `flatpak update --user io.unom.punktfunk`, without `sudo` |
| apt, dnf, zypper, pacman | Your normal system upgrade |
| Fedora Atomic, added with `rpm-ostree` | See below |

**Fedora Atomic.** `rpm-ostree upgrade` misses a newer app while the system image is unchanged. Run
this, then restart the computer:

```sh
sudo rpm-ostree refresh-md --force
sudo rpm-ostree update --uninstall punktfunk-client --install punktfunk-client
```

### From the MSIX to the installer

An MSIX package named `unom.Punktfunk` is the older package and can't be updated. Remove it, then
run the [installer](/docs/install-client#windows). Your saved hosts go with it, so pair again
afterward:

```powershell
Get-AppxPackage *unom.punktfunk | Remove-AppxPackage
```

## From a terminal

On Linux, you can check and update without opening the app:

```sh
punktfunk-client --check-update    # the installed and the available version
punktfunk-client --apply-update    # install it
```

`--apply-update` works for a package from apt, dnf, zypper, pacman or rpm-ostree. It needs you in the
`punktfunk-update` group, because a terminal has no password window. Join once; it counts right away:

```sh
sudo usermod -aG punktfunk-update $USER
```

On Arch, it also needs `PACMAN_FULL_SYSUPGRADE=1` in `/etc/punktfunk/update.conf`, and then runs a
full `pacman -Syu`. For a Flatpak, use `flatpak update` instead.

In a script, `--check-update` exits with **0** when the app is up to date, **10** when there is an
update and **1** when it couldn't tell. `--json` prints the result as JSON.

## The update didn't finish on Windows [#the-update-didnt-finish-windows]

The notice says **Couldn't update Punktfunk**, or, after a restart, that the update didn't finish.

1. Run the [newer installer](/docs/install-client#windows) by hand. Your hosts and pairing stay.
2. If that fails too, choose **Open log** in the notice. The log says why. You also find it with
   **Settings → About → Diagnostics → Open log folder**, as `update-<version>.log`.
