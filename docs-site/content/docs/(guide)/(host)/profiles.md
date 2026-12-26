---
title: Profiles
description: Give each person on the host a profile, with their name on every session and, with seats, a desktop of their own. Covers how players pick one.
---

Give each person who plays on this host a profile: their name on every session, their own play
stats, and with seats a desktop, Steam and controllers of their own. A host starts with one
profile, the owner, named after you. While it is the only one, nothing changes for anyone.

## Add a profile

1. In the [web console](/docs/web-console), open **Profiles** → **Add profile**.
2. Enter a **Name**, pick a **Color**, and add a picture if you like.
3. Under **Where this profile plays**, pick one:
   - **Shares Alex's desktop**, where Alex is you, the owner: the same desktop, Steam and games,
     under another name. On a Mac host this is the only choice.
   - **Own account (take turns)**, on any edition of Windows: its own Windows account, Steam and
     saves, one person at a time. See [On Windows](#on-windows).
   - **Own desktop**: a desktop of its own that plays at the same time as the others, with its own
     Steam and controllers. It needs [Windows Server](#on-windows-server) or [Linux](#on-linux).
     **New account** lets Punktfunk create the account; **Existing account** uses someone's own
     account on this PC.

On Linux, **Own desktop** stays greyed out until [**Reachable without logging in**](#on-linux) is
on. A host holds up to 8 profiles, and no two can share a name.

## On Windows

**Own account (take turns)** ties a profile to a Windows account on this PC. When someone picks
the profile, Punktfunk switches the PC to that account and streams it, the way Windows' own
**Switch user** does. Each person keeps their own desktop, Steam and saves, but only one person
streams at a time. You don't need Windows Server, Remote Desktop or an extra licence. To play at
the same time, see [On Windows Server](#on-windows-server).

1. In Windows, create an account for each person (**Settings → Accounts → Other users**) and sign
   in to each one once, so Windows has it ready. They don't have to stay signed in.
2. In the console, choose **Add profile** → **Own account (take turns)** and pick the person's
   account under **Which Windows account**. Repeat for each person.

While the PC switches over, the player sees `Switching to Kid…`, and the stream starts once the
switch is done. The owner profile switches nobody: it streams whoever is signed in at the PC,
which is what you want when you play at the PC itself.

An account has to have been signed in since the PC last started before a profile can switch to
it. Until then, the profile reads `Sign in to Kid's Windows account on the host computer first.`

Each person needs their own Steam account; [Steam Families](https://store.steampowered.com/families)
shares the games.

## On Windows Server

An **Own desktop** profile signs in to a Windows account of its own, so two people can play at
once without sharing a desktop. [Seats on Windows](/docs/windows-seats) covers what it needs, the
setup, using an existing account, and Steam on a seat.

## On Linux

**Reachable without logging in** makes the PC answer clients from the moment it boots, while the
lock screen stays on your monitor. When a paired device picks your profile, Punktfunk starts a
session of yours in the background and never touches the monitor. The same switch is what lets a
profile have a desktop of its own: an **Own desktop** profile is a separate Linux user with its
own Steam. Your own desktop counts toward the [seat limit](#how-many-seats).

1. Add your user to the group that may turn the switch on, then restart the PC. Logging out isn't
   enough, because the host keeps the groups it started with:

   ```sh
   sudo usermod -aG punktfunk-update $USER
   ```

   On SteamOS, run `bash ~/punktfunk/scripts/steamdeck/update.sh` in Konsole instead and enter
   your password. It sets the switch up and adds you to the group; restart once afterwards. On
   NixOS, set `services.punktfunk.seats.enable = true`, rebuild and restart: the users in
   `services.punktfunk.host.users` join the group.

2. Open **Profiles**, tick **Reachable without logging in** and confirm with the console password.
   The page reloads while the host restarts, and the console asks you to sign in again.

What changes once it is on:

- **The host's files move.** Its identity, pairings, profiles and console password are copied to
  `/var/lib/punktfunk`, and a `punktfunk` system user runs the host from then on. Display
  settings and hooks stay yours. Paired clients keep working, and the console keeps its port and
  password.
- **Your own desktop becomes the first seat**, with your library, plugins and Steam.
- **Your monitor comes first.** When you log in at the PC, the background session ends within a
  few seconds and your own session takes over. A stream on the background session ends and the
  client reconnects. Nothing on your monitor is closed.
- **Seats play your Steam games.** Every seat's Steam plays, updates and runs Proton from your
  Steam libraries while the files stay yours. A library on a filesystem other than btrfs, ext4,
  xfs, f2fs or ZFS (OpenZFS 2.2 or later) stays hidden from seats.

  Steam's **Storage** page on a seat lists the seat's own Steam folder, your main library as
  **Host library**, and your other libraries under their drives' names. A game installed into one
  of your libraries is on every seat. A game in the seat's own folder is on that seat only. The
  star marks where Steam installs.

  With **Seats update your games** off, seats can't install into your libraries. They then see
  **Shared games**, a folder at `/var/lib/punktfunk-seats/games` that every seat can install into.
  Once it holds a game, it stays on the page whatever the setting.
- **Seats get your non-Steam games**, with their art, launch options and Proton version. A seat
  plays them from your folder, and what a game writes there goes to the seat's own copy. Seats
  don't get a game when:
  - Steam starts it from no folder, from your home folder, from a folder directly in it (such as
    Downloads), or from a folder that holds it (such as `/home`)
  - its folder belongs to another account, or can't be opened by you
  - its folder holds your Steam folder (such as `~/.local/share`) or is a whole `steamapps` or
    `compatdata` folder, or lies inside Steam's `config` or `userdata`, which hold your Steam
    sign-in
  - its folder's path has `:`, `"`, `\`, `%` or `$` in it
  - its program isn't inside its folder, or its launch options name your home

  A game inside a Steam library reaches seats too, and so does a Windows game you installed with
  Proton, which sits in a Proton prefix there. A seat runs a Windows game in a copy of the prefix
  your Steam runs it in, wherever the game's files are. The copy has what you installed into that
  prefix, such as the runtimes and codecs Protontricks adds, and your Wine settings. It leaves
  out your `users` folder and the rest of your per-user registry, which hold your saves and
  sign-ins, so each player starts with their own, and what a seat changes stays on that seat.
  A prefix belongs to one game, so what you install into it reaches seats for that game. A seat
  that has already played the game keeps its copy as it was: what you install into the prefix
  later reaches the seats that start the game for the first time after that. When the prefix
  holds a Windows Steam you signed in to, or you haven't started the game yet, a seat makes a
  prefix of its own. Two places in a prefix stay yours:
  - **The Windows user folder**, `drive_c/users`, unless the game has a folder of its own there,
    such as `Downloads/My Game` or `AppData/Local/Programs/My Game`. To share a game from
    elsewhere in it, move its folder next to `Program Files` and set the new path in Steam.
  - **A Windows Steam you signed in to**, except the games in its `steamapps/common`.

  **Doctor** lists the games seats don't get and why. A seat on someone's own account keeps its
  own games.
- **Seats use the PC's emulators.** ROM Manager games play with the PC's shared emulators and
  each seat's own saves. An emulator installed before you turned this on stays on your desktop
  until you reinstall it under **Library** → **Sources** → **Emulators**; RPCS3, shadPS4, KytyPS5,
  Vita3K and Xenia Canary move over by themselves at the daily update check. A **Use my copy**
  emulator reaches seats when it is outside your home folder, every account can open it, and no
  other account can change it or a folder above it; **Doctor** names a copy that doesn't fit.
  Custom emulators and games from other launchers stay on your desktop.
- **A seat has Game Mode too.** **Return to Gaming Mode** on a seat's desktop opens Steam's Game
  Mode on that seat, and Steam's **Switch to Desktop** goes back, without ending the stream or
  touching the PC's own session. A seat starts in the mode it was last in.

A seat picks up a library change, such as a non-Steam game you added, the next time it starts:
**Stop** it under **Profiles**, and it starts again when its player connects. A seat whose Steam
had nobody signed in when it started gets your non-Steam games the same way. Change the library
on your own **Library** page; another seat's is read only.

Turning it off copies the files back to your home, and your own host serves the PC again. The
other profiles' seats stay on the PC, stopped, and come back when you turn it on again.

| Check | Fix |
|---|---|
| The switch says `Add … to the punktfunk-update group first` | Run the command in step 1, restart, then try again. |
| The switch is greyed out, with a line under it | The line names what this PC is missing and the command that adds it. Reload the page afterwards. |
| A profile shows **Unavailable** | Its seat didn't start. **Doctor** names the failing check. |

### A seat on someone's own account

**Existing account** under **Own desktop** plays on a person's own login on this PC, and only
their password or a device they signed in can open it. [Someone's own account](/docs/own-account)
covers adding one, what the person sees when they connect, and signing devices out.

### Give a controller plugged into the PC to a profile

A controller plugged into the PC's own USB port belongs to the PC's desktop, and no seat can use
it. Give it to a profile that has a seat, and that seat's games get the real controller, with
rumble, haptics, gyro, trackpads and its own sound card.

1. Plug the controller into the PC and open **Profiles**.
2. In **Controllers on this host**, open **Used by** on the controller's row and pick the profile.
   **This host** gives it back to the PC.

**Rename** on a row tells two controllers of the same model apart; an empty name brings back the
original.

- Only that profile's seat sees the controller, and the PC's desktop doesn't see it even for a
  moment after a replug. A controller given to your own profile also works at the PC's desktop
  while you're signed in there.
- It changes hands only when you change it here, and it reconnects once each time. While the
  profile's seat is stopped, nobody can use it.
- It stays with the profile across replugs, restarts and updates. A controller without a serial
  number is recognised by its USB port, so keep it in that port.
- Only USB game controllers can be given, wheels and flight sticks included, up to four per
  profile. A wireless receiver such as a Steam Controller Puck goes with every controller on it.
  Bluetooth controllers can't be given.
- While a profile holds a controller, the controller's keyboard and mouse emulation (a Steam
  Controller's desktop mode) is off for everyone.

The client that streams the seat never sees the controller. The controller can't open
Punktfunk's menu, it isn't listed under **Diagnostics** → **Controllers**, and using it doesn't
count as playing, so a seat nobody streams still stops after **Stop an idle seat after**.

A few things differ on Windows: see
[Seats on Windows](/docs/windows-seats#a-controller-given-to-a-profile). If a controller stops
working, [Input & controllers](/docs/troubleshooting-input#my-controller-stopped-working-at-the-pc)
has the fixes.

## What a seat can do

A player who picks a stopped seat sees `Getting Kid's desktop ready…` while it starts. On a
profile's card, **Start**, **Stop** and **End stream** do the same by hand; **End stream** keeps
the seat running.

A seat's desktop is one virtual screen at its player's resolution. It never shows on, turns off
or powers down a monitor of this PC, so a seat has no [screen roles](/docs/client-settings#screen):
the **Screen** section a client shows for the host offers only **Own screen**, whatever the
device's access. A second device on the same seat shares the screen when its **A second device connects**
is **Shares the screen**; otherwise it is told the seat is busy. Only the owner's desktop follows
**Displays**. Of a device's own display settings, only **Largest screen this device gets**, the
scale, **A second device connects** and (on Linux) **Remember display settings** carry over to a
seat. With **Browser streaming** on, a browser plays on its profile's seat too, on the seat's own
[port](/docs/ports).

All seats share one set of **Seats** settings on **Host**, shown while seats are on:

- **Seat limit**: the most seats the PC holds. [How many seats](#how-many-seats) has what a
  higher limit costs.
- **Seats kept warm**: how many of the most recent players' seats start with the host.
- **Stop an idle seat after**: 240 minutes by default; 0 never stops one. Your own seat never
  stops for this. A seat on [someone's own account](/docs/own-account) never stops for this and
  never starts warm.
- **End a seat's stream when its game exits**: when off, the stream shows the seat's desktop
  instead. A profile can [pick its own](#change-or-remove-a-profile).
- **Highest mode per seat**, such as `2560x1440@120`. A device's own cap outranks it.
- **Seats update your games** (Linux): when off, seats play the games you installed but can't
  update them or install into your libraries. A seat picks up a change the next time it starts.

## How many seats

**Seat limit** is the most seats the PC holds: 6 until you change it, 8 at most. At the limit,
**Add profile** refuses another **Own desktop**. **Restart Punktfunk** applies a change.

All seats share the one graphics card, so the limit is how many seats can exist, not how many
play well at once. Seats five to eight use [ports](/docs/ports) of their own.

| | Linux | Windows Server |
|---|---|---|
| Where to set it | **Host** only: a `host.env` line doesn't reach the seats | **Host**, or `PUNKTFUNK_SEAT_LIMIT` in [`host.env`](/docs/configuration#hostenv) |
| What counts | Every seat, yours included | Every seat |
| A higher limit | Costs nothing until the seats exist | Sets displays aside for seats at once: see the table below |
| A lower limit | Removes no seat, and every seat keeps starting | Removes no seat. One added as the fifth or later may not start until you raise it again |

On Windows the host keeps a display for each device that streams your own desktop, so Windows
remembers its scale and its place among your monitors. With seats on, 11 of those displays are
left at a limit of 1 to 4, and one fewer for each seat above four, down to 7 at a limit of 8.
With more devices than displays, the device that streamed longest ago gives its display to the
next one, and Windows sets that display up from scratch.

## Each profile's own library

Every profile plays the same games, and each can arrange them its own way. Once the host has a
second profile, the **Library** title becomes a menu (**Anna's library ▾**) that lists every
profile. Your choice stays as you move between pages. In Anna's library you can:

- **Hide for Anna**: the game leaves Anna's shelf and can't be started as Anna. **Show for Anna
  again** brings it back.
- Set a game's **Stream** settings for Anna alone. They are marked **Only for Anna**, and **Use
  Alex's setting** removes them.
- Pick Anna's own cover or artwork for a game; **Use Alex's picture** removes it.
- Under **Sources**, turn a source off to hide all its games from Anna.

A profile can only narrow your library. A game you hide, or a source you turn off, in your own
library is hidden for everyone and shows as **Turned off in Alex's library**. Shared games are
added, edited, installed and removed in your own library, which the link under the title opens.
None of this needs the profile's desktop to be running.

A profile with a desktop of its own on a **New account** can also have games nobody else has.
**Add game for Kid** adds a game or a command that is stored on Kid's desktop and runs there as
Kid. It is marked **Only for Kid** and stays on Kid's shelf whether the desktop is running or not.
Adding, changing or deleting one starts Kid's desktop first, which takes about 20 seconds, and a
cover picked from a file on that desktop shows only while it runs. A profile on
[someone's own account](/docs/own-account) can't have these, because a game added from the console
would run as that person.

### Limit a profile by age rating

In the profile's menu, open **Edit** and pick an **Age limit**, for example `PEGI 12`. The
profile's library then holds only games rated up to it, on every device, and nothing else can be
started as that profile.

- A game rated by another board counts by its age: under `PEGI 12`, a game with only `ESRB E10+`
  shows and one with only `ESRB T` doesn't.
- A game with no rating is held back until you allow it. So is every game that exists only on the
  profile's own desktop.
- In that profile's library in the console, held-back games are dimmed and marked **Held back**.
  **Allow for Kid** on one lets it through, and **No longer allow for Kid** takes that back. The
  age filter's **Held back** lists them all.
- An older app that names no profile plays as the host's default profile. With a limit on that
  profile, it sees the limited library too.

Only you can change the limit, in your console. The person playing can't change it from an app or
from [their own console](/docs/own-account).

The limit covers the library. It doesn't lock the profile's desktop: a game opened there, or from
Steam's own window, starts as usual. And a device can still pick another profile, so
[lock](#lock-a-profile) those you don't want opened. Moonlight always shows the owner's library.

The Apple, Android, Linux and Windows apps show players the library of the profile they play as.
Hiding a game keeps a shelf tidy; it isn't a lock. A player who picks another profile sees that
profile's games, and a person on [their own account](/docs/own-account) can change their own copy.

**Plugins** and **Automation** follow the same menu for a profile with a desktop of its own.

## How players pick

On a host with two or more profiles, the Apple and Android apps, the browser client and the
controller interface ask **Who's playing on Living Room PC?** each time they connect:

- Turn on **Remember on this device** below the profiles to stop being asked on that host.
- **Switch profile…** in the host's menu changes the pick or sets **Ask every time**. In the
  controller interface it is the button under a host card, **Playing as Kid** or **Who's
  playing?**, and the option is called **Always ask**.
- On **Games**, the controller interface's pill with the host's name opens **Host and profile**:
  pick the host whose games show and who plays there.

The Linux and Windows apps ask on the first connect and remember the answer for that host.
**Switch profile…** in the host's menu changes it.

Elsewhere:

- `as=` in a [`punktfunk://` link](/docs/presets-and-links), or
  [`--as`](/docs/clients#scripting-the-punktfunk-cli) on the command line, plays as a profile for
  one connect.
- The [Decky plugin](/docs/steam-deck) lists the profiles in a host row's **▾** menu. Picking one
  streams as that profile this time.
- [Moonlight](/docs/moonlight) and other clients that don't ask play as the default profile. That
  is the owner, until you pick **Make default** in another profile's menu.

Anyone on a paired device may pick any profile, except one you [lock](#lock-a-profile) and one on
[someone's own account](/docs/own-account), which asks for that person's password. What a device
may do still depends on its [access level](/docs/access-levels).

### Two profiles of one host at once

The Linux app streams a second profile beside the first, in its own window. Click the host again,
or press **Connect** on its page, and pick who plays. Your saved pick stays as it is.

At least one of the two needs an **Own desktop**. The owner, the profiles that share the owner's
desktop and the ones that take turns play one at a time. A host with nobody free says **A stream is
already running**.

## Lock a profile

A locked profile opens only on the devices you choose.

1. In the profile's menu, choose **Lock profile**. For the owner it reads **Lock Alex's
   desktop**.
2. Under **Allowed devices**, tick the paired devices, Punktfunk or Moonlight, that may open it.
   To let other devices in by typing a code, fill in **PIN (optional)**.
3. Click **Lock**.

To change a lock later, click **Locked** beside the profile's name. There you can **Add a
device**, set or change the PIN, sign a device out, or **Unlock**. Adding a device, setting a PIN
and unlocking ask for the console password.

- A device on the list opens the profile as before. Any other device doesn't see it in its
  picker, and a connect that names it is told `This device can't open this profile. Ask the
  host's owner to add it.`
- A **PIN** is 4 to 8 digits. A locked profile with a PIN shows in every device's picker, and the
  right PIN lets a device in for the visit, or until you sign it out if it stays signed in. A
  device with a fingerprint reader or face unlock can use that from then on. An app too old to
  send a PIN says `This profile needs a PIN, and this version of Punktfunk can't send one. Update
  Punktfunk on this device.`
- After ten wrong PINs for one profile within 15 minutes, from any devices, PIN entry stops for a
  while. Each further ten double the wait, up to a day, until someone enters the right PIN or you
  set a new one. The devices on the list can still open the profile.
- Signing a device out ends its session. So does locking a profile the device is playing, unless
  you keep that device when you lock.
- The devices on the list can hide a game from this profile's shelf with **Hide for Kid** in the
  game's menu, and bring it back from **Hidden for Kid**. The Apple, Android, Linux and Windows
  apps and the controller interface offer this.
- Locking the owner profile also limits Moonlight to the Moonlight devices on its list. Moonlight
  can't enter a PIN.
- A profile that shares your desktop uses your lock, your devices and your PIN: one desktop, one
  lock. A take-turns profile on its own Windows account has a lock of its own.
- **Unlock** keeps the PIN, and the same devices are already ticked the next time you lock.

The locks are kept in `profile-locks.json` beside the host's pairings, and only the host can read
the file. If the host can't read it, every profile stays locked and the console says so: fix the
file or remove it. Removing it unlocks every profile.

## Where a profile shows

- **Now** on **Home** shows the player's picture and name before the device, once the host has two
  profiles.
- **Devices** → **Approve** names the profile a waiting device asks to play as.
- The [game library](/docs/game-library#play-stats) counts each profile's play time beside the
  totals.
- [Hooks and events](/docs/automation) carry the profile of the session.

## Change or remove a profile

In the profile's menu: **Edit**, **Choose picture** or **Remove picture** (PNG or JPEG under
1 MB), **Make default** and **Remove**. **Edit** changes the name, the color and the
[age limit](#limit-a-profile-by-age-rating). For a profile with a desktop of its own, it also has
**When the game exits**, and on a Linux host **When Kid connects**: **Opens the desktop** or
**Opens Big Picture**. **As the host does** follows **End a seat's stream when
its game exits**; **End the stream** and **Keep streaming** set it for this profile alone. On
[someone's own account](/docs/own-account), a game's exit always goes back to their desktop.

**Remove** asks for the console password and ends every session playing as that profile with
"Your profile was removed by the host's owner." What else goes depends on the profile:

- **Own desktop** on a **New account**: that account and its files are deleted too.
- **Own desktop** on an **Existing account**, or **Own account (take turns)**: the account and its
  files stay on the PC.
- A profile named Kid whose own Steam the host still keeps: **Also delete Kid's Steam and saved
  games on this host** erases that Steam too. Without it, the files stay on the host.

The owner can't be removed.
