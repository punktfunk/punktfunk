---
title: Plugin setup
description: Finish setting up ROM Manager, Playnite, VirtualHere, Game slots and RTSS Frame Cap, and install emulators on the host.
---

Most plugins work as soon as you [install them](/docs/plugins#install-from-the-console). The ones on
this page need a few more steps.

## ROM Manager

ROM Manager puts your ROMs in the library and starts each game in an emulator on the host.

1. In the console, install **ROM Manager** under **Plugins**, then press **Open** beside it under
   **Installed**.
2. Open its **Sources** page and press **Add a folder** for the folder that holds your ROMs. For a
   [RomM](https://romm.app) server, press **Connect a RomM server**, enter its address, approve the
   code in RomM and choose the folder that its **Downloads go to**.
3. When the console asks, allow ROM Manager to use the folder.
4. If an emulator is missing, press **Ask to install** in ROM Manager and allow the install when the
   console asks. You can also [install emulators yourself](#emulators).
5. For covers and details, install the **Libretro** plugin. **SteamGridDB**, with a free API key, adds
   covers for the games that Libretro has no picture of.

Give each system its own folder inside your ROM folder, such as `snes`, `psx` or `ps2`. ROM Manager
knows the system by the folder's name. If a folder holds the games of one system only, choose that
system when you add it. Firmware, such as a console's BIOS, goes in `bios/<system>/` beside the system
folders.

A game on a RomM server downloads the first time you start it, with its updates and DLC, and its saves
go back to the server. See
[Games that aren't on the host yet](/docs/game-library#games-that-arent-on-the-host-yet).

In a stream, the host raises the emulator's resolution to fill your screen. If you set a resolution in
the emulator yourself, yours stays.

### Emulators

**Library** → **Sources** → **Emulators** shows the emulators on the host. **Show N not installed**
opens the rest. The line under each name says **Installed by Punktfunk** with the version, or the path
of a copy that the host found, or **Not installed**.

| You want to | Do this |
|---|---|
| Install an emulator | Press **Install**. |
| Use a copy the host didn't find | Choose **Use my copy** in the **⋯** menu and enter the **Path to the emulator's program**. The console asks for its password, because the host then runs that program for every game that uses this emulator. |
| Repair an installed emulator | Choose **Reinstall** in the **⋯** menu. |
| Remove an installed emulator | Choose **Remove** in the **⋯** menu. Its saves and settings stay, unless you tick **Also delete its settings and saves**. The console offers that only when the host can delete them without touching anyone else's. |

Some emulators need the firmware of their console. The line says **Firmware found**, **Firmware
missing** or **Firmware isn't a known good dump**, and names the files.

The host updates the emulators it installed, once a day while nobody is playing. On Linux most of them
are Flatpaks, so `flatpak` has to be installed.

| Host | Emulators the host can install |
|---|---|
| Linux, Windows, macOS | ares, Azahar, Cemu, Dolphin, DOSBox Staging, DuckStation, Flycast, KytyPS5, melonDS, mGBA, PCSX2, PPSSPP, RetroArch, RPCS3, ScummVM, shadPS4, Supermodel, Vita3K, xemu |
| Linux, Windows | Rosalie's Mupen GUI, Snes9x, Xenia Canary |

The host also uses Eden, Ryujinx and Lichii if you installed them yourself. It can't install these.

On Windows and macOS, many emulators keep their saves in the folder that Punktfunk installs them in:
`%ProgramData%\punktfunk\emulators` on Windows, `~/.local/share/punktfunk/emulators` on macOS. Copy that
folder before you delete Punktfunk's data ([Keep your emulator saves](/docs/uninstall-windows#emulator-saves)).

### Back up emulator saves

Do this before you reset an emulator or set the computer up again.

1. In **Library** → **Sources** → **Emulators**, open the emulator's **⋯** menu and choose **Back up
   saves**. An emulator whose saves the host can't list doesn't have this entry.
2. Leave the saves you want ticked, and enter a folder on the host. Files with the same name in that
   folder are replaced.
3. Confirm with the console password.

**Restore saves** in the same menu puts them back from the folder. It lists only the saves the emulator
has now. On a new install, start each game and save once first. The host keeps a copy of every save it
replaces.

### Emulators with seats

When several people play on the host [at the same time](/docs/several-people), they all use the same
emulators, and each person keeps their own saves. There are exceptions:

- **On Windows**, RPCS3, Snes9x and Supermodel keep one set of saves for everyone. So does an emulator
  you installed before you turned seats on. **Reinstall** gives each person their own saves from then
  on.
- **On Linux**, a seat can't use every emulator: see [Seats on Linux](/docs/linux-seats#emulators).
- **On a profile that uses [someone's own account](/docs/own-account)**, you can't install or remove
  emulators on a Linux host. On a Windows host you can't choose **Use my copy** there.

### Set it up without the console

Write `plugin-state/rom-manager/config.json` in the config folder (`~/.config/punktfunk` on Linux and
macOS, `%ProgramData%\punktfunk` on Windows):

```jsonc
{
  "roots": [
    { "dir": "/mnt/roms" },
    { "dir": "/mnt/more/ps1-games", "platform": "psx" }
  ]
}
```

`platform` names the system of a folder that holds one system's games. On Windows, write paths as
`D:\\roms`. Every option is in
[the plugin's repository](https://git.unom.io/unom/punktfunk-plugin-rom-manager).

## RetroDECK

The RetroDECK plugin puts your [RetroDECK](https://retrodeck.net) games in the library, with the names
and covers they have there. Each game starts in the emulator RetroDECK uses for it, with your settings
and saves.

1. Install RetroDECK 0.10 or newer from Flathub and open it once, so that it sets itself up.
2. In the console, install **RetroDECK** under **Plugins**.
3. If RetroDECK isn't in `~/retrodeck`, for example on an SD card, allow its folders when the console
   asks.

Games you hide in RetroDECK stay out of the library. To list only your favorites, turn on **Favorites
only** in the plugin's settings. For covers that RetroDECK hasn't downloaded, install the **Libretro** or
**SteamGridDB** plugin.

If ROM Manager lists the same folder, every game is there twice. Use one of the two plugins for it.

## Playnite

This plugin shows your [Playnite](https://playnite.link) library, and Playnite starts the games. It has
two parts, both on the Windows host:

1. Install the **Playnite** plugin under **Plugins**.
2. Install the **Punktfunk Sync** extension in Playnite: download `punktfunk-sync.pext` from the plugin's
   [latest release](https://git.unom.io/unom/punktfunk-plugin-playnite/releases/latest),
   double-click it and restart Playnite. The console's **Playnite** page links the same file.

The console's **Playnite** page then shows "Exporter connected". When you add or remove a game in
Playnite, the library follows within seconds. The same page has filters for what it shows. Details:
[the plugin's repository](https://git.unom.io/unom/punktfunk-plugin-playnite).

## VirtualHere (USB passthrough)

This plugin hands a USB device from the room you play in, such as a wheel, a flight stick or pedals, to
the host while you play, so the game sees the real device. It works on Linux and Windows hosts. It uses
[VirtualHere](https://www.virtualhere.com/), a program from another company that you install yourself.

1. **Where you play:** install the VirtualHere **USB Server** on the computer that the device is plugged
   into. It exists for Windows, Linux, macOS and Android, not for iOS or tvOS.
2. **On the host:** install the VirtualHere **USB Client**, best as a service.
3. **In the console:** install the **VirtualHere** plugin under **Plugins** and open its page.
   **Devices** lists what the other computer shares. Pick your device to add a rule for it, then press
   **Save changes**.

VirtualHere is free for one device. More devices, or the client as a service, need a license from
VirtualHere.

The USB device moves to the host when the video starts, and back when it stops. Under **Rules** you can
let the host keep it longer: **For the whole session** or **While the client is connected**. If nothing
happens, the plugin's **Diagnostics** tab names the part to fix. Details:
[the plugin's repository](https://git.unom.io/unom/punktfunk-plugin-virtualhere).

### Give the host your real controller [#recipe-full-controller-passthrough-virtualhere]

Games on the host normally see a virtual controller. To give them the real one, hand it over like any
other USB device:

1. Set up the plugin as above, with the controller as the device.
2. On the device you play on, turn off **Forward controllers** in the app
   ([Client settings](/docs/client-settings#input)). Otherwise games see two controllers, and on Linux
   and Windows VirtualHere can't take the controller while the app uses it.

Without the plugin, two [hooks](/docs/automation#hooks) on a Linux host do the same basic job:

```json
{ "hooks": [
    { "on": "stream.started", "run": "vhclientx86_64 -t \"USE,couch-deck.11\"" },
    { "on": "stream.stopped", "run": "vhclientx86_64 -t \"STOP USING,couch-deck.11\"" }
] }
```

`vhclientx86_64 -t LIST` prints the device's address, `couch-deck.11` here. The address changes when
the other computer restarts. If the host crashes during a stream, the controller stays on the host.

## Game slots

Game slots keeps a copy of a game's settings or saves for each device that plays it, and puts that copy
in place before the game starts. You can then play at the PC with the settings for your monitor, on a
Steam Deck with the settings for the Deck, and on the TV with the settings for the TV.

1. Install **Game slots** under **Plugins**.
2. Open the game in **Library** and choose its **Game slots** tab.
3. Turn on **Keep a slot per device** and add the game's settings or save folders. On Windows, write the
   full path, such as `C:\Users\<you>\Documents\My Games\<game>`.
4. Press **Save**. This also lets the plugin change files in the folders you added.

The first time a device plays the game, it starts with the PC's files. When the game exits, the plugin
stores the device's files and puts the PC's own back. **A slot per settings preset** gives one device a
copy for each of its presets, such as *Docked* and *Handheld*.

Files are swapped only when a paired device starts the game from its library. A game that is already
running, or that you start by hand on the streamed desktop, keeps the files it has.

If Steam Cloud syncs a folder that you added, Steam shows its conflict dialog after a swap. Add the
game's settings folder instead of its saves, or turn Steam Cloud off for that game. Details:
[the plugin's repository](https://git.unom.io/unom/punktfunk-plugin-game-slots).

## RTSS Frame Cap

This plugin limits the game's frame rate to the refresh rate of the device you stream to, and puts your
own limit back when the stream ends. It works on Windows hosts and needs
[RivaTuner Statistics Server](https://www.guru3d.com/download/rtss-rivatuner-statistics-server-download/)
(RTSS), which you install yourself.

1. Install RTSS and turn on **Start with Windows** in its main window. It has to be running when the
   game starts.
2. Install **RTSS Frame Cap** under **Plugins**.
3. Let the plugin change the profiles of RTSS. Open PowerShell as administrator and run this once:

   ```powershell
   icacls "C:\Program Files (x86)\RivaTuner Statistics Server\Profiles" /grant "*S-1-5-19:(OI)(CI)M" "*S-1-15-2-1251237843-3372458582-2949526732-893382375-1396029850-1946794802-2851191480:(OI)(CI)M"
   ```

   The console can't do this step, because it never lets a plugin change files inside Program Files.
4. Start the stream, then the game. A game that was already running keeps the limit it started with.

If the game isn't limited, open **Diagnostics** → **Troubleshooting**, choose **Plugins** under
**Sources** and search the log for `rtss`. Each missing step shows as a `FAIL` line with the command that
fixes it. When the limit is set, the log says `rtss: 120 fps for …`. If RTSS has a profile for that one
game, its limit is used instead. Details:
[the plugin's repository](https://git.unom.io/unom/punktfunk-plugin-rtss).
