---
title: Profiles
description: Give each person who plays on your host a name, their own play time and, if you like, a desktop of their own.
---

Give each person who plays on this host a profile. It puts their name on every stream and counts
their own play time. It can also give them a Steam, saves and a desktop of their own.

A host starts with one profile, the owner, named after you. While it is the only one, nothing
changes for anyone.

A **seat** is a desktop of a player's own on the host, so several people can play at the same time.
Only a profile with **Own desktop** has one. If you aren't sure which kind of profile you need,
[Several people on one computer](/docs/several-people) compares them.

## Add a profile

1. In the [web console](/docs/web-console), open **Profiles** → **Add profile**.
2. Enter a **Name**, pick a **Color**, and add a picture if you like.
3. Under **Where this profile plays**, pick one of the choices below. For **Own desktop**, also pick
   the account the seat uses: **New account** lets Punktfunk create one, and **Existing account**
   uses an account that someone already has on this PC.

In this table and on the rest of the page, Alex stands for you, the owner, and Kid for someone you
added.

| Choice | What the player gets | Works on |
|---|---|---|
| **Shares Alex's desktop** | Your desktop, Steam and games, under another name | Every host. A Mac host has only this one |
| **Own account (take turns)** | Their own Windows account, Steam and saves. One person plays at a time | [Every edition of Windows](#on-windows) |
| **Own desktop** | A seat, with their own Steam and controllers, that plays at the same time as the others | [Linux](#on-linux) and [Windows Server](#on-windows-server). On Windows 11, only after you [lift Microsoft's limit](/docs/windows-seats#windows-11) yourself |

A host holds up to 8 profiles, and each needs a different name.

Two more things can differ for each profile: which games it shows
([Each profile's own library](/docs/profile-library), with an age limit) and which devices can open
it ([Lock a profile](/docs/lock-a-profile)).

## Take turns on Windows [#on-windows]

**Own account (take turns)** connects a profile to a Windows account on this PC. When someone picks
the profile, Punktfunk switches the PC to that account and streams it. Each person keeps their own
desktop, Steam and saves, and one person plays at a time. You don't need Windows Server, Remote
Desktop or an extra license.

1. In Windows, create an account for each person under **Settings → Accounts → Other users**.
2. Sign in to each account on the PC once. To go back to yours, press **Ctrl+Alt+Del** and choose
   **Switch user**. Don't choose **Sign out**: Punktfunk can only switch to an account that is still
   signed in.
3. In the console, choose **Add profile** → **Own account (take turns)** and pick the person's
   account under **Which Windows account**. Repeat this for each person.

While the PC changes accounts, the player sees `Switching to Kid…`. The stream starts when the
other account's desktop is up.

After the PC restarts, sign in to each account again. Until you do, the profile says `Sign in to
Kid's Windows account on the host computer first.`

- **The owner profile never changes the account.** It streams whoever is signed in at the PC.
- **The PC is taken while someone streams.** Another player who picks their own account is told
  `Someone else is playing on this host right now.`
- **Each person needs their own Steam account.**
  [Steam Families](https://store.steampowered.com/families) shares the games between them.

## Own desktops on Windows [#on-windows-server]

A profile with **Own desktop** signs in to a Windows account of its own beside yours, so two people
can play at the same time. [Seats on Windows](/docs/windows-seats) has what you need, the setup, and
Steam on a seat.

The supported way is Windows Server. Microsoft limits Windows 11 to one desktop at a time, and
Punktfunk doesn't lift that limit. Seats work there if you lift it yourself: see
[Windows 11](/docs/windows-seats#windows-11).

## Own desktops on Linux [#on-linux]

**Own desktop** stays grayed out until you turn on **Reachable without logging in** on the
**Profiles** page. That setting also lets you stream your own desktop before anyone has logged in at
the PC. [Seats on Linux](/docs/linux-seats) has the steps, which games a seat can play, and
[how to give a controller to a profile](/docs/linux-seats#give-a-controller-to-a-profile).

## What a seat can do

A player who picks a profile whose seat is stopped sees `Getting Kid's desktop ready…` while it
starts. On the profile's card you can also **Start** and **Stop** the seat yourself. **End stream**
ends the stream and leaves the seat running.

- **It has one screen of its own.** A seat's screen is as large as the player's device asks for. It
  never appears on this PC's monitors and never turns one off. So for a seat, the
  [**Screen** setting](/docs/client-settings#screen) in the app offers only **Own screen**.
- **A second device can take it over or join.** See
  [When another device is playing](#when-another-device-is-playing).
- **Most display settings don't apply.** The rest of **Displays** is for your own desktop. From a
  device's own **Display settings…**, a seat also uses **Largest screen this device gets**, the scale
  and, on Linux, **Remember display settings**.
- **A browser can play on it too**, when **Browser streaming** is on. Each seat has a
  [port](/docs/ports) of its own for this.

### When another device is playing

You play as Kid on the tablet, then sit down at the living room TV and pick Kid there. A seat has one
screen, so what the TV gets depends on **A second device connects**. Set it for every device on
**Displays**, or for one device in its own **Display settings…**.

| **A second device connects** | What the second device gets |
|---|---|
| **Gets its own screen** (the default) | The app asks **Play on this device instead?** If you agree, it takes the profile over |
| **Takes over** | It takes the profile over without asking |
| **Shares the screen** | Both devices show the seat's screen |
| **Is told it's busy** | It is told that someone is already playing |

When a device takes a profile over, the game keeps running and moves to it. The other device's stream
ends, and it reads `Living room TV took over this profile.` A device that is only a controller there
stays connected.

A profile that asks for a password or PIN asks for it first. Nobody's stream ends until it is right.

A device that came in through [an invite](/docs/friends-over-the-internet) never takes a profile over.
It joins under **Shares the screen**, and otherwise is told that someone is already playing.

To stop devices from ending each other's streams on seats, turn off **Allow profile takeover** on the
**Host** page. A second device then joins under **Shares the screen**, and otherwise is told that
someone is already playing. An app too old to ask is told the same under **Gets its own screen**.

### Settings for all seats

On the **Host** page, the **Seats** settings apply to every seat. They appear while seats are on.

| Setting | Default | What it does |
|---|---|---|
| **Seat limit** | 6 | The most seats the host can have. See [How many seats](#how-many-seats) |
| **Seats kept warm** | 1 | How many seats start together with the host, so their players don't wait. The most recent players' seats come first |
| **Stop an idle seat after** | 240 minutes | Stops a seat that nobody plays on. 0 never stops one |
| **End a seat's stream when its game exits** | On | When off, the stream shows the seat's desktop after the game. A profile can [set its own](#change-or-remove-a-profile) |
| **Highest mode per seat** | No limit | The highest resolution and refresh rate, such as `2560x1440@120`. A device's own limit takes priority |
| **Allow profile takeover** | On | Lets a device continue a profile that another device is playing. See [When another device is playing](#when-another-device-is-playing) |
| **Seats update your games** (Linux) | On | When off, seats play your installed games but can't update them or install into your libraries |
| **Players keep their controllers** (Windows) | On | Lets each game keep its controller when someone else switches apps |

On Linux, your own desktop is never stopped for being idle. Neither is a seat on
[someone's own account](/docs/own-account), and that one never starts with the host either.

## How many seats

A host can have 6 seats until you change **Seat limit**, and 8 at most. At the limit, **Add
profile** refuses another **Own desktop**. Click **Restart Punktfunk** to apply a new limit.

All seats share the one graphics card. The limit says how many seats can exist, not how many can
play a demanding game smoothly at the same time.

| | Linux | Windows |
|---|---|---|
| Where to set the limit | The **Host** page. A line in `host.env` doesn't reach the seats | The **Host** page, or `PUNKTFUNK_SEAT_LIMIT` in [`host.env`](/docs/configuration#hostenv) |
| What counts | Every seat and your own desktop | Every seat. Your own desktop doesn't count |
| Raising it | Costs nothing until you add the seats | Leaves room to remember fewer devices, as described below |
| Lowering it | Removes no seat, and all of them still start | Removes no seat, but one added as the fifth or later may not start until you raise the limit again |

On Windows, the host remembers the scale and the monitor position of each device that streams your
own desktop. With seats on, it remembers 11 devices, and one fewer for each step above a limit of 4.
At a limit of 8 that is 7 devices. When another device connects, the one that streamed longest ago
is forgotten, and Windows sets its display up from scratch the next time.

Seats five to eight use [ports](/docs/ports) of their own, which matters if you set up a firewall
yourself.

## How players pick

On a host with two or more profiles, most apps ask **Who's playing on Living Room PC?**

| Where you play | When it asks | How to change it |
|---|---|---|
| Apple and Android apps, browser client | On every connect, until you turn on **Remember on this device** | **Switch profile…** in the host's menu, which also has **Ask every time** |
| Controller interface | On every connect, until you turn on **Remember on this device** | The button under the host, **Playing as Kid** or **Who's playing?**, which also has **Always ask** |
| Linux and Windows apps | On the first connect. The app remembers your answer for that host | **Switch profile…** in the host's menu |
| [Decky plugin](/docs/steam-deck) | It doesn't ask | The **▾** menu of the host lists the profiles. Your pick counts for one stream |
| [Moonlight](/docs/moonlight) | It doesn't ask. It plays as the owner | It can't be changed |

An app that names no profile, such as an older version, plays as the **default profile**. That is the
owner until you choose **Make default** in another profile's menu on **Profiles**.

On **Games** in the controller interface, the button with the host's name opens **Host and
profile**. There you pick which host's games you see and who plays them.

A [`punktfunk://` link](/docs/punktfunk-links) with `as=`, or
[`--as`](/docs/clients#scripting-the-punktfunk-cli) on the command line, plays as a profile for one
connect.

Anyone on a paired device can pick any profile, with two exceptions: one that you
[locked](/docs/lock-a-profile), and one on [someone's own account](/docs/own-account), which asks for
that person's password. What the device can do in the stream depends on its
[access level](/docs/access-levels).

### Two profiles of one host at once

The Linux app can stream a second profile of the same host in a window of its own. Click the host
again, or press **Connect** on its page, and pick who plays. The profile the app remembers for that
host stays the same.

At least one of the two profiles needs an **Own desktop**. The owner, profiles that share the
owner's desktop, and profiles that take turns can't play at the same time as each other. When no
profile is free, the app says `A stream is already running. End it first.`

## Where a profile shows

- **Home** → **Now** shows the player's picture and name before the device, once the host has two
  profiles.
- **Devices** → **Approve** names the profile that a waiting device asks to play as.
- The [game library](/docs/game-library#play-stats) counts each profile's play time beside the
  total.
- [Hooks and events](/docs/automation) say which profile a stream belongs to.

## Change or remove a profile

Open the profile's menu on **Profiles**:

- **Edit** changes the name, the color and the
  [age limit](/docs/profile-library#limit-a-profile-by-age-rating). Your own profile has no age limit.
- **Make default** picks the profile for apps that name none ([How players pick](#how-players-pick)).
- **Choose picture** and **Remove picture** change the picture, a PNG or JPEG under 1 MB.
- **Remove** deletes the profile.

For a profile with **Own desktop**, **Edit** has more:

- **When the game exits.** **As the host does** follows **End a seat's stream when its game exits**.
  **End the stream** and **Keep streaming** set it for this profile alone. On Linux, a profile on
  [someone's own account](/docs/own-account) always goes back to that person's desktop.
- **When Kid connects**, on Linux. **Opens the desktop** shows the seat's desktop. **Opens Big
  Picture** starts Steam's full-screen interface there.

**Remove** asks for the console password and ends every stream of that profile. The player reads
`Your profile was removed by the host's owner.` What happens to their files depends on the profile:

| Profile | Account and files |
|---|---|
| **Own desktop** on a **New account** | Deleted with the profile |
| **Own desktop** on an **Existing account** | Stay on the PC |
| **Own account (take turns)** | Stay on the PC |

If the host still keeps a Steam folder for the profile, the dialog also offers **Also delete Kid's
Steam and saved games on this host**. Leave it off to keep those files on the host.

The owner can't be removed.
