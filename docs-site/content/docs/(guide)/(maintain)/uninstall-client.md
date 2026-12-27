---
title: Uninstall the app
description: Remove the Punktfunk app from the device you play on, delete what it leaves behind, and take the device off your host.
---

Remove the Punktfunk app from a phone, TV, console or computer you play on. To remove the host from
the computer your games run on, see [Uninstall the host](/docs/uninstall).

Your host still knows the device after you remove the app. To forget it, open **Devices** in the
host's [web console](/docs/web-console) and
[unpair it](/docs/pairing#managing-paired-devices).

## Phones, tablets, TVs and consoles [#clients]

| Device | How to remove the app |
|---|---|
| iPhone, iPad, Apple TV, Apple Vision Pro | Delete the app. If you joined the beta, open **TestFlight** and stop testing too. |
| Android, Android TV, Fire TV | Uninstall it like any other app. If you joined the beta, leave it on the app's Google Play page. |
| Steam Deck | Remove the plugin and the app: [Steam Deck](/docs/steam-deck#uninstalling) |
| LG TV | Remove it from the TV's home screen ([LG TV](/docs/lg-tv#remove)). |
| Samsung TV | Delete it from the TV's **Apps** page ([Samsung TV](/docs/samsung-tv#remove)). |
| PlayStation 5 | Delete the app's folder, then the app: [PlayStation 5](/docs/ps5#remove) |
| Nintendo Switch | Delete the app's folder on the SD card: [Nintendo Switch](/docs/nintendo-switch#remove) |
| Kodi | **Add-ons** → **My add-ons** → **Program add-ons** → **Punktfunk** → **Uninstall**, then the same for **Punktfunk repository** |
| Browser client | On the machine that runs the page, run `docker compose down -v` in the folder with `compose.yaml`. In the browser, clear the page's site data. |

## Mac

Quit Punktfunk and drag it from **Applications** to the Trash.

## Windows

- **From the installer or winget:** open **Settings → Apps → Installed apps** in Windows, find
  **Punktfunk** and uninstall it. `winget uninstall unom.PunktfunkClient` does the same.
- **Portable zip:** delete the folder you unzipped.
- **MSIX:** run this in PowerShell:

  ```powershell
  Get-AppxPackage *unom.punktfunk | Remove-AppxPackage
  ```

Your saved hosts, pairing, settings and logs stay on the PC unless you tick **Delete all data** in
the uninstaller. To delete them later, remove `%APPDATA%\punktfunk`, and the `logs` and `cache`
folders in `%LOCALAPPDATA%\punktfunk`.

To uninstall from a script, with no window:

```powershell
& "$env:LOCALAPPDATA\Programs\Punktfunk\unins000.exe" /VERYSILENT
```

## Linux

Use the command for how you installed the app:

| Installed as | Command |
|---|---|
| Flatpak | `flatpak uninstall --user --delete-data io.unom.punktfunk` |
| Ubuntu package | `sudo apt purge punktfunk-client` |
| Fedora package | `sudo dnf remove punktfunk-client` |
| openSUSE package | `sudo zypper remove punktfunk-client` |
| Arch package | `sudo pacman -Rns punktfunk-client` |

**What stays behind:**

- **Flatpak:** the command deletes the saved hosts, pairing and settings with the app. The download
  source stays. To remove it, find its name with `flatpak remotes --user`, then run
  `flatpak remote-delete --user <name>`.
- **Package:** the saved hosts, pairing and settings stay in `~/.config/punktfunk`, and the cache in
  `~/.cache/punktfunk`. Delete both folders. If this computer also runs a host, delete only the files
  in `~/.config/punktfunk` that start with `client-`, because the host keeps its own settings there.
- **Package repository:** remove it [as for a host](/docs/uninstall#linux-hosts), unless you still use
  it for the host.
