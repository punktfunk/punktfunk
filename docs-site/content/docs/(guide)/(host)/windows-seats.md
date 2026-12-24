---
title: Seats on Windows
description: Let several people play on one Windows Server PC at the same time, each on a desktop of their own — what it needs, how to set it up from a fresh install, and what to do when a seat won't start.
---

A seat gives a [profile](/docs/profiles) a Windows desktop of its own, so several people can
play on one PC **at the same time**, each with their own games, Steam and saves. The host's
**Seat limit** sets [how many seats](/docs/profiles#how-many-seats) it can have. Playing at the
same time needs **Windows Server** (see [Windows 11](#windows-11)). If the people sharing the PC
take turns, use [take-turns profiles](/docs/profiles#on-windows) instead; they work on any edition
of Windows.

## What you need

| | |
|---|---|
| Windows | **Windows Server 2025** or newer, installed with Desktop Experience. |
| Graphics card | One that encodes video, as for any host, with its driver installed. All seats share it. |
| Remote Desktop | The **Remote Desktop Session Host** role with a licensing mode. **Set up Remote Desktop** below installs both. |
| Licences | A Remote Desktop Services CAL for every player ([Microsoft's rules](https://learn.microsoft.com/windows-server/remote/remote-desktop-services/rds-client-access-license)). Windows lets seats sign in for 120 days without a licence server; after that, they need CALs from [a licence server](https://learn.microsoft.com/windows-server/remote/remote-desktop-services/rds-activate-license-server). **Doctor** counts down the days. |
| Steam | Installed in its usual folder, `C:\Program Files (x86)\Steam`, and opened once. Seats get their sound and their Steam games from it. |

Each seat signs in to a Windows account of its own, `pf_seat1` to `pf_seat8`, which Punktfunk
creates and manages. Nobody signs in to those accounts by hand.

A seat can use an account this PC already has instead: an account with its own Steam
and saves. Sign the account out first. Then, under **Add profile**, pick **Own desktop**, then
**Existing account**, and enter the account and its Windows password. Punktfunk stores the password
encrypted on this PC.

- While the account is a seat, nobody can sign in to it at the PC. The seat doesn't start while
  someone is signed in to the account another way.
- An administrator's account can be a seat, as long as another administrator can still sign in at
  the PC. See [Games that need administrator rights](#games-that-need-administrator-rights).
- Only the player can set this seat's [hooks](/docs/automation#hooks), from the seat's own desktop.
- If Windows wants the password changed, remove the profile, sign in to the account at the PC and
  change the password, then add the profile again.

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

Turning seats on installs the seat display driver, turns on Remote Desktop (for this PC only,
unless you allow it from the network) and records Remote Desktop's certificate.

## Play on a seat

Players connect to this PC from its usual host card, and pick their profile when the app asks
who's playing. The host sends each player on to their seat.

The first connection to a stopped seat shows `Getting Kid's desktop ready…` for up to a minute
while Windows signs the seat in. [Moonlight](/docs/moonlight) and other apps that can't pick a
profile play on the owner's desktop. A seat streams the game's sound, but a player's microphone
doesn't reach a seat.

On **Profiles**, a seat's card has **Start**, **Stop** and **End stream**. A seat nobody plays on
stops after the time set in **Stop an idle seat after**, under **Host** → **Seats**. Everything
else a seat can do, the same as on Linux, is under
[What a seat can do](/docs/profiles#what-a-seat-can-do).

A seat's player opens their own Punktfunk console from the seat's desktop, with **Open web
console** in the tray. On its **Plugins** page they can install plugins from the Punktfunk store
and turn them on. Plugins run as the seat's account, each in its own sandbox, while the seat runs.
On a seat that uses an existing account, only the player can install plugins.

## Steam on a seat

Only one Steam can run on a Windows PC under its usual name: starting a second one closes the
first. So each seat gets its own copy of the PC's Steam, and Punktfunk points every usual way of
opening Steam on a seat at that copy:

- the shared **Steam** icon on the desktop and in the Start menu,
- `steam://` links, such as a game's desktop shortcut,
- **Run Steam when my computer starts** in the seat's Steam,
- games started from Punktfunk's library.

While seats are on, the shared Steam icons start `punktfunk-tray.exe --steam`, which opens the
seat's copy on a seat and the PC's own Steam for everyone else. Turning seats off puts the icons
back. A seat's copy is made the first time the seat starts; until the copy is ready, Steam games
don't start on that seat.

Sign in to Steam once on each seat. One Steam account can play on only one seat at a time, so each
player needs an account of their own; [Steam Families](https://store.steampowered.com/families)
shares the games. Seats don't install games twice: their Steam lists the PC's game folders first.

A seat Punktfunk made also sees, in its own Steam, the non-Steam games added to the PC's Steam,
with their art and launch options. It gets the ones its account can open; a game kept in someone's
user folder stays theirs. **Doctor** lists the games seats don't get and why. A seat picks up
changes, such as a game you added, the next time it starts: **Stop** it under **Profiles**, and
it starts again when its player connects. A seat whose Steam had nobody signed in when it started
gets the games the same way.

Don't pin `steam.exe` from `C:\Program Files (x86)\Steam` on a seat, or start it from File Explorer:
that starts the PC's Steam and closes the other one.

Two cases need care ([#1873](https://git.unom.io/unom/punktfunk/issues/1873)). Starting Steam on
the PC itself closes a seat's Steam, so start the PC's Steam first. And a Steam that is already
open on a seat ignores shortcuts, links and library launches: open it from its tray icon and start
the game there.

## Games from other launchers

A seat's library is the PC's library, without the games that only the owner's account can start:

| Source | On a seat |
|---|---|
| Steam, and non-Steam games in the PC's Steam | Yes, see [Steam on a seat](#steam-on-a-seat). |
| GOG | Yes. |
| Epic, Xbox, Ubisoft Connect, EA app, Battle.net, Rockstar | Yes, through the launcher: it has to run on the seat, with the player signed in. |
| Playnite, Heroic, Amazon Games, itch, Hydra, Windows games | No. These launchers keep their games and sign-in in the owner's account. |

To play one of the last group on a seat, add the game itself:

- Press [**Add game for Kid**](/docs/profiles#each-profiles-own-library) in the console and enter
  the path of the game's `.exe` as its command.
- Or add the `.exe` to the PC's own Steam as a non-Steam game, then stop and start the seat.
- Or install the launcher's plugin from the seat's own console, if the player uses that launcher
  on the seat.

The seat's account must be able to open the game's folder. A folder on a second drive usually
works; one inside another person's user folder doesn't.

### Games that need administrator rights

The accounts Punktfunk makes are standard accounts, so they can't start a game that needs
administrator rights. To allow it, add the seat's account, such as `pf_seat1`, to the
**Administrators** group in Windows, then stop and start the seat. Windows asks the player each
time such a game starts, and **Yes** starts it.

An administrator can change the whole PC, open the other seats' files and read Punktfunk's own
settings. Do this only for a player you would trust at the PC itself. **Doctor** names the seats
whose account is an administrator.

## Windows 11

Windows 11 runs one desktop at a time, so two people can't play on it at once. It can still give
each person their own account, Steam and saves, and they take turns: under **Add profile**, pick
**Own account (take turns)** and choose a Windows account (see
[take-turns profiles](/docs/profiles#on-windows)). **Own desktop**, a seat for playing at the same
time, shows **Needs Windows Server**, and turning seats on is refused with a message that this is
a desktop edition of Windows.

Windows 11's [terms](https://www.microsoft.com/en-us/useterms) license it "for use by one person at
a time", so running several seats on it at once breaks those terms. Punktfunk doesn't include,
install or recommend a Remote Desktop wrapper such as TermWrap. On a PC that already has one, seats
do turn on, without support, and with a warning that playing at the same time is supported only
on Windows Server.

## Troubleshooting

**Profiles** shows the doctor's verdict under the profile cards. Press **Doctor** to see every
check: the PC's own checks first, then one group for each seat, each with the next step. A seat's
own log is `C:\ProgramData\punktfunk\seats\hosts\<seat id>\host.log`; Administrators can read
it.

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

### Steam closes on another seat

That Steam was started as the PC's own, from `steam.exe` itself. Start Steam from the **Steam**
icon on the desktop or in the Start menu, or from Punktfunk's library.

### A game loses its controller when someone else switches apps

The game reads controllers through Microsoft GameInput, which gives them to whichever app came to
the front last, on any seat or on the PC itself. **Players keep their controllers** under
**Host** → **Seats**, on by default, lets every game keep its controller in the background. A game
picks this up the next time it starts, so restart any game that was already running.

### A controller plugged into the PC appears on a seat

Controllers plugged into the PC belong to the PC's own desktop, and a seat's games and Steam don't
list them. Windows leaves two exceptions. Games on a seat that use Windows.Gaming.Input still list
an Xbox controller plugged into the PC, though they get no input from it. And plugging an Xbox
controller into the PC while a seat already has its controller makes that seat's controller
player 2 in XInput games until the seat next connects.

### A controller given to a profile

[Give a controller plugged into the PC to a profile](/docs/profiles#give-a-controller-plugged-into-the-pc-to-a-profile)
works on Windows too. Windows hides a given controller from the PC's desktop and from the other
seats, but doesn't block them from it. So these things differ from Linux:

- **Raw Input at the PC.** A game or a browser tab on the PC's desktop that reads controllers
  through Raw Input still gets the controller's input. Steam, and games that use XInput,
  DirectInput or GameInput there, don't list it.
- **Xbox controllers.** Games on the PC's desktop that use Windows.Gaming.Input still list a given
  Xbox controller.
- **Sound.** The controller's own sound device stays with the PC. A DualSense's speaker and audio
  haptics don't follow it to the seat.
- **Right after plugging in.** The PC's desktop can list the controller for a moment before it
  is hidden. An app there that opens it in that moment keeps it until the controller is
  unplugged or given to someone else.
- **Ports.** A controller without a serial number is recognised by its USB port. A second
  controller that reports the same serial number as another counts as a separate controller.

### A seat has no sound

Steam's audio drivers aren't on this PC: Steam is missing, or was installed but never opened.
Install Steam, open it once, then stop and start the seat.

### Seats stream without a picture

Windows' own Remote Desktop display driver is newer than Punktfunk's. Update Punktfunk.

### Remote Desktop's days without a licence server are over

Windows lets seats sign in for 120 days without a licence server. Set one up with a CAL for every
player: [Activate the Remote Desktop Services license server](https://learn.microsoft.com/windows-server/remote/remote-desktop-services/rds-activate-license-server).

## Turn seats off

Untick **Seats are on** under **Profiles** → **Seats**. Every seat stops, and Remote Desktop goes
back to how it was before. Uninstalling Punktfunk does the same. A seat's Windows account and its
files are deleted when you remove its profile. Removing a profile on an existing account leaves the
account alone: the account, its files and its Steam copy stay.
