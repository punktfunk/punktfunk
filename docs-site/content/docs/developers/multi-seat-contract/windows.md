---
title: Windows seats
description: The Windows half of the seat contract — the service, seat accounts, the connector reservation, turning seats on and off, what a seat host owns, and the two drivers a seat needs.
---

Learn what the Windows service does to run a seat, and what the host inside each seat owns.

On Windows a seat is a seat account's loopback Remote Desktop session, with a host of its own
running inside it. The `PunktfunkHost` service holds both the console host and the seat
supervisor. For each seat, the supervisor signs the account in over loopback Remote Desktop with
the seat keeper, then starts the seat host inside that session.

```mermaid What runs a Windows seat
graph TD
  SVC[PunktfunkHost service] --> CON[Console host]
  SVC --> SUP[Seat supervisor]
  SUP -->|"password on stdin"| KEEP[Seat keeper]
  KEEP -->|"loopback Remote Desktop"| SES[The seat account's session]
  SUP -->|"starts inside the session"| SEAT[Seat host]
```

## The supervisor on Windows

On Windows the supervisor owns the seat accounts, the Windows sessions and Remote Desktop. The
console host talks only to a pipe that LocalSystem serves, because the pipe's name is free while
the service is down and another process could take it.

Seat hosts run in jobs that the supervisor owns, so a console logon or a console host restart
leaves them running. Stopping the service logs every seat account off. After a crash, the next
start logs off the sessions that a seat's games left behind: every session of a made account,
and on an adopted account only the session the seat itself opened.

### The keeper

`punktfunk-seat-keeper.exe`, beside `punktfunk-host.exe`, holds one seat's loopback Remote
Desktop session open. The supervisor hands it the seat's credentials on stdin, never on the
command line. The keeper's stderr goes to the seat's `host.log`.

| Verb | Does |
|---|---|
| `keep` | Holds the session. Only the supervisor runs it. |
| `trust` | Records the Remote Desktop certificate the keeper will accept. Run it once from an elevated prompt before the first seat. If a different record exists, it keeps that record and fails. |
| `trust --replace` | The same, replacing an earlier record. Turning seats on does this. |
| `observe` | Prints the certificate TermService presents now, and stores nothing. |

`trust` records a certificate only when the machine holds it: any certificate in
`LocalMachine\Remote Desktop`, or the one in `LocalMachine\My` whose SHA-1 thumbprint the
`SSLCertificateSHA1Hash` of `RDP-Tcp` or `punktfunk-tcp` names.

Each seat start compares the certificate TermService presents now with the record. A new
certificate that the machine holds becomes the record. Any other certificate fails the seat with
`rdp_pin_changed`.

### The seats group

Every seat account is in the local group `punktfunk-seats`, and rejoins it at each start. The
host denies that group access to `%ProgramData%\punktfunk\ingest`, so a seat can't replace the
owner's Playnite library. The doctor's `account` row reports the membership.

### Seats on and off

