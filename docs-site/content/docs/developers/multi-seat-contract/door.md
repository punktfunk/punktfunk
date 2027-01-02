---
title: The owner's row and the door
description: How a Linux box stays reachable with nobody logged in — the door, which calls it answers itself, how events pass between the hosts, and the seat the owner plays on.
---

Learn how a Linux box answers clients while nobody is logged in: what the door answers itself,
what it passes on, and how the owner becomes a seat like any other.

**Reachable without logging in** ([Seats on Linux](/docs/linux-seats)) is the setting that turns the
door on. The *door* is then the box's own host. It is `punktfunk-host serve --door`, which
`punktfunk-door.service` runs as the `punktfunk` user with `PUNKTFUNK_CONFIG_DIR=/var/lib/punktfunk`.

The door announces the box on the network, pairs devices, serves the management API, and decides
which seat each connect goes to. It never streams: it opens no display, capture, input or audio
device. The box's owner plays on a seat too, the *owner's row*. That seat's host is called the
*owner's host* here, and it runs the box's plugins and keeps the library.

```mermaid What the door does with a call
graph LR
  C[Client or console] --> D[Door]
  D -->|Redirect| S[Seat host]
  D -->|"forwarded calls, events"| O["Owner's host"]
  D -->|"seats.sock"| SUP[Supervisor]
```

- The door answers a connect with a `Redirect` to a seat, or refuses it with `SEAT_UNAVAILABLE`.
- `GET /api/v1/host` reports `door: true`.
- A host started with `PUNKTFUNK_SEAT_SESSION=1` is a seat host, even when it also gets `--door`.

The `punktfunk` user's primary group is `punktfunk-door`, a group for the door alone. The seat socket
and the box's library copy belong to it. The door is not in the group `punktfunk`, because that
group's members may attach virtual USB devices (it owns the usbip attach nodes) and may run
`pf-dm-helper` as root (polkit authorizes them). `door-helper ports` and `door-helper on` move a
`punktfunk` user that has any other primary group into `punktfunk-door`.

## Keeping the box awake

A seat's session has no logind seat, so logind doesn't let it block sleep. The door keeps the box
awake instead. While anyone plays on a running seat, it holds a logind `sleep` block, which the
polkit rules in `49-punktfunk-door.rules` allow. The screen at the desk can still go dark.

## The library every client reads

Every client reads its library from the door. The door reads it from the box's copy of the owner's
library, `/var/lib/punktfunk-seats/library`, which its `PUNKTFUNK_LIBRARY_DIR` names. That copy holds
the whole library, for every profile, and the door never writes it.

A cover in that library can name a file in the owner's home, which the door can't read. So the door
asks the owner's host for the picture, over that host's loopback API. While that host is down, the
cover answers 404. Asking for a cover never starts the owner's session.

