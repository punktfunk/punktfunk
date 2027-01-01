---
title: Install the app
description: Where to get the Punktfunk app for your phone, tablet, TV, console, handheld or computer, and how to install it.
---

Install the Punktfunk app on the device you want to play on, then [pair it](/docs/pairing) with your
host once. The host is the computer your games run on. If you haven't set one up yet,
[do that first](/docs/install).

Some pages call the app a **client**. Both words mean the program on the device you play on.

## Pick your device

| Device | How to get the app |
|--------|---------|
| iPhone, iPad or Apple TV (version 17 or newer), Apple Vision Pro (visionOS 26 or newer) | [App Store](#ios-ipados-apple-tv) |
| Android phone or tablet (Android 9 or newer) | [Google Play or APK](#android) |
| Android TV, Google TV, Chromecast with Google TV (Android 9 or newer) | [Google Play or APK](#android) |
| Fire TV or Fire tablet (Fire OS 7 or newer) | [Amazon Appstore](#fire-tv-and-fire-tablets) |
| Mac (macOS 14 or newer) | [App Store or disk image](#macos) |
| Windows 10 or 11 PC | [Installer or winget](#windows) |
| Linux computer | [Flatpak or your package manager](#linux-desktop-flatpak) |
| Steam Deck | [Steam Deck](/docs/steam-deck): a plugin for Game Mode, on top of the Linux app |
| LG TV (webOS 3.5 or newer) | [LG TV](/docs/lg-tv) |
| Samsung TV from 2024 or newer | [Samsung TV](/docs/samsung-tv) (preview) |
| PlayStation 5 that already runs homebrew | [PlayStation 5](/docs/ps5) (early release) |
| Nintendo Switch that already runs homebrew on Atmosphere (not Switch 2) | [Nintendo Switch](/docs/nintendo-switch) |
| TV box with an Amlogic chip that runs CoreELEC 21 or 22 | [Kodi](/docs/kodi) add-on |
| Xbox Series X or S | [Duett](https://apps.microsoft.com/detail/9PPM8T3BXN37) on the Microsoft Store. It's a [community app](https://duett.tinyoverflow.me) by tinyoverflow, not by us. |
| A browser on any computer | [Browser client](/docs/browser-client) (preview) |
| Anything else | A [Moonlight](/docs/moonlight) app |

## What it costs

You can install every Punktfunk app for free. The copies in the App Store, on Google Play and in the
Amazon Appstore cost a few euros, and that money funds the project. The file beside each store link
below is the same app, free: a `.dmg` for the Mac, an `.apk` for Android and Fire OS, and an `.ipa`
for iPhone, iPad and Apple TV.

The links on this page install the stable version. To try newer builds early, see
[Release channels](/docs/channels).

## iPhone, iPad, Apple TV and Vision Pro [#ios-ipados-apple-tv]

**[Get Punktfunk on the App Store](https://apps.apple.com/app/id6779991756)**. The same listing
covers iPhone, iPad, Apple TV, Apple Vision Pro and the Mac.

**The beta.** Install Apple's [TestFlight](https://apps.apple.com/app/testflight/id899247664) app,
then [join the Punktfunk beta](https://testflight.apple.com/join/Qr7uSemk).

**The free `.ipa`.** You install it from a computer, with a tool that signs it with your own Apple
ID. The files are on the [releases page](https://git.unom.io/unom/punktfunk/releases):

- iPhone and iPad: `Punktfunk-<version>.ipa`, with AltStore, SideStore or Sideloadly.
- Apple TV: `Punktfunk-tvOS-<version>.ipa`, with Sideloadly.

A copy you install this way can't wake a sleeping host, and its widgets can't list your hosts.

## Android

**[Get Punktfunk on Google Play](https://play.google.com/store/apps/details?id=io.unom.punktfunk)**.
It's one app for phones, tablets and TVs. It also runs on small streaming boxes and sticks, such as
the Chromecast with Google TV.

**The beta.** Join it on the app's Google Play page. Anyone can join.

**The free APK.** Open this link on the device, then open the downloaded file and allow the
installation when Android asks:
[punktfunk-android.apk](https://git.unom.io/api/packages/unom/generic/punktfunk-android/latest/punktfunk-android.apk).

### Fire TV and Fire tablets

**[Get Punktfunk from the Amazon Appstore](https://punktfunk.unom.io/dl/android-amazon)**. The free
APK above works on Fire OS too.

- Some newer Fire TV sticks, such as the Fire TV Stick 4K Select, run Amazon's Vega OS. Vega OS runs
  no Android apps, so Punktfunk can't be installed there.
- The Appstore copy can't replace an APK you installed yourself. Uninstall the APK first. This also
  removes your paired hosts, so pair again afterward.

## Mac [#macos]

**[Get Punktfunk on the App Store](https://apps.apple.com/app/id6779991756)**, or install the free
disk image:

1. Download
   [Punktfunk.dmg](https://git.unom.io/api/packages/unom/generic/punktfunk-client-macos/latest/Punktfunk.dmg).
2. Open it and drag **Punktfunk** to **Applications**.

The [TestFlight beta](https://testflight.apple.com/join/Qr7uSemk) has a Mac build too.

**Punktfunk Host** is a different app. It makes the Mac the computer you stream *from*:
[macOS host](/docs/macos-host).

## Windows

1. Download the installer:
   - [For most PCs (x64)](https://git.unom.io/api/packages/unom/generic/punktfunk-client-windows/latest/punktfunk-client-setup_x64.exe)
   - [For PCs with an Arm processor](https://git.unom.io/api/packages/unom/generic/punktfunk-client-windows/latest/punktfunk-client-setup_arm64.exe)
2. Run it. It installs Punktfunk for your Windows account and doesn't ask for administrator rights.
3. Open **Punktfunk** from the Start menu. **Punktfunk Console**, beside it, opens the
   [controller interface](/docs/clients#the-controller-interface).

**Start it from Steam.** For the Steam overlay and Big Picture, choose **Add a Non-Steam Game** in
Steam and browse to `%LOCALAPPDATA%\Programs\Punktfunk\punktfunk-client.exe`. For the controller
interface, pick `punktfunk-console.exe` in the same folder.

**With winget.** Add Punktfunk's source once, from PowerShell as an administrator, then install.
winget picks the right build for your processor and carries stable versions only:

```powershell
winget source add -n punktfunk https://winget.punktfunk.unom.io -t Microsoft.Rest
winget install unom.PunktfunkClient
```

**Without an installer.** The same build comes as a
[portable zip](https://git.unom.io/api/packages/unom/generic/punktfunk-client-windows/latest/punktfunk-client-windows_x64-portable.zip)
and as an
[MSIX package](https://git.unom.io/api/packages/unom/generic/punktfunk-client-windows/latest/punktfunk-client-windows_x64.msix).
For Arm, use `_arm64` in place of `_x64` in the address.

- Both need the
  [Windows App Runtime 2.x](https://learn.microsoft.com/windows/apps/windows-app-sdk/downloads),
  which the installer sets up for you.
- Zip: unzip it and run `punktfunk-client.exe`. It opens no `punktfunk://` links and doesn't add the
  `punktfunk` command.
- MSIX: install it with `Add-AppxPackage .\punktfunk-client-windows_x64.msix`. Steam can't start it.

## Linux [#linux-desktop-flatpak]

The Flatpak works on any distribution that has Flatpak:

```sh
flatpak install --user https://flatpak.unom.io/io.unom.punktfunk.flatpakref
flatpak run io.unom.punktfunk
```

Afterward, open **Punktfunk** from your app menu. **Punktfunk Console**, beside it, opens the
[controller interface](/docs/clients#the-controller-interface).

**With your package manager.** The [guided installer](/docs/install#guided-install) can install only
the app. It adds the Punktfunk repository and installs the package from it. Where your system has no
package, it installs the Flatpak:

```sh
curl -fsSL https://punktfunk.unom.io/install.sh | sh -s -- --client
```

If the repository is already on your computer, for example because it runs a host, install the
package yourself:

| Distribution | Install |
|--------|---------|
| Ubuntu 26.04 or newer | `sudo apt install punktfunk-client` |
| Fedora 43 or newer | `sudo dnf install punktfunk-client` |
| openSUSE Tumbleweed | `sudo zypper install punktfunk-client` |
| Arch, CachyOS | `sudo pacman -Syu punktfunk-client` |
| NixOS | `services.punktfunk.client.enable = true;` with the flake from [NixOS](/docs/nixos) |
| Debian, Ubuntu 24.04, Bazzite, Fedora Atomic | Use the Flatpak |

On a Raspberry Pi 5, a Steam Frame or another ARM device, [Linux on ARM](/docs/linux-arm) shows what
plays smoothly.

## LG TV [#lg-webos-tv-community]

The app isn't in LG's own store. You install it from the Homebrew Channel or from a computer:
[LG TV](/docs/lg-tv) has the steps.

## Next

- [Pair the device](/docs/pairing) with your host.
- [What each app does](/docs/clients).
- [Update the app](/docs/update-client), or [remove it](/docs/uninstall-client).