Without the [reservation marker](#the-reservation-marker), the ledger is still listed, but every
start answers `seats_off`. [Turn seats on and off](#turn-seats-on-and-off) writes the marker.

## A seat on an existing account

A seat signs in either to an account the supervisor made, `pf_seat1` to `pf_seat8`, or to a
local standard account the box already has. The console asks for the second kind with
`seat: true`, `seat_account` and `seat_password` on `POST /api/v1/profiles`.
`PUT /api/v1/profiles/{id}` with `seat_password` replaces its password.

### Commands

- `adopt` carries `seat`, as `create` does, plus the account's `sid` and `password`, and answers
  `created`.
- `credential` carries `id` and `password`. It checks the password with a sign-in, seals it in
  place of the old one, and answers `resealed` with the row.

### Attempts

In any 15 minutes, only two wrong passwords for one account reach the sign-in, counting `adopt`
and `credential` together. A third answers `unlock_locked_out`, with the wait in its sentence,
before any sign-in. That way the supervisor never drives the account into Windows' own lockout.

### The row

An adopted row has `adopted_sid`, the account's SID, and `rdp_granted`, which is `true` when
adopting put the account in Remote Desktop Users.

- A made account belongs to its row when the account's comment holds the seat's marker.
- An adopted account belongs to its row when its name resolves to `adopted_sid`. That SID is a
  local user's, `S-1-5-21-<n>-<n>-<n>-<rid>`, with a RID of 1000 or more.

### Names

An adopted account's name follows the SAM rule: 1 to 20 characters, spaces and non-ASCII letters
allowed, no control characters, and none of `"/\[]:;|=,+*?<>`. A made account stays
`pf_seat<n>`.

### Passwords

A password is 1 to 256 bytes of UTF-8 with no control characters. It is sealed with DPAPI under
SYSTEM, as a made account's password is.

### Adopt

Adopt refuses an administrator, an account denied Remote Desktop sign-in, an account with a
session on this PC, and a password that doesn't sign in. Then it:

1. seals the password;
2. adds the account to Remote Desktop Users where it is missing, and to `punktfunk-seats`;
3. grants it `SeDenyInteractiveLogonRight`.

It sets no account flag and writes no comment. If a step fails, it undoes the steps before it.

### Release

Release is `delete` on an adopted row, found by the row's SID. It removes:

- the deny right;
- the `punktfunk-seats` membership;
- Remote Desktop Users, only when `rdp_granted`;
- the sealed password;
- the Steam launchers that seats wrote into the account's hive: `SeatSteam`, our `steam://`
  handler, and a `Run\Steam` line that names a seat's IPC name.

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
3. It turns the Remote Desktop listener on if it was off. Unless `allow_rdp_from_network` is
   `true`, it limits the **Remote Desktop** firewall rules, plus the two port 3389 rules the
   Session Host role adds, to `127.0.0.0/8`. It notes each rule's scope first, and turning off
   writes it back. With `allow_rdp_from_network`, it enables the inbound rules on port 3389 that
   were off, and leaves Shadow as it is. The service limits the rules again each time it starts.
4. It blocks port 3390 from every address except loopback with two firewall rules, then adds the
   seat listener `punktfunk-tcp`: a copy of `RDP-Tcp` on port 3390 whose sessions load
   `pf_seat_audio.dll`. The x64 build goes to `System32\punktfunk` and the x86 build to
   `SysWOW64\punktfunk`, and every seat start brings them up to date. Not on ARM64.
   - The rules go first because TermService opens the port as soon as the listener is written.
   - When the rules can't be added, the listener isn't written, a listener already in place is
     disabled, and seats use port 3389.
5. It records the Remote Desktop certificate, as `punktfunk-seat-keeper trust --replace` does.

The keeper connects to 3390 when it listens, else to 3389. TermService opens and closes a
listener as its registry key appears and goes, so nothing restarts.

Turning off puts the listener and the firewall scope back, removes the seat listener and its
files, points the box's Steam shortcuts back at Steam, and removes the marker. A file the audio
services still hold is removed at the next restart. The seat display driver stays in the driver
store. `punktfunk-host seats off` does the same without the service, and the uninstaller runs it.

On any host but Windows, `PUT` answers 409. Off Windows and off a door, `GET` answers
`enabled: false` with `platform: other`.

Every seat start compares the `DriverVer` of `staging\pfvdisplay\pf_vdisplay_seats.inf` with the
seats packages in the driver store, and adds the staged one when none matches. This covers both
an uninstall, whose `driver uninstall` deletes the package, and an upgrade, which only stages the
new one. A running seat keeps its driver until its next session.

## A Windows seat host

### One connector, one lock

A seat host creates its virtual display on its own connector only. It holds the mutex
`punktfunk-vdisplay-manager-seat-<slot>` in a private namespace that only SYSTEM and elevated
administrators can open, and also the `Global\` name of that mutex, so an older host on the same
connector refuses to start. The console host does the same with `punktfunk-vdisplay-manager`.
Hosts on different connectors start independently. A second host on the same connector can't
open the display driver.

### Driver calls are per process

Every host sees, changes and clears only the monitors it created. A crashed host's monitors go
away when its handles close or it misses the driver's watchdog, so no host ever removes a
neighbour's monitors.

### Launches stay in its session

Games, store launches and hook commands run as the signed-in user of the host's own Windows
session, not the console's.

### Its audio devices are its own

It mints `Punktfunk Speakers [seat <id>]` and `Punktfunk Microphone [seat <id>]`, matches them by
a marker derived from the seat id, and never adopts a neighbour's. It captures its own speakers,
and never changes the box's default playback or recording device.

### Its virtual mouse is its own

The resident HID mouse that makes Windows draw a cursor into the stream is `pf_mouse_<slot>`,
with the mailbox `Global\pfmouse-boot-<slot>`. The console host uses index `0`. Only the console
host sends input through its mouse, because HID input reaches the console session; a seat host
injects with `SendInput`.

### Its pads are its own

Every virtual device a host creates, its pads and its virtual mouse, carries the host's session
id (`DEVPKEY_Device_SessionId`), so another session can't list it, open it or receive its input.
A pad the host can't fence this way is not created. The box has 16 pad indices, and each host
takes the lowest one that no other host's pad holds.

### The desk's controllers are the desk's

The service writes the console session into every physical game controller that is present and
into each one that arrives. A seat's HID, XUSB and XInput listings and its GameInput deliveries
then leave those controllers alone. A device that a Remote Desktop session redirected in keeps
its own session.

- The tag is wiped when the device next starts, and written again when it arrives.
- A new console session moves the tag. The service's stop and the uninstaller clear it.
- The service is the only writer: a process in one session can't locate a devnode tagged for
  another session, and session 0 can locate them all.

What Windows still shows a seat is in
[Seats on Windows](/docs/windows-seats#a-controller-plugged-into-the-pc-appears-on-a-seat).

### Lent controllers

The operator can lend a controller plugged into the box to a seat, as on
[Linux](/docs/developers/multi-seat-contract/linux#lent-controllers). The ledger row keeps the
lend, and the same commands and routes change hands. The key is the USB device's ids plus the
serial or port id in its instance id.

- While the seat runs, every HID and XUSB devnode under a lent device carries the seat's session.
  While it doesn't, they carry a session nobody has, so nobody lists a parked controller.
- The controller's keyboard and mouse collections are removed while it is lent, and come back
  when it next starts. Otherwise a controller's desktop mode would type and point at the console,
  whatever the tag says.
- The supervisor tells the fence each seat's session as a seat's cycle starts and ends.
- A change of holder restarts the USB device, which ends the last holder's open handles. A parked
  controller going live changes in place.
- The service lends a device only when every interface is HID, audio, CDC-ACM, CDC data or
  vendor, and a game controller's HID collection or an XUSB interface lies under it.

The tag hides a controller and does not deny access to it: the console's Raw Input, an open of a
known path and WGI's Xbox listing still reach a lent controller, and its audio endpoints stay the
console's.

### Its pads' audio is its own

A Remote Desktop session lists only what its listener's audio endpoint enumerator returns.
Through the seat listener, that is Remote Audio plus one "Wireless Controller" render endpoint
for each DualSense the seat host serves, in that pad's container and in that session only.

1. The seat host claims a pad's index by creating `Global\punktfunk-seat-pad-<session>-<index>`
   and its ring `…-pcm`, before the pad appears.
2. The endpoint inside audiodg writes what games render there into the ring.
3. The seat host streams it as pad audio.

A seat on `RDP-Tcp` has no pad audio.

### Steam starts as the seat's copy

Once the seat's copy of Steam exists, each seat start writes three things into the seat
account's hive, all naming the copy under its IPC name:

- `Software\Punktfunk\SeatSteam`, with `Exe` and `Ipc` = `pfseat<seat id>`;
- a `steam://` handler in its classes hive, with the marker value `PunktfunkSeat`;
- Steam's `Run` entry.

SYSTEM owns both keys; the seat may only read them. The box's public Desktop `Steam.lnk` and the
shared Start menu's `Steam\Steam.lnk` start
`punktfunk-tray.exe --steam "<their steam.exe>" <their arguments>`. That starts the copy for an
account with `SeatSteam`, and the box's Steam for any other. Their original targets are kept in
the Seats key's `SteamLinks`, and put back when seats go off.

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

A seat usually has no sound card, so the host mints a render endpoint per seat by binding Valve's
Remote Play streaming drivers. `SteamStreamingSpeakers.inf` and `SteamStreamingMicrophone.inf`
must already be bound to a device, or sit in
`%CommonProgramFiles(x86)%\Steam\drivers\Windows10\<x64|arm64>\`, where Steam's first start puts
them ([Prepare Windows Server](/docs/windows-seats#prepare-windows-server)). Without them a seat
streams video with no audio. Pad audio needs neither, because it comes from the seat listener.

```
powershell -File check-seat-audio.ps1
```

[`check-seat-audio.ps1`](https://git.unom.io/unom/punktfunk/src/branch/main/packaging/windows/check-seat-audio.ps1)
exits 1 when neither driver is present. A virtual cable is no substitute: the host never picks
one for desktop audio, `PUNKTFUNK_MIC_DEVICE` only pins the microphone, and a cable pinned with
`PUNKTFUNK_LOOPBACK_DEVICE` is shared by every seat.
