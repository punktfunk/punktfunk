---
title: The owner's row and the door
description: How a Linux box stays reachable with nobody logged in — the door, which calls it answers itself, how events cross, and the seat the owner plays on.
---

Learn how a Linux box answers clients while nobody is logged in: what the door answers itself,
what it passes on, and how the owner becomes a seat like any other.

On a box with [**Reachable without logging in**](/docs/profiles#on-linux) on, the box's own host
is the door: `punktfunk-host serve --door`, run as the `punktfunk` user by
`punktfunk-door.service` with `PUNKTFUNK_CONFIG_DIR=/var/lib/punktfunk`. The door advertises,
pairs, serves the management API and places every connect. It never streams: it opens no
display, capture, input or audio device.

```mermaid What the door does with a call
graph LR
  C[Client or console] --> D[Door]
  D -->|Redirect| S[Seat host]
  D -->|"forwarded calls, events"| O["Owner's host"]
  D -->|"seats.sock"| SUP[Supervisor]
```

- A connect is answered with a `Redirect` to a seat, or refused with `SEAT_UNAVAILABLE`.
- `GET /api/v1/host` reports `door: true`.
- A host started with `PUNKTFUNK_SEAT_SESSION=1` is a seat host and never the door, however the
  door is asked for.

The door's primary group is `punktfunk-door`, which is its own. The door is not in `punktfunk`,
the group that owns the usbip attach nodes and that `pf-dm-helper`'s polkit action authorizes.
The seat socket and the box's library copy belong to `punktfunk-door`. `door-helper ports` and
`door-helper on` move a `punktfunk` account that has any other primary group into it.

## Keeping the box awake

A seat's session has no logind seat, so it may not take a logind block. The door keeps the box
awake instead: while anyone plays on a running seat, it holds a logind `sleep` block, which
`49-punktfunk-door.rules` grants it. The screen at the desk can still go dark.

## The library every client reads

Every client reads its library from the door, whose `PUNKTFUNK_LIBRARY_DIR` is the box's library,
`/var/lib/punktfunk-seats/library`: all of it, for every profile, read only.

A cover there names a file in the owner's home, which the door can't read. So the door asks the
owner's host for the cover over that host's loopback API. While that host is down, the cover
answers 404. Asking for a cover never starts the owner's session.

## Which calls the door answers

| Calls | Who answers |
|---|---|
| The open routes; pairing (`native/*`); friend invites (`invites/*`), of which a box with seats makes none; `profiles/*`; power (`actions/*`); `update/*`; `client-logs/*`; `logs`, `events` and `events/relay`; the library copy's reads (`library`, `library/page`, `library/changes`, `library/art/*`) | The door itself |
| `host` (with the owner's `gamestream`); `host/settings`; `status`; `diagnostics` and `diagnostics/refresh` | The door, merged with the owner's host's answer |
| A device's `game/end`, `GET display/targets`, `PUT display/clients/*` and `GET compositors` | The seat the device plays on, as that device |
| A device's `library/install/*` | The owner's host, whose plugins download into the shared game files, as that device |
| A [person's](/docs/developers/multi-seat-contract/profile-locks#the-person) calls, once the door found the person | The owner's host |
| Every other admin call | The owner's host, the same way covers go. A path with a dot segment is never passed on. |

- On `host/settings`, the door's own rows are `host_name`, `mdns`, `webtransport`,
  `webtransport_origins`, the Seat defaults and `update_*`.
- `status` lists every seat's sessions, games and downloads for the operator. Each row carries
  `seat`, the profile whose host runs it.
- A call passed on as a device carries `X-Punktfunk-Device`. A seat host honours that header only
  with its admin token and only for a device paired there, and then answers on that device's
  grants.
- The door itself releases a seat's launch hold on that seat (`game/holds/{token}/release`, see
  [Events](#events)).
- The test `every_route_has_a_side_on_the_door` checks this table against the API document.

When the other side doesn't answer:

- A call to a stopped seat starts it and answers 503, except `host`, `status` and `diagnostics`,
  which wake nobody.
- A host that doesn't answer gives 502, and so does every call while the seat supervisor doesn't
  answer.
- With no owner's row, the owner's calls answer 503, and so does a `host/settings` change to any
  row but the door's own. The door's files never stand in for the owner's.

`events` and `session/*/pads` stream.

## Events

Events cross the same way the calls do.

- Each running seat's events join the door's bus, with `seat` naming the profile whose host
  raised them. The console sees sessions, games, library and plugin changes where they happen.
- The door's own events (`pairing.*`, `access.*`, `host.*`, `action.*`, `update.*`) go to the
  owner's host's `POST /events/relay`, whose hooks run them in the owner's session. The door runs
  no hooks. The two sets of events are disjoint, so nothing comes back around.
- A knock (`pairing.pending`) wakes a stopped owner's session, and reaches its host once that host
  answers, within two minutes, even while the supervisor doesn't answer. A stopped owner's host
  misses any other door event.
- The door lists the box's copy of the library. So the owner's `library.changed` joins the bus
  only after the door has asked the supervisor for `sync_library`, and a client that re-reads on
  the event reads the change. The door waits 2 seconds for that answer, then sends the event
  anyway.
- A seat's `game.*` goes to the same relay route with its `seat` kept. The owner's plugins hear it,
  and no host's hooks run on it.
- An event that a seat host lists with a `seat` already is one a host relayed there, and is never
  taken back.

A seat runs no plugins, so a seat's launch is held for the box's plugins:

```mermaid A seat's held launch
sequenceDiagram
  participant S as Seat host
  participant D as Door
  participant O as Owner's host
  S->>D: game.launching
  D->>O: events/relay
  O-->>D: plugins done
  D->>S: release the hold
```

The launch waits up to 130 seconds for `POST /game/holds/{token}/release`. The door sends it once
the owner's host has run the plugins that hold the stage, whatever they answered, and at once when
that host isn't running.

## The console handoff, idling and updates

The door's console also accepts a console handoff signed with the owner's host's token, the one
that the owner's own `ctl console-url` holds. The door keeps it in `owner-handoff-key` in its own
directory, alongside the owner's row, and never a contract seat's, whose user can read their own.

A seat's `ctl console-url` can't read the door's certificates. So the supervisor writes their
SHA-256, one hex line each, to `/run/punktfunk/console-pins` (root's, `0644`), and the seat checks
the console against those.

The owner's row never stops for being idle, because it runs the plugins and keeps the library. A
logout on its Linux desktop starts it again; any other Linux seat stays stopped after one. A
seat host whose binary an update replaced restarts once nobody plays on it, and its runner starts
the new binary.

## Display settings and hooks

`display-settings.json` and `hooks.json` belong to the owner's host alone. `door-helper` copies
neither, and the owner's host also writes the per-device overlays. The supervisor copies the
display policy with the library (`library/`), the door reads it there for its second-device rule,
and each seat's trust copy takes it from there.

`host.restart` on the door restarts the owner's host, then the door itself. Both stop, and their
units start them again.

## The owner's row

Behind a door, the box owner is a seat like any other. `adopt-owner <user>` adds a ledger row for
an ordinary account that exists: uid 1000 up, outside 60001–65535 and below 2³¹, and never a
seat's.

- It works only for the account that `door-helper on` recorded in
  `/var/lib/punktfunk-seats/owner`. Any other account, or any account while nothing is recorded,
  answers `owner_not_recorded`. Only root writes that file, so the door can't name another
  account.
- The door reads that file to switch off, so a supervisor that doesn't answer never keeps the door
  on.
- Deleting the row never removes the account or its home.
- The row takes a slot and ports from the same pools as other seats. The door places the owner
  profile, and the profiles that share the owner's desktop, on it.

Its [environment](/docs/developers/multi-seat-contract/supervisor#the-environment-a-seat-host-is-started-with)
leaves out `PUNKTFUNK_CONFIG_DIR`, `PUNKTFUNK_LIBRARY_DIR`, `PUNKTFUNK_HOST_NAME` and
`PUNKTFUNK_GAMESTREAM`, so the owner keeps `~/.config/punktfunk`, the library their plugins
write, and their own settings.

- The environment file has an ACL entry that lets the owner read it, so the owner's user
  `punktfunk-host` moves to the row's ports at boot, logged in or not.
- The owner's own console, `punktfunk-web.service`, doesn't start while that file exists, because
  the door's console has the port.
- With the owner's GameStream setting on, the owner's row is the box's Moonlight host, on the
  owner's own pairings. The door can't redirect Moonlight, and a contract seat never serves it.

## Browsers

A browser that sets `PROFILES` is redirected to its seat's browser plane. The `Redirect` names
that port and carries the plane's certificate hash (field 8), which the browser pins and binds its
credential to.

A running seat host follows the box's Seat defaults within seconds: its plane comes up on its
port, under the box's origins, and closes when the box stops streaming to browsers. A seat host
without Seat defaults follows its `PUNKTFUNK_WEBTRANSPORT*` variables.

## One owner host

The row's unit runs the owner's host in a `background` session, on a private D-Bus, beside
whatever the owner has on the monitor. The owner's `punktfunk-host` and `punktfunk-kde-session`
user units stand down while the unit's runtime directory exists.

## The monitor wins

The supervisor polls logind every 2 seconds. When the owner has a session on a logind seat that
isn't the row's own, the supervisor stops the row's unit and starts the owner's user host. The
owner's session is never ended.

## Switching

`PUT /api/v1/profiles/door` with `{"on": true}` or `{"on": false}` answers 202, or 204 when the
box is already in that state. The owner's user must be in the `punktfunk-update` group, and a
member switches the door for their own account only.

```mermaid Who runs a door switch
graph TD
  H["Owner's host or door"] -->|starts| U["punktfunk-door-on or off service"]
  U --> DH[door-helper]
  DH -->|execs| SW["punktfunk-seats door on or off"]
```

The owner's host starts `punktfunk-door-on@<user>.service`, and the door starts
`punktfunk-door-off@<user>.service`. Both run `door-helper`, which execs
`punktfunk-seats door on|off <user>`. That command moves the box's files between the owner's
`~/.config/punktfunk` and `/var/lib/punktfunk`, reading and writing each one as the owner or as
the door through `runuser`, and turns the units on or off.

What moves:

- The console's `web-session-key` and `web-session-epoch` move with the files (on SteamOS, its
  `PUNKTFUNK_UI_SECRET` line), so a signed-in console stays signed in.
- `on` also gives the door the owner's `host-settings.json`, so the door's own rows start as the
  owner set them.
- Before `off`, the door sends the rows it stored to the owner's host, and answers 503 while that
  host starts.

How an on stays safe if it dies:

1. It sets `/var/lib/punktfunk-seats/door-hold`, which keeps the door's units from starting.
2. It writes the account to `/var/lib/punktfunk-seats/owner`.
3. It lifts the hold once the owner's files are in `/var/lib/punktfunk`.

An on that dies halfway leaves the door off until the next on or off finishes the switch.

Who may switch is decided under the switch's lock, from the `owner` file:

- An on is refused while the file names another account.
- An off is refused for any account but the one the file names. That account may switch off even
  if it has left the group since.
- A name whose account no longer exists names no one. A member's on then takes the door over,
  replacing the box's files with their own where they have the same file, and an off for it leaves
  the box's files in `/var/lib/punktfunk`.
- Only a `getent` miss, on a box whose `passwd` sources are all local, counts as "no longer
  exists". Any other `getent` status, or a `passwd` source such as `sss` or `ldap`, refuses both.

The owner's host applies the same rules before it starts a switch, so the console names the
account the door is on for, instead of asking. A switch that is refused or abandoned sets
`door_switch_failed` on the starting host's `GET /host`, and the console stops waiting.

When files don't arrive:

- A first on that isn't a takeover removes each box file the member lacks, avatars included.
- An off whose files don't all arrive home still turns the door off and brings the owner's host
  and console back, and their `GET /host` reports the failed off.
- A box file over 8 MiB, or an avatar listing over 1 MiB, counts as a file that didn't arrive.
- A failed off keeps the `owner` record and the box's files, and holds the door's units with
  `/var/lib/punktfunk-seats/door-hold`. The next on keeps those files, and the off after it hands
  them back.

The owner's console loads the password file as an environment file, and SteamOS sources it in a
shell. So an off hands back only the door's `PUNKTFUNK_UI_PASSWORD`,
`PUNKTFUNK_UI_PASSWORD_HASH` and `PUNKTFUNK_UI_SECRET` lines, and only when the value is plain
characters (letters, digits, `_.,:=+/@%^-`) or in single quotes with no quote inside, at most 255
characters. If the door's file has no such line, the owner keeps the password file they had.

## The box's ports

The door binds the ports that the owner's `host.env` names (`PUNKTFUNK_MGMT_BIND`,
`PUNKTFUNK_NATIVE_PORT`), and its console binds where the owner's console did
(`PUNKTFUNK_UI_BIND`, from `web.env` on SteamOS).

Before each door start, `door-helper ports` (`punktfunk-seats door ports`) reads both files as
the owner and writes those lines to `/var/lib/punktfunk-seats/host.env`, which is root's, so an
update or a later edit reaches the door. For each key it takes the last line, strips one pair of
matching quotes, and accepts only a value of address characters (letters, digits, `.:%_-[]`).

On NixOS the door also takes the two port keys from `services.punktfunk.host.settings`, and its
console follows `services.punktfunk.web.bind`.
