---
title: Windows seats
description: The Windows half of the seat contract — the service, seat accounts, the connector reservation, turning seats on and off, what a seat host owns, and the two drivers a seat needs.
---

Learn what the Windows service does to run a seat, and what the host inside each seat owns.

On Windows each seat has a Windows account, signed in through a Remote Desktop session that the PC
opens to itself (*loopback*). A host of its own runs inside that session. The `PunktfunkHost`
service holds both the box's host, called the *console host* here, and the seat supervisor. For
each seat, the supervisor starts the *seat keeper*, a small Remote Desktop client that signs the
account in and keeps the session open. Then it starts the seat host inside that session.

```mermaid What runs a Windows seat
graph TD
  SVC[PunktfunkHost service] --> CON[Console host]
  SVC --> SUP[Seat supervisor]
  SUP -->|"password on stdin"| KEEP[Seat keeper]
  KEEP -->|"loopback Remote Desktop"| SES[The seat account's session]
  SUP -->|"starts inside the session"| SEAT[Seat host]
```

## The supervisor on Windows

The supervisor manages the seat accounts, their Windows sessions and Remote Desktop. The console
host sends its requests over a pipe, and only to one that LocalSystem serves: while the service is
down the pipe's name is free, and another process could take it.

Seat hosts run in Windows job objects that belong to the supervisor, so they keep running when
somebody signs in at the PC or the console host restarts. Stopping the service logs every seat
account off. After a crash, the next start logs off the sessions that a seat's games left behind:
every session of a made account, and on an adopted account only the session the seat itself opened.

### The keeper

`punktfunk-seat-keeper.exe`, beside `punktfunk-host.exe`, holds one seat's loopback Remote
Desktop session open. The supervisor hands it the seat's credentials on stdin, never on the
command line. The keeper's stderr goes to the seat's `host.log`.

| Command | Does |
|---|---|
| `keep` | Holds the session. Only the supervisor runs it. |
| `trust` | Records the Remote Desktop certificate that the keeper will accept. Run it from an elevated prompt. If a different record exists, it keeps that record and fails. |
| `trust --replace` | The same, replacing an earlier record. Turning seats on does this. |
| `observe` | Prints the certificate that Remote Desktop's service (TermService) presents now, and stores nothing. |

The record keeps a seat's password from another program that took Remote Desktop's port. `trust`
records a certificate only when the machine holds it: any certificate in
`LocalMachine\Remote Desktop`, or the one in `LocalMachine\My` whose SHA-1 thumbprint the
`SSLCertificateSHA1Hash` of `RDP-Tcp` or `punktfunk-tcp` names.

Each seat start compares the certificate that TermService presents now with the record. A new
certificate that the machine holds becomes the record. Any other certificate fails the seat with
`rdp_pin_changed`.

### The seats group

Every seat account is in the local group `punktfunk-seats`, and rejoins it at each start. The
host denies that group access to `%ProgramData%\punktfunk\ingest`, so a seat can't replace the
owner's Playnite library. The seat check (`doctor`) reports the membership in its `account` row.

### Seats on and off