A title's play stats are the owner's and every seat's, added up from the
[copies beside the library](/docs/developers/multi-seat-contract/linux#play-stats). The time a title
was first listed comes from the owner's host too, or from the door for a title that is
[new since](/docs/developers/multi-seat-contract/linux#first-seen-times).

## Which calls the door answers

| Calls | Who answers |
|---|---|
| The routes open to everyone (`health`, `webtransport`, `auth/device/*`, `auth/person/*`, `local/summary`) | The door itself |
| Pairing (`native/*`), friend invites (`invites/*`), `profiles/*`, power (`actions/*`), `update/*`, `client-logs/*`, `logs`, `events` and `events/relay` | The door itself |
| Reads of the library copy (`library`, `library/page`, `library/changes`, `library/art/*`) | The door itself |
| `host` (with the owner's `gamestream`), `host/settings`, `status`, `diagnostics`, `diagnostics/refresh` and `diagnostics/export` | The door, merged with the owner's host's answer |
| A device's screen actions (`actions/display.next`, `actions/display.release`), and their rows in `GET actions` | The host of the seat the device plays on, which answers as it would to that device. The door has no screen of its own. |
| A device's `game/end`, `GET display/targets`, `PUT display/clients/*` and `GET compositors` | The host of the seat the device plays on, which answers as it would to that device. A `game/end` from the box itself goes to the owner's host. |
| A device's `library/install/*` and `game/launch` | The owner's host, which answers as it would to that device. Its plugins download into the shared game files. While a seat's host lists the title as played, the door refuses `DELETE library/install/*` itself, also from the console, because the owner's host can't see that seat. |
| A device's changes to a locked profile, once the door has found that the device is that profile's [person](/docs/developers/multi-seat-contract/profile-locks#the-person) | The owner's host |
| Every other admin call | The owner's host, over its loopback API |

A path that contains a `.` or `..` segment is never passed on.

- On `host/settings`, the door's own rows are `host_name`, `mdns`, `invite_server`, `update_check`,
  `update_apply`, and every row that goes into the
  [Seat defaults](/docs/developers/multi-seat-contract/seat-host#the-seat-defaults), such as
  `webtransport` and `ipv6`. Every other row is the owner's host's.
- `status` lists every seat's sessions, games and downloads for the operator. Each row has a `seat`
  field, which names the profile whose host runs it.
- `diagnostics/export` with `seat=<profile>` is the file of that profile's seat host. The door adds its
  own log and the device logs, which only it keeps. An export about no session also has the log of
  each seat that runs, as `seats/<seat>.log`.
- Past sessions (`session/last`) and performance recordings (`stats/*`) are each host's own. The console
  reads a seat's through `profiles/<id>/proxy/…`.
- When the door passes a device's call on, it names the device in the header `X-Punktfunk-Device`. A
  seat host accepts that header only with its admin token and only for a device paired there. It then
  allows what that device's access level allows.
- The test `every_route_has_a_side_on_the_door` checks this table against the API document.

When the other host doesn't answer:

- A call to a seat that is stopped starts the seat, and answers 503.
- Some reads never start a seat. `host`, `status` and `diagnostics` then answer without that seat's
  part. A read by a device, or in a person's session, answers 502.
- A host that doesn't answer gives 502. So does every call that needs another host while the seat
  supervisor doesn't answer.
- On a box with no owner's row, every call for the owner's host answers 503, and so does a change to
  one of its rows of `host/settings`. The door never uses its own files in their place.

The answers to `events` and `session/*/pads` are streams, which the door passes on as they arrive.

## Events

Each host has an event stream of its own. The door and the seats pass events to each other, so that
the web console sees everything on one stream, and the owner's hooks and plugins hear what happens on
the door and on every seat.

From a seat to the door:

- The door adds each running seat's events to its own stream. The event's `seat` field names the
  profile whose host sent it.
- The owner's `library.changed` goes out only after the door has asked the supervisor to copy the
  library (`sync_library`). The door lists that copy, so a client that reads the library again on the
  event sees the change. The door waits 2 seconds for the supervisor, then sends the event anyway.
- The door also sends a seat's `game.*` events to the owner's host, with `seat` kept. The owner's
  plugins hear them. No host's hooks run on them.
- The door skips an event whose `seat` field is already filled in, because a host has passed that
  event to the seat before.

From the door to the owner's host:

- The door posts its own events (`pairing.*`, `access.*`, `invite.*`, `host.*`, `action.*`,
  `update.*`) to `POST /events/relay` on the owner's host. That host's hooks run on them, in the
  owner's session. The door runs no hooks.
- While friends wait at an invite, the door also posts their number there every three seconds as
  `invite_knocks`, for the owner's status icon.
- When Punktfunk came from a distribution package or a system extension, the owner's host applies its
  updates. There the `update.*` events come from the owner's row, and the door sends none.
- When a device asks for access (`pairing.pending`), the door starts a stopped owner's session, and
  sends the event once that host answers, within two minutes. It keeps trying while the supervisor
  doesn't answer. At most eight of these wait at once.
- A stopped owner's host misses every other door event.

No kind of event goes both ways, so none can come back to the host that sent it.

A plugin can hold a launch until it has finished its own work. A made seat runs none of the box's
plugins, so its launch waits while the owner's host runs them:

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

The seat waits up to 130 seconds for `POST /game/holds/{token}/release`, and then starts the game
anyway. The door sends that call once the owner's host has run the plugins, whatever they answered.
When the owner's host isn't running, the door sends it at once. A seat on a person's own Linux
account runs its own plugins and refuses that route, so its `game.launching` carries no hold token
and the launch waits for those plugins only.

A launch can also need a title that isn't installed. The seat's host then says `downloads.changed`
with the state `wanted` and the library id, and shows the launch as waiting:

```mermaid A seat's launch waits for a download
sequenceDiagram
  participant S as Seat host
  participant D as Door
  participant O as Owner's host
  S->>D: downloads.changed, wanted
  D->>O: POST library/install/{id}
  loop until the download ends
    D->>O: GET downloads
    D->>S: PUT library/provider/{provider}/downloads
  end
```

- The door looks the id up in its own copy of the library, so a seat can only ask for a title that
  the box lists.
- The door repeats only what the plugin reported anew. A plugin that stops reporting ends the seat's
  wait after 30 seconds, as on the box.
- When the plugin refuses, the seat hears `failed` with the plugin's reason, and the player reads it.
- The download goes on when the player leaves.

## The console handoff, idling and updates

`ctl console-url` opens the web console without its password. It signs a ticket with the host's admin
token, and the console accepts the ticket. Behind a door the console checks tickets against the
door's token, which the owner can't read. So the door keeps the token of the owner's host in
`owner-handoff-key` in its own directory, and its console accepts tickets signed with that one too. It
never keeps the token of any other seat's host, because that seat's user can read it.

Before it opens the console, `ctl console-url` checks the console's certificate. In a seat it can't
read the door's certificates. So the supervisor writes their SHA-256, one hex line each, to
`/run/punktfunk/console-pins` (owned by root, `0644`), and the seat compares the console's
certificate with those.

- The owner's row never stops for being idle, because it runs the plugins and keeps the library.
- A logout on the owner's row's desktop starts the row again. Any other Linux seat stays stopped
  after a logout.
- When an update replaced the seat host's program, the seat host restarts once nobody plays on it. The
  seat's session then starts the new program. So an update ends no play on a seat but the owner's,
  and only the owner's host asks before it starts one.

## Display settings and hooks

`display-settings.json` and `hooks.json` belong to the owner's host alone. That host also writes the
display settings per device, and `door-helper` copies neither file.

The supervisor copies `display-settings.json` with the library, into `library/`. The door reads it
there to decide what a second device gets on a seat
([below](#a-second-device-on-a-seat)), and each seat's trust copy takes it from there.

When a device is unpaired on the door, the door has the owner's host drop that device's display
settings (`DELETE display/clients/{fingerprint}`). While the owner's session is still starting, it
asks again for about two minutes.

The action `host.restart` on the door restarts the owner's host, then the door itself. Both exit, and
their units start them again.

## A second device on a seat

A seat has one screen. When a device picks a profile that another device streams, one of them can't
have what it wants, and a rule decides which. The rule is the arriving device's own `mode_conflict`,
or else the box's. `on_a_seat` in `pf-vdisplay` turns it into the answer. The door asks it before a
redirect, and the seat's host asks it for a device that dials the seat directly, so both give one
answer.

| `mode_conflict` | `seat_takeover` on | `seat_takeover` off |
|---|---|---|
| `join` | Joins the screen | Joins the screen |
| `steal` | Takes the seat over | Refused |
| `separate` | Takes the seat over when its `ClientHello` sets `take_over` (tag 43), else refused | Refused |
| `reject` | Refused | Refused |

A device that came in through a friend invite gets the `off` column always. Its pairing record says
so (`invited`), and the seat's host reads that in its trust copy.

A takeover only ever replaces a refusal. The owner's row is not in this table: the owner's host has a
second screen to give, and follows its own display settings. The door refuses a second device there
unless its rule is `join`.

```mermaid A takeover through the door
sequenceDiagram
  participant B as Arriving device
  participant D as Door
  participant S as Seat host
  participant A as Playing device
  B->>D: ClientHello, take_over
  D->>D: unlock, seat runs, path is open
  D->>S: DELETE /session?reason=taken&by=...
  S->>A: close TakenOver, "TV took over this profile."
  D->>S: GET /status until only B is listed
  D->>B: Redirect
```

- The door ends the other stream last. A device that is refused for its password, its PIN or a
  missing path ends nobody's stream.
- The seat host ends its streams as `stolen`, so the desktop and its game stay. The door waits up to
  5 seconds for them to leave, and refuses the arriving device when they don't.
- Pad sessions hold no screen. They stay, and the door doesn't wait for them.
- `by` is the arriving device's certificate fingerprint. The seat host reads the name in its own copy
  of the pairings.
- The close is `TakenOver` (`0x77`) with the message `close_taken_over_by`, for a client whose hello
  offers feature 62. Any other client gets the plain end of a stream, code 0.

The list of profiles tells an app when to ask. `seat.in_use` is present while another device streams
the seat, or while its person has [a login open at the host](/docs/developers/multi-seat-contract/own-account#the-monitor-wins):
`by` says what uses it, `last_used_s` is the time since the seat's last input (from
`last_input_s` in the seat host's `/status`), and `may_take` is true when the table's `separate` row
applies to the asking device. The app asks only then.

## The owner's row

Behind a door the box's owner plays on a seat like everybody else. The *owner's row* is that seat's
row in the ledger, and it runs on the owner's own account. The supervisor's command
`adopt-owner <user>` adds it, for an ordinary account that exists: uid 1000 or higher, outside
60001–65535 and below 2³¹, and never a seat's.

- The command works only for the account that `door-helper on` recorded in
  `/var/lib/punktfunk-seats/owner`. Any other account, or any account while nothing is recorded,
  answers `owner_not_recorded`. Only root writes that file, so the door can't name another
  account.
- When the door is switched off, it reads the account from that file and doesn't ask the supervisor.
  So a supervisor that doesn't answer never keeps the door on.
- Deleting the row never removes the account or its home.
- The row takes a slot and ports from the same pools as other seats. The door sends the owner's
  profile, and the profiles that share the owner's desktop, to it.

The row's [environment](/docs/developers/multi-seat-contract/supervisor#the-environment-a-seat-host-is-started-with)
leaves out `PUNKTFUNK_CONFIG_DIR`, `PUNKTFUNK_LIBRARY_DIR`, `PUNKTFUNK_HOST_NAME` and
`PUNKTFUNK_GAMESTREAM`. So the owner's host keeps using `~/.config/punktfunk`, the library that the
owner's plugins write, and the owner's own settings.

- An ACL entry on the environment file lets the owner read it. So the owner's user service
  `punktfunk-host` uses the row's ports from the boot on, whether or not the owner is logged in.
- The owner's own web console, `punktfunk-web.service`, doesn't start while that file exists, because
  the door's console has the port.
- With the owner's GameStream setting on, the owner's row is the box's Moonlight host, and uses the
  owner's own Moonlight pairings. The door can't send a Moonlight client on to another host, and no
  other seat serves Moonlight.

## Browsers

Each host that streams to browsers has a listener of its own for them, its *browser plane*. A browser
that sets the feature `PROFILES` is redirected to the browser plane of its seat. The `Redirect` names
that plane's port and the hash of its certificate (field 8). The browser accepts only that
certificate, and binds its credential to it.

A running seat host follows the box's Seat defaults within seconds. Its browser plane opens on its
port, for the origins the box allows, and closes when the box stops streaming to browsers. A seat
host without Seat defaults follows its `PUNKTFUNK_WEBTRANSPORT*` variables.

## Only one host runs for the owner [#one-owner-host]

The owner has two ways to run a host: the row's unit, and the user units `punktfunk-host` and
`punktfunk-kde-session` in the owner's own login. The user units don't start while the row's unit
runs, which they see from its runtime directory. The row's unit runs its host in a logind session of
class `background`, on a D-Bus of its own, separate from what the owner has on the monitor.

## When the owner logs in at the desk [#the-monitor-wins]

The supervisor asks logind every 2 seconds. When the owner has a session on a logind seat, one that
isn't the row's own, the supervisor stops the row's unit and starts the owner's user units. A
device that plays as the owner then streams the desktop on the monitor. The supervisor never ends
the owner's own session.

## Switching

`PUT /api/v1/profiles/door` with `{"on": true}` or `{"on": false}` turns the door on or off. It
answers 202, or 204 when the box is already in that state. The owner's user must be in the
`punktfunk-update` group. A member of the group can switch the door for their own account only.

```mermaid Who runs a door switch
graph TD
  H["Owner's host or door"] -->|starts| U["punktfunk-door-on or off service"]
  U --> DH[door-helper]
  DH -->|execs| SW["punktfunk-seats door on or off"]
```

The owner's host starts `punktfunk-door-on@<user>.service`, and the door starts
`punktfunk-door-off@<user>.service`. Both run `door-helper`, which execs
`punktfunk-seats door on|off <user>`. That command runs as root. It copies the box's files between
the owner's `~/.config/punktfunk` and `/var/lib/punktfunk`, and turns the units on or off. It never
opens a file in either folder as root: a command that runs as the owner or as the door, through
`runuser`, reads and writes each one.

### What moves

- The box's identity, its pairings and its profiles with their pictures.
- The web console's password, and its `web-session-key` and `web-session-epoch` (on SteamOS, its
  `PUNKTFUNK_UI_SECRET` line). So a console that is signed in stays signed in.
- Switching on also gives the door the owner's `host-settings.json`, so the door's own rows start as
  the owner set them, and removes any leftover `seat-defaults.json` after adopting the owner's row so
  the door writes fresh defaults.
- Changes to `clipboard` on the door are also sent to the owner's host, `null` resets included, so a
  cleared or lowered policy stays that way if profiles are switched off or the package is removed.
- Before it switches off, the door sends the rows it stored to the owner's host. It answers 503
  while that host starts.

### If switching on is interrupted

1. The command writes `/var/lib/punktfunk-seats/door-hold`. While that file exists, the door's units
   don't start.
2. It writes the account to `/var/lib/punktfunk-seats/owner`.
3. It copies the owner's files to `/var/lib/punktfunk`, starts the supervisor and adds the owner's
   row.
4. It removes `door-hold` and starts the door's units.

When the command ends halfway, the door stays off. The next switch, on or off, finishes the job. When
a first switch on fails, the command also undoes what it did: it removes the record, the hold and the
owner's row.

### Who may switch

The command decides this from the `owner` file, while it holds a lock that keeps a second switch out:

- Switching on is refused while the file names another account.
- Switching off is refused for any account but the one the file names. That account may switch off
  even if it has left the group since.
- When the account that the file names no longer exists, a member can take the door over by switching
  it on. The member's files then replace the box's, one by one, where the member has the same file.
  Switching off for an account that no longer exists leaves the box's files in `/var/lib/punktfunk`.
- An account counts as gone only when `getent` finds no such user, and every `passwd` source of the
  box is local. Any other `getent` status, or a source such as `sss` or `ldap`, refuses both.

The owner's host applies the same rules before it starts a switch. So the console can say which
account the door is on for, without trying a switch. When a switch is refused or fails, the host that
started it sets `door_switch_failed` in its `GET /host`, and the console stops waiting.

### When files don't arrive

- A first switch on that isn't a takeover removes each file in `/var/lib/punktfunk` that the member
  doesn't have, pictures included.
- When not all files arrive back in the owner's folder, switching off still turns the door off and
  brings the owner's host and console back. Their `GET /host` reports the failed switch.
- A file over 8 MiB, or a listing of the profile pictures over 1 MiB, counts as a file that didn't
  arrive.
- After such a failed switch, the `owner` file, the box's files and `door-hold` all stay. The next
  switch on keeps the box's files, and the switch off after it hands them back.

### The console's password

The owner's console loads the password file as an environment file, and on SteamOS a shell sources
it. So switching off hands back only the door's `PUNKTFUNK_UI_PASSWORD`,
`PUNKTFUNK_UI_PASSWORD_HASH` and `PUNKTFUNK_UI_SECRET` lines, and only when a shell can read the value
safely:

- the value has only plain characters (letters, digits, `_.,:=+/@%^-`), or is in single quotes with
  no quote inside;
- it has at most 255 characters.

If the door's file has no such line, the owner keeps the password file they had.

## The box's ports

The door uses the ports that the owner's `host.env` names (`PUNKTFUNK_MGMT_BIND`,
`PUNKTFUNK_NATIVE_PORT`), so the box's address stays the same when the door is switched on. The
door's console uses the address the owner's console had (`PUNKTFUNK_UI_BIND`, from `web.env` on
SteamOS).

Before each start of the door, `door-helper ports` (`punktfunk-seats door ports`) reads both files as
the owner. It writes those three lines to `/var/lib/punktfunk-seats/host.env`, which only root can
write. So a later edit of the owner's files reaches the door at its next start. For each key the
command takes the last line, removes one pair of matching quotes, and accepts only a value of address
characters (letters, digits, `.:%_-[]`).

On NixOS the door also takes the two port keys from `services.punktfunk.host.settings`, and its
console follows `services.punktfunk.web.bind`.
