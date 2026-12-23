---
title: Install a Client
description: Install, update and remove the Punktfunk app on the device you stream to — Linux, Steam Deck, Windows, macOS, iPhone, iPad, Apple TV, Vision Pro, Android or an LG TV.
---

Install the Punktfunk app on the device you stream *to*, then [pair](/docs/pairing) it with your
host once. To pick between the apps, see [Clients](/docs/clients).

The links below install the **stable** channel. For builds of `main`, see
[Release Channels](/docs/channels).

## Pick your device

| Device | Install |
|--------|---------|
| Linux desktop or laptop | [Flatpak](#linux-desktop-flatpak), or the apt, dnf, zypper or pacman package |
| Steam Deck | [Decky plugin and Flatpak](/docs/steam-deck) |
| Windows 10 or 11 (x64, Arm64) | [Installer or winget](#windows) |
| Mac (macOS 14+) | [`.dmg`](#macos) |
| iPhone, iPad or Apple TV (17+), Apple Vision Pro (visionOS 26+) | [App Store](#ios-ipados-apple-tv) |
| Android 9+ phone or TV | [Google Play or APK](#android) |
| Amazon Fire TV or Fire tablet | [Amazon Appstore](#android) |
| LG webOS TV (webOS 5+; H.264 only on 3.5 to 4.x) | [Homebrew Channel](#lg-webos-tv-community) |
| Samsung TV (2024+) | [Samsung TV](/docs/samsung-tv) (preview) |
| Kodi on CoreELEC 21 or 22 | [Kodi](/docs/kodi) |
| A browser | [Browser client](/docs/browser-client) (preview) |
| Anything else | [Moonlight](/docs/moonlight) |

## Linux desktop (Flatpak)

Works on any distro with Flatpak:

```sh
flatpak install --user https://flatpak.unom.io/io.unom.punktfunk.flatpakref
flatpak run io.unom.punktfunk
```

To use your package manager instead, add the Punktfunk repo from your distro's guide, then:

| Distro | Install |
|--------|---------|
| Ubuntu 26.04 or newer | `sudo apt install punktfunk-client` ([packaging/debian](https://git.unom.io/unom/punktfunk/src/branch/main/packaging/debian/README.md)) |
| Fedora 43 or newer | `sudo dnf install punktfunk-client` ([Fedora](/docs/fedora)) |
| openSUSE Tumbleweed | `sudo zypper install punktfunk-client` ([openSUSE](/docs/opensuse)) |
| Arch | `sudo pacman -Syu punktfunk-client` ([Arch Linux](/docs/arch)) |
| Bazzite, Fedora Atomic | Use the Flatpak. Layering with `rpm-ostree install punktfunk-client` slows every OS update ([Bazzite](/docs/bazzite)). |

On Ubuntu 24.04, Debian and older distros the client package doesn't install, so use the Flatpak.

Open **Punktfunk** from your app menu, or **Punktfunk Console** for the controller interface. Every
package, the Flatpak included, also installs the [`punktfunk` command](/docs/clients#scripting-the-punktfunk-cli)
for scripts.

## Windows

1. Download the installer. In PowerShell:

   ```powershell
   curl.exe -LO https://git.unom.io/api/packages/unom/generic/punktfunk-client-windows/latest/punktfunk-client-setup_x64.exe
   ```

   On an Arm device, use `_arm64` in place of `_x64`. The file is also on every
   [release](https://git.unom.io/unom/punktfunk/releases).
2. Run it. It doesn't ask for administrator rights. It installs to
   `%LOCALAPPDATA%\Programs\Punktfunk`, registers `punktfunk://` links, puts `punktfunk` on your
   PATH and downloads the Windows App Runtime if it's missing.
3. Open **Punktfunk** from the Start menu, or **Punktfunk Console** for the controller interface.

**winget.** Add Punktfunk's source once, from an **elevated** PowerShell, then install. The install
needs no administrator rights, and on an Arm device winget picks the Arm64 build:

```powershell
winget source add -n punktfunk https://winget.punktfunk.unom.io -t Microsoft.Rest
winget install unom.PunktfunkClient
```

winget carries stable releases only. It's the same source as the
[host's](/docs/windows-host#winget).

**Steam overlay and Big Picture.** In Steam, choose **Add a Non-Steam Game** and browse to
`%LOCALAPPDATA%\Programs\Punktfunk\punktfunk-client.exe` (or `punktfunk-console.exe`).

**Portable zip and MSIX.** The same build ships as
`…/latest/punktfunk-client-windows_x64-portable.zip` (unzip and run `punktfunk-client.exe`; no
links, no PATH entry) and `…/latest/punktfunk-client-windows_x64.msix`
(`Add-AppxPackage .\punktfunk-client-windows_x64.msix`). Both need the
[Windows App Runtime 2.x](https://learn.microsoft.com/windows/apps/windows-app-sdk/downloads). The
MSIX can't be added to Steam.

## macOS

1. Download `Punktfunk-<version>.dmg` from the [releases page](https://git.unom.io/unom/punktfunk/releases).
2. Open it and drag **Punktfunk** to **Applications**.

The Mac app is also in the [TestFlight beta](https://testflight.apple.com/join/Qr7uSemk).

## iOS, iPadOS, Apple TV

**[Get Punktfunk on the App Store](https://apps.apple.com/app/id6779991756)**. One app covers
iPhone, iPad, Apple TV and Apple Vision Pro.

For beta builds, install Apple's [TestFlight](https://apps.apple.com/app/testflight/id899247664)
app, then [join the Punktfunk beta](https://testflight.apple.com/join/Qr7uSemk).

Each [release](https://git.unom.io/unom/punktfunk/releases) also carries `Punktfunk-<version>.ipa`
for sideloading with AltStore, SideStore or Sideloadly. For Apple TV, sideload
`Punktfunk-tvOS-<version>.ipa` with Sideloadly. Wake-on-LAN and the widget's host list need the App
Store build.

## Android

**[Get Punktfunk on Google Play](https://play.google.com/store/apps/details?id=io.unom.punktfunk)**.
The same app runs on phones, tablets and Android TV.

On a Fire TV or Fire tablet,
**[get Punktfunk from the Amazon Appstore](https://punktfunk.unom.io/dl/android-amazon)**. Amazon signs
its copy with its own key, so it can't install over a sideloaded APK. Uninstall the APK first; this
forgets your paired hosts.

To skip Play, install the signed APK:

```text
https://git.unom.io/api/packages/unom/generic/punktfunk-android/latest/punktfunk-android.apk
```

For canary builds, join the beta from the app's Play listing (open testing, anyone can join), or
use `canary` in place of `latest` in the APK link.

## LG webOS TV [#lg-webos-tv-community]

1. Turn on Developer Mode on the TV and install the [Homebrew Channel](https://www.webosbrew.org/)
   ([guide](https://www.webosbrew.org/guide/getting-started.html)).
2. In the Homebrew Channel, pick **Punktfunk** and install it. Or download the latest `.ipk` from
   the [client-webos releases](https://github.com/punktfunk/client-webos/releases/latest) and
   install it with `ares-install`.
3. Open **Punktfunk** from the TV's launcher.

## Keeping a client up to date

A client and a host don't need the same version. To update the host, see [Updating](/docs/updating).

The Linux and Windows apps find a newer release themselves and
[install it](#update-from-the-app). The other clients update where you got them:

| Client | Update |
|---|---|
| macOS `.dmg` | Drag the newer app over the old one |
| iPhone, iPad, Apple TV | App Store, or TestFlight for the beta |
| Android | Google Play or the Amazon Appstore. For the APK, install the newer one over it. |
| Steam Deck (Decky) | The panel's update button: [Steam Deck → Updating](/docs/steam-deck#updating) |
| LG webOS | The Homebrew Channel, or install the newer `.ipk` |
| Kodi | Kodi updates the add-on by itself |

### Update from the app

The app checks a signed feed on `git.unom.io` a few seconds after it starts and every six hours. It
doesn't check while a stream runs.

1. When a newer release is out, the app shows a notice. Choose **Show update**. To check at once,
   use **Check for updates** in the main menu (Linux) or **Check now** under **Settings → About**
   (Windows).
2. Read what changed. **Release notes** opens the full notes.
3. Choose **Update now**. The app installs the update, restarts into it and says once that it
   updated.

Nothing installs until you choose **Update now**. **Later** hides the notice for that version, and a
check by hand still offers it. The Linux dialog shows the progress. On Windows the dialog closes
and the progress shows on the main screen and under **Settings → About**.

What **Update now** does depends on how you installed the app:

| Install | **Update now** |
|---|---|
| Windows installer, winget | Downloads the installer, checks its hash and signature and runs it. No administrator prompt. The installer closes the app and starts it again. |
| Windows MSIX, portable zip | **Download** opens the release page. Update [by hand](#update-by-hand). |
| Microsoft Store | The Store updates it. The app shows no notice. |
| Flatpak | Installs through your desktop's Flatpak portal, which asks once whether the app may update itself. |
| apt, dnf, zypper | Asks for your administrator password, then upgrades every installed `punktfunk` package. |
| rpm-ostree layer | The same, then asks you to restart the computer. |
| pacman | The same, as a full `pacman -Syu`, once `PACMAN_FULL_SYSUPGRADE=1` is in `/etc/punktfunk/update.conf`. Without it, the app shows the command. |
| NixOS, a sysext you built | The app shows the command. |
| Built from source | The app shows no notice. |

On a computer that also runs the host, a package update upgrades and restarts the host too, and the
dialog says so. A download whose hash or signature doesn't match is discarded and nothing installs.

**A running stream.** On Windows the dialog says that updating ends the stream, and the button
reads **End stream and update**. A stream that starts after you chose **Update now** holds the
update until it ends. On Linux the update installs beside the stream. The app restarts when no
stream runs; while one does, **End stream and update** ends it and restarts the app.

**When the app shows a command.** Where the app can't install the update, it shows the command with
**Copy** in place of the install:

- **Flatpak.** You chose **Deny** when your desktop asked, the update asks for permissions the
  installed version lacks, or the desktop has no Flatpak update prompt. Run
  `flatpak update --user io.unom.punktfunk`.
- **A package.** You dismissed the password prompt, or the desktop runs no authentication agent
  (some tiling window managers). In Gaming Mode no prompt can appear, so the controller interface
  shows the command, for a Flatpak too. A member of the `punktfunk-update` group updates a package
  there without a prompt.
- **Any install.** `PUNKTFUNK_UPDATE_APPLY=0` is set in the app's environment.

### Turn the check off

Turn **Check for updates** off under **Settings → General** (Linux) or **Settings → About**
(Windows, and the controller interface on either). The app then never checks by itself; a check by
hand still works. The switch belongs to this device, and presets don't carry it.

`PUNKTFUNK_UPDATE_CHECK=0` in the app's environment turns every check off, the one by hand
included, and greys the switch out. For a Flatpak:

```sh
flatpak override --user --env=PUNKTFUNK_UPDATE_CHECK=0 io.unom.punktfunk
```

A check fetches one small signed file and its signatures from `git.unom.io`, which redirects the
download to Cloudflare R2. The request names the app and its version in its user agent, and carries
no account, device or host identifier. An install then downloads from the address that file names.

### Update by hand

| Install | Update |
|---|---|
| Flatpak | `flatpak update`, without `sudo` (with `sudo` it skips a per-user install) |
| apt, dnf, zypper, pacman | Your normal system upgrade, or [`punktfunk-client --apply-update`](#from-a-terminal) |
| Fedora Atomic, layered | See below |
| Windows installer | Run the newer installer, or `winget upgrade unom.PunktfunkClient`. Hosts and pairing are kept. |
| Windows MSIX or portable | Add the newer `.msix`, or unzip the newer build over the old one. An MSIX named `unom.Punktfunk` is the older package and doesn't upgrade: remove it as below first. |

**Fedora Atomic with a layered client.** `rpm-ostree upgrade` doesn't pick up a newer client while
the base image is unchanged. Run [`punktfunk-client --apply-update`](#from-a-terminal)
or this, then reboot:

```sh
sudo rpm-ostree refresh-md --force
sudo rpm-ostree update --uninstall punktfunk-client --install punktfunk-client
```

**Moving from the MSIX to the installer.** Remove the MSIX first, then run the installer. The MSIX
takes its saved hosts and pairing with it, so pair again once:

```powershell
Get-AppxPackage *unom.punktfunk | Remove-AppxPackage
```

### From a terminal

```sh
punktfunk-client --check-update    # installed vs available on this box's channel
punktfunk-client --apply-update    # install it
```

`--check-update` exits **0** when up to date, **10** when an update is available, and **1** when it
couldn't tell. Add `--json` for machine-readable output.

On an apt, dnf, zypper, pacman or rpm-ostree install, `--apply-update` needs you in the
`punktfunk-update` group, because no desktop is there to ask for a password. The app doesn't need
the group; it only skips the password prompt. Add yourself once; you don't need to log in again:

```sh
sudo usermod -aG punktfunk-update $USER
```

On Arch, also put `PACMAN_FULL_SYSUPGRADE=1` in `/etc/punktfunk/update.conf`. `--apply-update` and
the app then run a full `pacman -Syu`. A Flatpak updates from the app or with `flatpak update`;
`--apply-update` leaves it alone.

### The update didn't finish (Windows)

The notice says **Couldn't update Punktfunk**, or after a restart **The update to … didn't
finish.** The installer's log, `update-<version>.log`, says why. **Open log** in the notice opens
it, and **Settings → About → Diagnostics → Open log folder** opens its folder,
`%LOCALAPPDATA%\punktfunk\logs`. Run the newer installer by hand to finish; hosts and pairing are
kept.

## Removing a client

See [Uninstalling → Clients](/docs/uninstall-client): the command for each client, and what stays
behind on the device and the host.