Without the [reservation marker](#the-reservation-marker), the ledger is still listed, but every
start answers `seats_off`. [Turn seats on and off](#turn-seats-on-and-off) writes the marker.

## A seat on an existing account

A seat signs in either to an account the supervisor made, `pf_seat1` to `pf_seat8`, or to a
local account the box already has. The supervisor *adopts* the second kind: it prepares the account
to run as a seat, and *releases* it, with those changes undone, when the profile is removed. The
web console asks for it with `seat: true`, `seat_account` and `seat_password` on
`POST /api/v1/profiles`. `PUT /api/v1/profiles/{id}` with `seat_password` replaces its password.

### Commands

- `adopt` carries `seat`, as `create` does, plus the account's `sid` and `password`, and answers
  `created`.
- `credential` carries `id` and `password`. It checks the password with a sign-in, stores it in
  place of the old one, and answers `resealed` with the row.

### Attempts

In any 15 minutes, only two wrong passwords for one account reach the sign-in, counting `adopt`
and `credential` together. A third answers `unlock_locked_out`, with the wait in its sentence,
before any sign-in. That way the supervisor never drives the account into Windows' own lockout. The
15 minutes double with every ten wrong passwords since the last correct one, up to 24 hours.

### The row

An adopted account's row has three fields more than a made one's:

- `adopted_sid` is the account's SID.
- `rdp_granted` is `true` when adopting put the account in Remote Desktop Users.
- `console_deny_kept` is `true` when the account was already denied sign-in at the PC before
  adopting.

The supervisor changes an account only after it has checked that the account is the row's own:

- A made account belongs to its row when the account's comment holds the seat's marker.
- An adopted account belongs to its row when its name resolves to `adopted_sid`. That SID is a
  local user's, `S-1-5-21-<n>-<n>-<n>-<rid>`, with a RID of 1000 or more.

### Names

An adopted account's name follows Windows' own rule for local accounts: 1 to 20 characters, spaces
and non-ASCII letters allowed, no control characters, and none of `"/\[]:;|=,+*?<>`. A made account
stays `pf_seat<n>`.

### Passwords

A password is 1 to 256 bytes of UTF-8 with no control characters. The supervisor stores it
encrypted, with DPAPI under SYSTEM, as it does a made account's password.

### Adopt

An account may be an administrator. Adopting takes away its sign-in at the PC, though, so the last
administrator who can sign in there is refused. Adopt refuses:

- the last administrator who can sign in at the PC (`account_last_administrator`). Another one
  counts when it is an enabled local user in Administrators who isn't denied sign-in at the PC, or a
  domain's user or group in Administrators;
- an account that is denied Remote Desktop sign-in (`account_policy`);
- an account that has a session on this PC;
- a password that doesn't sign in.

Then it:

1. stores the password;
2. adds the account to Remote Desktop Users where it is missing, and to `punktfunk-seats`;
3. grants it `SeDenyInteractiveLogonRight`, which denies sign-in at the PC.

It sets no account flag and writes no comment. If a step fails, it undoes the steps before it.

The seat check says so when a seat's account is an administrator, because its player can then change
the PC and open the other seats' files.

### Release

Release is `delete` on an adopted row, found by the row's SID. It removes:

- the denied sign-in at the PC, unless `console_deny_kept`;
- the `punktfunk-seats` membership;
- the Remote Desktop Users membership, only when `rdp_granted`;
- the stored password;
- the Steam launchers that seats wrote into the account's registry hive: `SeatSteam`, our
  `steam://` handler, and a `Run\Steam` line that names the seat's copy.

It never deletes the account or its profile.

### Picker

`GET /api/v1/profiles/windows-accounts` serves both **Existing account** and take-turns profiles.
An account is free when no ledger row names it (by name or by SID), no take-turns profile binds
it, and its name doesn't start with `pf_seat`.

## The reservation marker

```
HKLM\SOFTWARE\Punktfunk\Seats
```

The key's existence is the signal; its values are ignored. It splits the virtual-display
connectors between the console host and the seats:

| Host | Without the key | With the key |
|---|---|---|
| Console host | 0–15 | 0 up to the connector below the seats' (0 serves clients without an identity) |
| Seat host | Refuses every virtual-display session | Exactly one of 8–15, from `PUNKTFUNK_SEAT_DISPLAY_SLOT` |

The box's seat limit (`PUNKTFUNK_SEAT_LIMIT`) says which connectors are the seats'. The
supervisor hands them out in the order 12, 13, 14, 15, 11, 10, 9, 8, so the first four are the
seats' under every limit:

| Seat limit | Seats' connectors | Console host |
|---|---|---|
| 1–4 | 12–15 | 0–11 |
| 5 | 11–15 | 0–10 |
| 6 | 10–15 | 0–9 |
| 7 | 9–15 | 0–8 |
| 8 | 8–15 | 0–7 |

The console host and the supervisor run in one service, and both read the limit once, when the
service starts. A seat host can't read the box's limit, so it accepts any of 8–15, and the
supervisor starts no seat on a connector that the limit leaves to the console host.

- Only an elevated operator writes the key. It lives under `HKLM` so that a seat host, which is an
  ordinary process, can't reserve connectors from its own environment.
- When the driver places a monitor outside the host's range, the host removes it and refuses the
  session.

## Turn seats on and off

The management API turns seats on from the box's console. These routes take the management
token, never a paired device or a plugin.

| Request | Does |
|---|---|
| `GET /api/v1/profiles/seating` | Returns `enabled`, `platform` (`windows`, `linux` on a door, or `other`) and `checks`: Windows Server, the Remote Desktop Session Host role, licensing and a graphics card. A desktop edition whose TermService loads a wrapper DLL instead of `termsrv.dll` passes with a warning and skips the role and licensing checks. |
| `PUT /api/v1/profiles/seating` with `{"enabled": true, "allow_rdp_from_network": false}` | Turns seats on. |
| The same with `"prepare": true` | First installs `RDS-RD-Server` and sets licensing to Per User where missing, then turns seats on. A role that needs a restart answers a `restart` error and leaves seats off. |
| `PUT /api/v1/profiles/seating` with `{"enabled": false}` | Stops every seat and turns seats off. The accounts stay. |
| `GET /api/v1/profiles/doctor` | Returns the supervisor's report: one sentence per row, with `seat_id` and `seat_name` on a seat's rows. |

A failed check changes nothing: the answer is 200 with `enabled: false` and the check as an
`error`. When every check passes, turning on does this:

1. It writes the reservation marker with an `Enabling` value, which step 5 removes. A key that
   still holds that value after a crash reads as seats off; turning on again finishes the job.
2. It installs `pf_vdisplay_seats.inf` from `staging\pfvdisplay\` beside `punktfunk-host.exe`.
3. It sets the firewall, then turns the Remote Desktop listener on if it was off.
   - Unless `allow_rdp_from_network` is `true`, it limits the **Remote Desktop** firewall rules,
     plus the two port 3389 rules that the Session Host role adds, to `127.0.0.0/8`. It notes each
     rule's scope first, and turning off writes it back. The service limits the rules again each
     time it starts.
   - With `allow_rdp_from_network`, it enables the inbound rules on port 3389 that were off, and
     leaves the rule for watching a session (Shadow) as it is.
4. It blocks port 3390 from every address except loopback with two firewall rules, then adds the
   seat listener `punktfunk-tcp`: a copy of `RDP-Tcp` on port 3390 whose sessions load
   `pf_seat_audio.dll`. The x64 build goes to `System32\punktfunk` and the x86 build to
   `SysWOW64\punktfunk`, and every seat start brings them up to date. Not on ARM64.
   - The rules go first because TermService opens the port as soon as the listener is written.
   - When the rules can't be added, the listener isn't written, a listener already in place is
     disabled, and seats use port 3389.
5. It records the Remote Desktop certificate, as `punktfunk-seat-keeper trust --replace` does.

The keeper connects to port 3390 when the seat listener is there, else to 3389. TermService opens a
listener when its registry key appears and closes it when the key goes, so nothing restarts.

Turning off puts the listener and the firewall scope back, removes the seat listener and its
files, points the box's Steam shortcuts back at Steam, and removes the marker last. A file the audio
services still hold is removed at the next restart. The seat display driver stays in the driver
store. `punktfunk-host seats off` does the same without the service, and the uninstaller runs it.

On any host but Windows, `PUT` answers 409. Off Windows and off a door, `GET` answers
`enabled: false` with `platform: other`.

Every seat start compares the `DriverVer` of `staging\pfvdisplay\pf_vdisplay_seats.inf` with the
seats packages in the driver store, and adds the staged one when none matches. This covers both
an uninstall, whose `driver uninstall` deletes the package, and an upgrade, which only stages the
new one. A running seat keeps its driver until its next session.

## What the console host answers for its seats

A paired device talks to the console host's API, also while it plays on a seat, whose game and
screen belong to the seat host. So the console host adds its seats' answers to its own, and passes
some calls on:

- `status` lists every seat's sessions, controllers, games and downloads beside the console host's
  own. For the operator, each of those rows has a `seat`: the profile whose seat host runs it. The
  tray's summary counts the seats too, so it says when only a seat streams.
- A device's `game/end`, `GET display/targets`, `PUT display/clients/*` and `GET compositors` go to the
  seat it plays on, as that device. They stay on the console host when the device plays there, and
  when they name a profile that has no seat. A `game/end` from the PC itself stays there too.
- `diagnostics/export` with `seat=<profile>` is the file of that profile's seat host, with the console
  host's log and the device logs added. An export about no session also has the log of each seat that
  runs.
- The console host answers every other call itself, because it keeps the library, the plugins and
  the settings.
- It removes no title's files while a seat plays that title.
- `POST update/apply` without `force` answers `update_session_active` while somebody plays on a seat,
  or a running seat doesn't answer. The installer stops the service, which signs every seat out.

While seats are off, the console host asks nobody and answers for itself.

## A Windows seat host

### One connector, one lock

A seat host creates its virtual display on its own connector only. It holds the mutex
`punktfunk-vdisplay-manager-seat-<slot>` in a private namespace that only SYSTEM and elevated
administrators can open, and also the `Global\` name of that mutex, so an older host on the same
connector refuses to start. The console host does the same with `punktfunk-vdisplay-manager`.
Hosts on different connectors start independently. A second host on the same connector can't
open the display driver.

### Driver calls are per process

Every host sees, changes and clears only the monitors it created. The driver removes a crashed
host's monitors when that host's handles close, or when it stops answering the driver's watchdog.
So no host ever removes another host's monitors.

### Launches stay in its session

Games, store launches and hook commands run as the signed-in user of the host's own Windows
session, not the console's.

### Its play stats are its own

A seat host counts what it plays in `library-stats.json` in its own config directory,
`%ProgramData%\punktfunk\seats\hosts\<seat id>`, which only SYSTEM and administrators can write.
A device reads its library from the console host. For each title, that host adds the numbers of every
seat's file to its own. A seat's file counts for a profile only when that profile plays on that seat.

### Its audio devices are its own

A seat host creates `Punktfunk Speakers [seat <id>]` and `Punktfunk Microphone [seat <id>]`. It
recognizes them by a marker derived from the seat id, so it never takes another seat's. It captures
its own speakers, and never changes the box's default playback or recording device.

### Its virtual mouse is its own

Windows draws a cursor into a stream only while a mouse is present, so every host keeps a virtual
one: `pf_mouse_<slot>`, with the mailbox `Global\pfmouse-boot-<slot>`. The console host's index is
`0`. Only the console host sends input through its mouse, because input from such a device reaches
the console session. A seat host injects with `SendInput`.

### Its pads are its own

A device can be created for one Windows session, with that session's id on it
(`DEVPKEY_Device_SessionId`). Another session then can't list the device, open it or receive its
input. Every virtual device a host creates, its pads and its virtual mouse, carries the host's own
session id. When a pad doesn't get the id, the host removes it again. The box has 16 pad indices,
and each host takes the lowest one that no other host's pad holds.

### The desk's controllers are the desk's

The service writes the console session's id into every physical game controller, when it is plugged
in and when the service starts. A seat then doesn't find those controllers in its HID, XUSB and
XInput listings, and gets no input from them through GameInput. A device that a Remote Desktop
session brought with it keeps that session's id.

- Windows wipes the id whenever the device starts, so the service writes it again each time the
  device arrives.
- When another session becomes the console session, the service writes the new id. Stopping the
  service or uninstalling clears it.
- Only the service writes the id: a process in one session can't find a device marked for another
  session, and session 0, where the service runs, finds them all.

What Windows still shows a seat is in
[Seats on Windows](/docs/windows-seats#a-controller-plugged-into-the-pc-appears-on-a-seat).

### Lent controllers

The operator can lend a controller attached to the box, over USB or Bluetooth, to a seat, as on
[Linux](/docs/developers/multi-seat-contract/linux#lent-controllers). The ledger row keeps the
lend, and the same [commands and routes](/docs/developers/multi-seat-contract/linux#lending) lend a
controller and take it back. A USB controller is recognized by its USB ids plus the serial or port id
in its Windows instance id, and a Bluetooth one by its ids plus its Bluetooth address.

- While the seat runs, every HID and XUSB device node of a lent controller carries the id of the
  seat's session. The supervisor passes that id on when the session starts and when it ends.
- While the seat doesn't run, the nodes carry the id of a session that never exists, so nobody lists
  the parked controller.
- The controller's keyboard and mouse parts are removed while it is lent, and come back when it next
  starts. Otherwise a controller's desktop mode would type and point at the console, whatever id
  they carry.
- When a controller goes to another holder, the service ends the last holder's open handles. It
  restarts a USB device through its hub, and has the radio drop the link to a Bluetooth one, which
  then has to connect again. A parked controller whose seat starts needs neither, because nobody
  could list it.
- The service lends a device only when every USB interface is HID, audio, CDC-ACM, CDC data or
  vendor-specific, and a game controller's HID collection or an XUSB interface lies under it.

A virtual pad has its session id from the moment it is created. A physical controller gets the id
only after it appears, and such an id hides the controller but doesn't deny access to it. So the
console session still reaches a lent controller through Raw Input, by opening a path it knows, and
in the Xbox listing of Windows.Gaming.Input. The controller's audio endpoints stay the console's.

### Its pads' audio is its own

A DualSense has a speaker of its own, which a game plays into through a Windows audio endpoint. A
Remote Desktop session lists only the endpoints that its listener offers. The seat listener offers
Remote Audio, plus one "Wireless Controller" endpoint for each DualSense that the seat host serves.
That endpoint is in the pad's device container, and in that session only.

1. Before the pad appears, the seat host creates two shared memory sections for the pad's index:
   `Global\punktfunk-seat-pad-<session>-<index>-present`, which makes the endpoint appear, and
   `…-pcm`, a ring buffer for the sound.
2. The endpoint, which runs inside Windows' audio service (audiodg), writes what games play there
   into the ring.
3. The seat host streams it as pad audio.

A seat that came in through the ordinary listener, `RDP-Tcp`, has no pad audio.

### Steam starts as the seat's copy

Two Steams in one folder overwrite each other's sign-ins and settings, so each seat has a copy of the
box's Steam. Once that copy exists, each seat start writes three things into the seat account's
registry hive, all naming the copy:

- `Software\Punktfunk\SeatSteam`, with `Exe`;
- a `steam://` handler in its classes hive, with the marker value `PunktfunkSeat`;
- Steam's `Run` entry.

SYSTEM owns both keys; the seat may only read them. The box's public Desktop `Steam.lnk` and the
shared Start menu's `Steam\Steam.lnk` start
`punktfunk-tray.exe --steam "<their steam.exe>" <their arguments>`. That starts the copy for an
account with `SeatSteam`, and the box's Steam for any other. Their original targets are kept in
the Seats key's `SteamLinks`, and put back when seats go off.

Anything else that starts the box's `steam.exe` on a seat, such as a shortcut of the account's own, is
caught when that Steam claims `SteamPID` (below). The supervisor ends it, and starts the copy with the
same arguments. The copy always runs on the seat user's own logon, whoever started the other: that user
can write to the copy. Before the copy exists, the start waits for it. A box Steam older than five
seconds is left alone, because a game may run in it.

### Steam runs on the desk and on seats at once

Steam allows one client per machine. A starting `steam.exe` looks for the event
`Global\Valve_SteamIPC_Class`, then reads `SteamPID` in `HKLM\SOFTWARE\WOW6432Node\Valve\Steam`:

| Event | `SteamPID` | What the start does |
|---|---|---|
| Missing | Any | Becomes the running Steam |
| There | 0, or a process of its own session | Hands its command line to the running Steam |
| There | A process of another session | Tells the running Steam to shut down |

Both names belong to the whole machine. The supervisor changes what they lead to, and leaves Steam's
files and settings alone. The event's name becomes a symbolic link of the Windows object manager:

```text
\BaseNamedObjects\Valve_SteamIPC_Class  →  \??\PunktfunkSteamIpc

   \Sessions\0\DosDevices\<logon>\PunktfunkSteamIpc      looked up first, and where Windows creates it
      on a seat    →  \Sessions\<n>\BaseNamedObjects\Valve_SteamIPC_Class
      at the desk     the desk's event itself
   \GLOBAL??\PunktfunkSteamIpc                            looked up when the logon has none
                   →  the desk's event
```

- **The machine's link** is made when the service starts with seats on, and lasts until the machine
  restarts. Turning seats off leaves it, because a running Steam is reached through it.
- **A seat's links** go with its session. An administrator's account has two logons under UAC, and each
  gets one. Windows makes the directory of the elevated logon about a quarter of a second after the
  sign-in, so the supervisor tries again until the link holds. Without it, an elevated start on the seat
  would reach the desk's Steam.
- **The desk's link** follows the last Steam that claimed `SteamPID` outside of a seat. An elevated
  program at the desk, and another person who takes a turn there, find the running Steam by it.
- **`SteamPID`** is set back to 0 after each claim while a seat is up. Steam's own service reads the
  value once, as it starts, and stops at once on a 0. So the supervisor starts that service first. The
  service ends with the Steam that it read, and the supervisor starts it again for the others.
- **`InstallPath`** in the same key goes back to the box's Steam whenever a seat's copy writes itself
  there.
- **A Steam older than the links**, such as one that was open when seats were turned on, holds the real
  event. Until it restarts, seats are denied that event. Their Steam then starts beside it, but has no
  event of its own, so a second start on the seat opens a second client.
- **People who take turns at the desk** share the desk's event. While a seat is up, the next person's
  first start of Steam goes to the one that the previous person left open. Its claim then stays in
  `SteamPID`, because Windows has switched away from its session, so the second start closes it and
  opens their own. With no seat up, the first start does that.

## The seat display driver is a second package

Windows' terminal-services stack starts a seat's display with whichever driver claims the
hardware id `RdpIdd_IndirectDisplay`. Claiming that id **takes over every Remote Desktop session
on the machine**, ordinary Remote Desktop included, so the build produces two packages from the
same `.inx` and signing key:

| Package | Claims | Installed by |
|---|---|---|
| `pf_vdisplay.{inf,cat}` | The console display device, `Root\pf_vdisplay` | Every Punktfunk install |
| `pf_vdisplay_seats.{inf,cat}` | `RdpIdd_IndirectDisplay` only | Turning seats on, and a seat start when the driver store lacks the staged version |

A machine that never turned seats on never claims the id.

**Losing the claim is silent.** Windows' own `rdpidd.inf` ranks the same as ours (`0x00FF0000`),
so the newer `DriverVer` date wins. A seat on Microsoft's adapter still logs in, but never
streams. Check it with at least one seat connected, because seat devnodes exist only while a
session does:

```
powershell -File check-seat-display.ps1
```

[`check-seat-display.ps1`](https://git.unom.io/unom/punktfunk/src/branch/main/packaging/windows/check-seat-display.ps1)
reports the driver on each live seat display, and exits 1 if any isn't ours or none is live. It
warns when our driver's date isn't newer than `rdpidd.inf`'s, and on a client edition of Windows.

## Seat audio needs a driver on disk

A seat usually has no sound card, so the host creates a playback device for each seat with the
drivers of Valve's Remote Play. `SteamStreamingSpeakers.inf` and `SteamStreamingMicrophone.inf`
must already be bound to a device, or sit in
`%CommonProgramFiles(x86)%\Steam\drivers\Windows10\<x64|arm64>\`, where Steam's first start puts
them ([Prepare Windows Server](/docs/windows-seats#prepare-windows-server)). Without them a seat
streams video with no audio. Pad audio needs neither, because it comes from the seat listener.

```
powershell -File check-seat-audio.ps1
```

[`check-seat-audio.ps1`](https://git.unom.io/unom/punktfunk/src/branch/main/packaging/windows/check-seat-audio.ps1)
exits 1 when neither driver is present. A virtual audio cable is no substitute: the host never picks
one for desktop audio, `PUNKTFUNK_MIC_DEVICE` chooses only the microphone, and a cable chosen with
`PUNKTFUNK_LOOPBACK_DEVICE` is shared by every seat.
