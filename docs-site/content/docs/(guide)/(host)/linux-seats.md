---
title: Seats on Linux
description: Let several people play at the same time from one Linux PC, each on a desktop of their own, and stream before anyone logs in.
---

A **seat** is a desktop of a player's own on the host, with its own Steam, saves and controllers.
With seats, several people can play different games from one Linux PC at the same time.

One setting makes this possible: **Reachable without logging in**. It also lets you stream your own
desktop from the moment the PC has started, while the monitor still shows the lock screen.

For a Windows PC, see [Seats on Windows](/docs/windows-seats). How many seats a host can have, and
the settings that all seats share, are in [Profiles](/docs/profiles#what-a-seat-can-do).

## Reachable without logging in

1. Allow your user to change the setting. On most distributions, run this command:

   ```sh
   sudo usermod -aG punktfunk-update $USER
   ```

   - **SteamOS:** run `bash ~/punktfunk/scripts/steamdeck/update.sh` in Konsole instead, and enter
     your password.
   - **NixOS:** set `services.punktfunk.seats.enable = true` and rebuild. The users in
     `services.punktfunk.host.users` are then allowed.

2. Restart the PC. Logging out isn't enough.
3. In the [web console](/docs/web-console), open **Profiles**, tick **Reachable without logging in**
   and confirm with the console password. The host restarts, the page reloads, and the console asks
   you to sign in again.
4. Choose **Add profile** → **Own desktop** for each person who plays
   ([Profiles](/docs/profiles#add-a-profile)).
5. When that person first plays, they sign in to Steam on their seat with their own Steam account.

### What changes when it is on

- **Your own desktop.** When you stream it and nobody is logged in at the PC, Punktfunk starts it in
  the background and leaves the monitor alone. This desktop counts as one seat.
- **Your monitor comes first.** When you log in at the PC, the background desktop closes within a few
  seconds and your own takes over. If you were streaming, the stream ends and the app connects again.
  Nothing on your monitor is closed.
- **The host's files move.** The host's identity, pairings, profiles and console password are copied
  to `/var/lib/punktfunk`, and a system user called `punktfunk` runs the host. Your devices stay
  paired, and the console keeps its address and password.

### What a seat looks like

A seat shows the KDE Plasma desktop, whatever desktop you use at the PC yourself. On a PC without KDE
Plasma, a seat opens in Steam's Game Mode instead, Steam's full-screen interface. That needs
[gamescope](/docs/gamescope), the program Game Mode runs in.

On a PC with Steam's Game Mode, such as one with SteamOS or Bazzite, a seat has it too. **Return to
Gaming Mode** on the seat's desktop opens it, and **Switch to Desktop** in Steam goes back. The stream
keeps running, and the PC's own screen doesn't change. A seat starts in the mode it was last in.

## Which games a seat can play

| Your game | On a seat |
|---|---|
| Installed in one of your Steam libraries | Plays without a second download. A seat can also update it |
| Added to Steam by hand, a non-Steam game | Plays from your folder, with its art, launch options and Proton version |
| From [ROM Manager](/docs/plugin-setup#rom-manager) | Plays with the PC's [emulators](#emulators) and the seat's own saves |
| From another launcher, or with a custom emulator | Stays on your own desktop |

A seat looks for new games when it starts. After you add a game or a library, **Stop** the seat under
**Profiles**. It starts again when its player connects. Games for one profile alone are described in
[Each profile's own library](/docs/profile-library#games-only-one-profile-has).

A seat on [someone's own account](/docs/own-account) is different. It doesn't get your Steam
libraries or your non-Steam games. A Steam game has to be installed in that person's own Steam.

### Steam libraries on a seat

On a seat, Steam's **Storage** page lists your main library as **Host library** and your other
libraries under the names of their drives. It also lists the seat's own Steam folder.

- A game installed into one of your libraries is on every seat.
- A game installed into the seat's own folder is on that seat only.
- The star marks where Steam installs new games.

With **Seats update your games** off, seats can't install into your libraries. Steam on a seat then
also lists **Shared games**, a folder that every seat can install into. It is at
`/var/lib/punktfunk-seats/games` on the PC, and it stays in the list once it holds a game.

### A Steam game is missing on a seat

- **The library is on a drive that seats can't use.** It has to be formatted as btrfs, ext4, xfs,
  f2fs, or ZFS with OpenZFS 2.2 or later. Libraries on NTFS and exFAT drives stay hidden. Move the
  game to a library on another drive.
- **Steam on the PC is a Flatpak or Snap app.** That Steam can't open your libraries on a seat.
  Install your distribution's own Steam package.
- **The drive was connected after the seat started.** Stop the seat, and let its player connect
  again.

### A non-Steam game is missing on a seat

Click **Doctor** at the bottom of the **Profiles** page. It names each game that seats don't get, and
why. Find the reason here, fix it, then stop and start the seat.

| Doctor says | What to do |
|---|---|
| Its folder sits directly in your home folder | Move the game into a folder of its own that is one level deeper, such as `~/Games/MyGame`. Set the new path in Steam |
| Its folder's path has a character seats can't use | Rename the folder so that its path has none of these: `:` `"` `\` `%` `$` |
| Its program isn't inside its start folder | In Steam, set the game's start folder to the folder its program is in |
| It's in the Windows user folder of its Proton prefix, beside your saves | Move the game's folder next to `Program Files`, and set the new path in Steam |
| It starts in a Windows Steam you signed in to, or in a folder that holds one | In Steam, set the start folder to the game's own folder |
| It starts from a system folder | Add the game to the seat's own Steam. This happens with Flatpak apps, for example |
| Steam doesn't start it from a folder of its own | In Steam, set the start folder to the folder that holds only this game |
| Its launch options name your home folder | Remove that path from the game's launch options in Steam |
| Its folder belongs to another account | Copy the game to a folder of yours, and set the new path in Steam |
| You can't open its folder, or its files weren't found | Check in Steam that the path is right, and that your own user can start the game |
| Nobody had signed in to Steam on this seat when it started | Sign in to Steam on the seat, then stop and start it |

### Windows games you added by hand

On Linux, each Windows game has a **Proton prefix**: a folder with its own Windows drive and
settings. A seat plays a non-Steam Windows game with a copy of the prefix that you play it with.

| Question | Answer |
|---|---|
| Do I have to install its runtimes or codecs again? | No. What you installed into the prefix, with Protontricks for example, is there on the seat too. So are your Wine settings |
| Does the player see my saves and accounts? | No. Each seat starts with its own saves and sign-ins |
| Can a seat change my copy of the game? | No. What a game changes on a seat stays on that seat |
| I installed something into the prefix later. Do seats get it? | Seats that haven't started the game yet do. A seat that has already played it keeps its copy as it was |
| What if I never started the game myself? | Then there is no prefix to copy, and the seat makes a new one. It also does that when you signed in to a Windows Steam in that prefix |

A Steam game doesn't need this. It sets up a prefix of its own on each seat, as on any new PC.

### Emulators

Seats play with the emulators that Punktfunk installed on the PC. Each seat has its own saves.

- **An emulator from before you turned the setting on** stays on your own desktop until you
  reinstall it. Open **Library** → **Sources** → **Emulators** and click **Reinstall**. RPCS3,
  shadPS4, KytyPS5, Vita3K and Xenia Canary need no reinstall. They move over at the next daily
  update check.
- **An emulator you added with Use my copy** has to be in a folder outside your home folder. Every
  account must be able to open that folder, and only you may be able to change it. **Doctor** names a
  copy that seats can't run.

## Give a controller to a profile

A controller that you connect to the PC works on the PC's own desktop, and no seat can use it. You can
give it to a profile that has a seat. That seat's games then get the real controller, with rumble,
haptics, gyro and trackpads, and with a cable its own sound card too.

1. Plug the controller into the PC with a cable, plug in its wireless receiver, or pair it with the
   PC over Bluetooth and turn it on.
2. In the console, open **Profiles** and find the controller under **Controllers on this host**.
3. Under **Used by**, pick the profile. To take the controller back, pick **This host**.

A profile can have up to four such controllers. Wheels and flight sticks work too. A receiver such as
the Steam Controller Puck goes to the profile together with every controller on it.

- **Only that seat sees the controller.** The PC's own desktop doesn't. A controller that you give to
  your own profile also works at the PC while you are logged in there.
- **The seat has to run.** While it is stopped, nobody can use the controller.
- **It stays with the profile** after you unplug it, turn it off, restart the PC or update Punktfunk.
  If a wired controller has no serial number, Punktfunk recognizes it by its USB port, so keep it in
  that port.
- **Bluetooth and cable count separately.** A controller that you give to a profile over Bluetooth
  works on the PC's own desktop when you plug it in. Give it to the profile again to use the cable.
- **Its keyboard and mouse mode is off**, for example a Steam Controller's desktop mode.
- **It doesn't open Punktfunk's menu**, because the device that streams the seat doesn't see it.
- **It doesn't keep a seat running.** A seat that nobody streams still stops after **Stop an idle
  seat after**.

To tell two controllers of the same model apart, click the pencil beside the name and enter a new
one.

[Seats on Windows](/docs/windows-seats#a-controller-given-to-a-profile) lists what is different there.
If a controller stops working, see
[Controllers, keyboard and mouse](/docs/troubleshooting-input#my-controller-stopped-working-at-the-pc).

## Turn it off

Untick **Reachable without logging in** on **Profiles**. The host's files are copied back to your home
folder, and the host runs in your own desktop session again. The other seats stay on the PC, stopped.
They come back when you turn the setting on again.

## Troubleshooting

### The setting can't be ticked

The line under it says why:

| The console says | What to do |
|---|---|
| `Add … to the punktfunk-update group first` | Run the command from [step 1](#reachable-without-logging-in), then restart the PC |
| `Restart the host computer to finish adding …` | Restart the PC |
| `This install is missing the punktfunk-seats package` | Run the command it shows, then reload the page |
| `Reachable without logging in is on for …` | Another account on this PC turned it on. Turn it off from that account first |

### The host can't be reached after you turned it off

The console says `Turning this off didn't finish`. Turn the setting off once more.

### A profile shows Unavailable

Its seat didn't start. Wait half a minute, then pick the profile in the app again: that starts the
seat once more. If it fails again, click **Doctor** at the bottom of the **Profiles** page to see
what is wrong.
