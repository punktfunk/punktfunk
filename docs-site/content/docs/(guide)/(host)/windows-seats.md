---
title: Seats on Windows
description: Let several people play on one Windows PC at the same time, each on a desktop of their own.
---

A **seat** is a Windows desktop of a player's own on the host, with its own games, Steam and saves.
With seats, several people can play on one PC at the same time. Each seat belongs to a
[profile](/docs/profiles).

Microsoft decides how many desktops Windows runs at once, and that depends on the edition:

| The PC runs | Seats |
|---|---|
| **Windows Server 2025** or newer | Supported. Windows runs several desktops at once, and every player needs a Remote Desktop license |
| **Windows 11** | Not supported, but possible. Windows stops at one desktop, and Punktfunk doesn't change that. Seats work if you lift the limit yourself: read [Windows 11](#windows-11) first |

If the people who share the PC take turns, you don't need seats.
[**Own account (take turns)**](/docs/profiles#on-windows) works on every edition of Windows, and each
person still has their own Steam and saves.

## What you need

This list is for Windows Server. For a PC with Windows 11, read [Windows 11](#windows-11) first.

| | |
|---|---|
| Windows | **Windows Server 2025** or newer, installed with Desktop Experience |
| Graphics card | One that encodes video, as for any host, with its driver installed. All seats share it |
| Remote Desktop | The **Remote Desktop Session Host** role with a licensing mode. **Set up Remote Desktop**, described below, installs both |
| Licenses | A Remote Desktop Services license (CAL) for every player ([Microsoft's rules](https://learn.microsoft.com/windows-server/remote/remote-desktop-services/rds-client-access-license)), from [a license server](https://learn.microsoft.com/windows-server/remote/remote-desktop-services/rds-activate-license-server). Seats work for the first 120 days without a license server. **Doctor** counts down the days |
| Steam | Installed in its usual folder, `C:\Program Files (x86)\Steam`, and opened once. Seats get their sound and their Steam games from it |

## Prepare Windows Server

A fresh Windows Server needs three things before you install the host:

1. Install your graphics card's driver. Until you do, Windows shows the card as **Microsoft Basic
   Display Adapter**, and seats find no graphics card.
2. Set the network to **Private**. A fresh Windows Server marks its network as Public, and then no
   other computer can reach the host or its console: see
   [No client can reach a Windows host](/docs/troubleshooting#windows-firewall).
3. Install Steam, open it once and wait for its sign-in window. That first start installs the audio
   drivers that seats play sound through. Nobody has to sign in.

## Set up seats

1. [Install the host](/docs/windows-host) and open the [web console](/docs/web-console).
2. Open **Profiles** → **Seats**. The list shows what this PC has and what is missing.
3. If Remote Desktop Session Host or its licensing is missing, press **Set up Remote Desktop**. It
   installs the role, which takes a few minutes. When the list says to restart the host, press
   **Restart host**; the whole PC restarts. Then open **Profiles** → **Seats** again and press
   **Set up Remote Desktop** once more: it sets licensing to Per User and turns seats on.
4. If nothing is missing, tick **Seats are on**. Leave **Allow Remote Desktop from the network** as
   you find it: it starts ticked on a server you already manage over Remote Desktop, and unticking
   it cuts that access off.
5. Close **Seats**, press **Add profile**, and pick **Own desktop**. Repeat for each player.

Turning seats on installs a display driver for them. It also turns on Remote Desktop, for this PC only
unless you allow it from the network. How many seats a host can have is under
[How many seats](/docs/profiles#how-many-seats).

### The account a seat uses

With **New account**, Punktfunk creates a Windows account for the seat and manages it. These accounts
are called `pf_seat1` to `pf_seat8`, and nobody signs in to them by hand.

With **Existing account**, the seat uses an account this PC already has, with its Steam and saves:

1. Sign the account out of Windows.
2. Under **Add profile**, pick **Own desktop**, then **Existing account**.
3. Enter the account and its Windows password. Punktfunk stores the password encrypted on this PC.

- While the account is a seat, nobody can sign in to it at the PC. The seat also doesn't start while
  someone is signed in to that account in another way.
- An administrator's account can be a seat, as long as another administrator can still sign in at the
  PC. See [Games that need administrator rights](#games-that-need-administrator-rights).
- If Windows wants a new password for the account, remove the profile. Then sign in to the account at
  the PC, change the password, and add the profile again.

## Play on a seat

Players connect to this PC as usual and pick their profile when the app asks who's playing. The host
sends each player to their own seat.

A stopped seat takes up to a minute to start, while the app shows `Getting Kid's desktop ready…`.
[Moonlight](/docs/moonlight) and other apps that can't pick a profile play on the owner's desktop.
A seat streams the game's sound, but a player's microphone doesn't work on a seat.

What else a seat can do, and when it stops by itself, is the same as on Linux: see
[What a seat can do](/docs/profiles#what-a-seat-can-do).

A player can open their own part of the console from the seat's desktop, to hide games or install
[plugins](/docs/plugins): see
[What a player can change](/docs/profile-library#what-a-player-can-change). On a seat with an existing
account, only the player can install plugins and set [hooks](/docs/automation#hooks).

## Steam on a seat

Each seat has its own copy of the PC's Steam, so each player has their own sign-in and settings.
Punktfunk makes the copy the first time the seat starts. Steam games can't start on that seat until
the copy is ready.

- **Sign in to Steam once on each seat.** One Steam account can play on only one seat at a time, so
  each player needs their own. [Steam Families](https://store.steampowered.com/families) shares the
  games.
- **Games aren't installed twice.** A seat's Steam lists the PC's game folders first.
- **Non-Steam games** that you added to the PC's Steam are on the seats too, with their art and launch
  options. A seat on an existing account doesn't get them. A game in someone's user folder stays
  with that person.

A seat gets new non-Steam games the next time it starts. **Stop** it under **Profiles**, and it starts
again when its player connects. Do the same if nobody had signed in to Steam on the seat when it
started. **Doctor** lists the games that seats don't get, and why.

### Steam on the PC and on seats at the same time

Steam runs on the PC and on every seat side by side. Open and close it on each in any order: from its
icon, a `steam://` link, Punktfunk's library or another launcher. On a seat, all of these use the
seat's own copy.

If Steam was open on the PC when you turned seats on, close it there and open it again before anyone
plays on a seat. Otherwise, links, shortcuts and Punktfunk's library can't start a game in a Steam
that is already open on a seat. **Doctor** says so while that is the case.

## Games from other launchers

A seat's library is the PC's library, without the games that only the owner's account can start:

| Source | On a seat |
|---|---|
| Steam, and non-Steam games in the PC's Steam | Yes, see [Steam on a seat](#steam-on-a-seat). |
| GOG | Yes. |
| Epic, Xbox, Ubisoft Connect, EA app, Battle.net, Rockstar | Yes, through the launcher: it has to run on the seat, with the player signed in. |
| Playnite, Heroic, Amazon Games, itch, Hydra, Windows games | No. These launchers keep their games and sign-in in the owner's account. |

To play one of the last group on a seat, add the game itself:

- Press [**Add game for Kid**](/docs/profile-library#games-only-one-profile-has) in the console and
  enter the path of the game's `.exe` as its command. This works for a seat on a **New account**.
- Or add the `.exe` to the PC's own Steam as a non-Steam game, then stop and start the seat.
- Or let the player install the launcher's plugin in
  [their own part of the console](/docs/profile-library#what-a-player-can-change), if they use that
  launcher on the seat.

The seat's account must be able to open the game's folder. A folder on a second drive usually works. A
folder inside another person's user folder doesn't.

### Games that need administrator rights

The accounts Punktfunk makes are standard accounts, so they can't start a game that needs
administrator rights. To allow it, add the seat's account, such as `pf_seat1`, to the
**Administrators** group in Windows, then stop and start the seat. Windows asks the player each
time such a game starts, and **Yes** starts it.

An administrator can change the whole PC, open the other seats' files and read Punktfunk's own
settings. Do this only for a player you would trust at the PC itself. **Doctor** names the seats
whose account is an administrator.

## Windows 11

Windows 11 runs one desktop at a time. This limit comes from Microsoft, not from Punktfunk: seats
themselves work on Windows 11. While the limit is in place, **Own desktop** stays grayed out, with
**This edition of Windows runs one desktop at a time** under it, and people can
[take turns](/docs/profiles#on-windows).

Third-party tools patch Windows to lift the limit, for example a Remote Desktop wrapper such as
TermWrap. Punktfunk doesn't include, install or recommend one, for two reasons:

- **Microsoft doesn't allow it.** The
  [license terms of Windows 11](https://www.microsoft.com/content/dam/microsoft/usetm/documents/windows/11/oem-%28pre-installed%29/UseTerms_OEM_Windows_11_English.pdf)
  are "for use by one person at a time", and forbid you to "work around any technical restrictions or
  limitations in the software".
- **It changes a part of Windows that handles sign-ins.** You have to trust the tool, and a Windows
  update can break it.

Whether you use such a tool on your PC is your decision and your responsibility. We can't help with
the tool itself.

### Turn on seats when the limit is lifted

1. Open **Profiles** → **Seats** in the [web console](/docs/web-console). The list says that a Remote
   Desktop wrapper lets this edition of Windows run seats.
2. Tick **Seats are on**.
3. Close **Seats**, press **Add profile**, and pick **Own desktop**. Repeat for each player.

The rest of this page applies here too, except for the Remote Desktop role and its licenses. **Doctor**
keeps a warning that only Windows Server is supported.

Punktfunk recognizes a wrapper that Windows loads instead of its own `termsrv.dll`. If a tool edited
`termsrv.dll` itself, Punktfunk can't tell, and **Own desktop** stays grayed out.

## Troubleshooting

Press **Doctor** at the bottom of the **Profiles** page. It checks the PC first and then each seat, and
every line says what to do next. A seat's own log is
`C:\ProgramData\punktfunk\seats\hosts\<seat id>\host.log`. Administrators can read it.

### The console doesn't open from another computer

Windows marks the server's network as Public, and the host's firewall rules don't apply there.
[Set it to Private](/docs/troubleshooting#windows-firewall).

### No graphics card was found

The card's driver isn't installed, so Windows runs it as **Microsoft Basic Display Adapter**.
Install the driver from the card's maker.

### Remote Desktop Session Host isn't installed

Press **Set up Remote Desktop** under **Profiles** → **Seats**. Installing **Remote Desktop
Licensing** alone isn't enough: Session Host is a separate part of the Remote Desktop Services
role.

### The seat display driver isn't installed

The next seat that starts reinstalls it. If the message stays, turn seats off and on again under
**Profiles** → **Seats**.

### Remote Desktop answered with a certificate that isn't this host's

Seats sign in only to a Remote Desktop that shows a certificate this PC holds, and they accept a
renewed certificate on their own. This message means another program is answering on Remote
Desktop's port: close it, then start the seat again.

### The seat didn't start in time

The message says which step the seat stopped at. **Doctor** names the failing check, and the
seat's log has the details.

### A seat on an existing account won't start

The line on the card names the next step. If the account's Windows password changed or expired, press
**Update password…** on the card and enter the new one. If the account is gone, or was deleted
and created again, remove the profile and add it again.

### Pairing isn't armed, or the library doesn't load

The app connected to a seat directly. Remove the seat's host card, connect to the PC itself and
pick the profile.

### A game loses its controller when someone else switches apps

The game reads controllers through Microsoft GameInput, which gives them to the app that came to the
front last, on any seat or on the PC itself. Make sure that **Players keep their controllers** is on
under **Host** → **Seats**. It is on by default. Then restart the game.

### A controller plugged into the PC appears on a seat

A controller plugged into the PC belongs to the PC's own desktop. A seat's games and Steam don't list
it, except for these two cases with an Xbox controller:

- A game on a seat that uses Windows.Gaming.Input still lists it, but gets no input from it.
- When you plug it in while a seat already has a controller, that seat's controller can become player 2
  in XInput games. This lasts until the seat's player connects again.

### A controller given to a profile

You can [give a controller to a profile](/docs/linux-seats#give-a-controller-to-a-profile) on Windows
too, with the same steps. Windows hides that controller from the PC's desktop and from the other
seats, but it doesn't block them. So a few things differ from Linux:

- **Raw Input at the PC.** A game or a browser tab on the PC's desktop that reads controllers
  through Raw Input still gets the controller's input. Steam, and games that use XInput,
  DirectInput or GameInput there, don't list it.
- **Xbox controllers.** Games on the PC's desktop that use Windows.Gaming.Input still list a given
  Xbox controller.
- **Bluetooth.** A Bluetooth controller disconnects when you change who uses it, and when its seat
  stops. If it doesn't reconnect by itself, turn it back on.
- **Sound.** The controller's own sound device stays with the PC. A DualSense's speaker and audio
  haptics don't work on the seat.
- **Right after you connect it,** the PC's desktop can list the controller for a moment. An app that
  opens it in that moment keeps it until you disconnect the controller or give it to someone else.

### A seat has no sound

Steam's audio drivers aren't on this PC: Steam is missing, or was installed but never opened.
Install Steam, open it once, then stop and start the seat.

### Seats stream without a picture

Windows' own Remote Desktop display driver is newer than Punktfunk's. Update Punktfunk.

### Remote Desktop's days without a license server are over

Windows lets seats sign in for 120 days without a license server. Set one up with a CAL for every
player: [Activate the Remote Desktop Services license server](https://learn.microsoft.com/windows-server/remote/remote-desktop-services/rds-activate-license-server).

## Turn seats off

Untick **Seats are on** under **Profiles** → **Seats**. Every seat stops, and Remote Desktop goes
back to how it was before. Uninstalling Punktfunk does the same. A seat's Windows account and its
files are deleted when you remove its profile. Removing a profile on an existing account leaves the
account alone: the account, its files and its Steam copy stay.
