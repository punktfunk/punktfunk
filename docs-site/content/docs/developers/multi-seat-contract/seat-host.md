---
title: What a seat host does differently
description: How a host started as a seat departs from a plain host — its display, the Seat defaults, the box's trust and library, its own titles and each profile's layer.
---

Learn what changes when `punktfunk-host serve` runs as a seat. It is the same binary as a plain
host; the rules below are what its
[environment](/docs/developers/multi-seat-contract/supervisor#the-environment-a-seat-host-is-started-with)
turns on. What a Windows seat host adds is on
[Windows seats](/docs/developers/multi-seat-contract/windows#a-windows-seat-host).

## Which role a host takes

A host decides its role once, from the environment and `--door`, in `pf_paths::seat::HostRole`.

| Role | Set by | Its desktop |
|---|---|---|
| Console host | No marker | The machine's own, under its display policy |
| Door | `serve --door`, without the seat marker | None: it never streams |
| Contract seat | `PUNKTFUNK_SEAT_SESSION=1` | One virtual screen, under the seat contract below |
| Owner's row, at the desk | `PUNKTFUNK_SEAT_SESSION=1` and `PUNKTFUNK_SEAT_OWNER=1` | The owner's own, under the owner's display policy |
| Owner's row, headless | The above and `PUNKTFUNK_SEAT_HEADLESS=1` | The row's headless session, whose Game Mode the host runs. It has no monitor, so the stream's screen is the only one, whatever the owner's display policy says about monitors |

"A seat" on this page means a contract seat unless it says otherwise.

## The seat contract, not a display policy

A seat that is not the owner's row reads no `display-settings.json` of its own. Its desktop is
one virtual screen at the occupant's mode.

- It never mirrors a real monitor, keeps one lit, powers one off or PnP-disables one, and it
  never routes a game to a session of its own.
- A second device shares the occupant's screen when the box would let it join, by the device's
  own `mode_conflict` or the box's. Otherwise it is refused as busy, the same way the door
  refuses it before a redirect.
- Of a device's display settings in the box console, four follow it onto a seat: the largest
  mode, the scale, the `mode_conflict` rule and (on Linux) the identity. Linger and topology stay
  at an unconfigured host's defaults, and the box's host-wide identity never reaches a seat.
- On a KWin seat, each device gets an output name of its own, `Virtual-punktfunk-<n>`. One set to
  `shared` uses `Virtual-punktfunk`. A Windows seat keeps its one fixed display.
- `GET /display/settings` lists nothing in `enforced`, and per device only `max_mode`, `scale`,
  `mode_conflict`, and on Linux `identity`. Every display settings or session settings write
  answers 409.

## The Seat defaults

The box writes `seat-defaults.json` into its config directory when it starts and after each
settings change. The seat re-reads the file when it changes, so a change reaches the seat's next
session.

| Key | Means |
|---|---|
| `end_on_game_exit` | A seat's stream ends when its game exits. |
| `max_mode` | The largest mode a seat grants a device that has no cap of its own. |
| `library_writable` | Linux: seats update and install into the owner's Steam libraries. The daemon reads it from the box's copy when a seat starts. |
| `dualsense_usbip` | The box's own **DualSense over USB/IP** switch: a seat's DualSense is a USB/IP pad with a sound card exactly when the box's is. |
| `browser`, `browser_origins` | Each seat runs a browser plane of its own, under those origins. |
| `background_input` | Windows: every app a seat starts reads GameInput in the background. |
| `ipv6`, `ipv6_public` | Each seat listens on IPv6, and answers public IPv6 addresses, when the box does. |
| `seat_limit` | The box's seat limit. No seat applies it: the Linux daemon reads it from the box's copy before it adds a seat. |

Session settings that the seat's profile holds in its own layer (below) come first;
`end_on_game_exit` applies where the profile holds none. On a person's own Linux account a
game's exit always returns to the desktop. The box itself applies **Seats kept warm** and
**Stop idle seats**.

## The box's trust, its own key

The seat never writes the pairing store or the profiles.

- A grant changed in the box console applies at the seat's next check, and within about three
  seconds to its live sessions: a narrowed grant takes effect, and an unpair, an expiry or a
  removed profile ends the session.
- The seat mints and keeps its own identity in `PUNKTFUNK_CONFIG_DIR`, never the box's. While it
  runs, the supervisor records its certificate's SHA-256 in the ledger.
- The box's `Redirect` carries that pin (field 7), and `enumerate` lists it as `seat.pin`, so a
  client pins the seat through the box it already trusts. A seat whose pin the box doesn't hold
  yet is unavailable.
- Sleep, restart and shut down are refused. The box's own host does those, and it ends the
  sessions on every seat first.

## The box's library, on Windows

A Windows seat runs none of the box's plugins. It lists and launches the box's titles as its own
user, and answers every change to the box's library with 409.

- Titles from sources that belong to one account (Playnite, Game Bar, Amazon, itch, Hydra) are
  left out.
- It runs the box's emulators from `%ProgramData%\punktfunk\emulators`, with the firmware the
  box's plugins staged.
- The box's host tails each running seat's `game.*` events into its own bus, with `seat` naming
  the profile. The box's plugins hear them; its hooks don't.
- For a seat's held launch (see [Events](/docs/developers/multi-seat-contract/door#events)), the
  box's host runs its own plugins, then releases the hold on the seat.
- The box host's save and firmware routes take `?profile=<id>` for a profile with a seat. They
  read and write that seat account's copies, in its profile folder. A seat host answers those
  routes with 409.

## The box's library, on Linux

The box's library is the owner's. A seat other than the owner's row runs none of the box's
plugins, and of the box's library it lists and launches only what it can start as its own user:

- `steam_appid` with an id that fits in 32 bits, and `steam_ui`, with its own Steam;
- `emulator`, when it has a copy it can run and a game file it can read.

The seat answers every change to the box's library with 409. The owner's host installs a
Flathub emulator box-wide through `install_flatpak` and an archive build through
`install_emulator`, so every seat runs it with its own config and saves in its home. Which
emulators stay the owner's is in [Profiles](/docs/profiles#on-linux). At a launch, the seat
installs the RetroArch core the entry names into its own RetroArch, and places the firmware from
its library copy.

## Its own runner's titles

What a plugin of the seat account's own runner publishes with `PUT library/provider/{provider}`
lands in the seat host's own titles (below), under `own:` ids.

| Seat | Its own runner |
|---|---|
| A made Linux seat | The seat account's `punktfunk-scripting` user unit, which reads the seat's config directory. The package enables the unit for every account. |
| A person's own Linux account | [Their seat's own runner](/docs/developers/multi-seat-contract/own-account#their-runner) |
| Windows | [The seat's runner](/docs/developers/multi-seat-contract/own-account#a-windows-seats-runner) |

- A `?store=` claim is dropped there, so no row shadows a title of the box's.
- The provider's running and download reports read those rows, and the box learns their names
  and pictures the same way it learns the others'.
- On a person's own account only their session and their plugins write these rows, and a
  provider row that neither wrote lists nothing.

## Its own runner's folders

A plugin installed in the seat's own `plugins/` reads its manifest and grants from the seat's
own config directory, never the box's, even for a plugin of the same id. Any other plugin reads
the box's copy.

- On a made seat the operator decides the plugin's folders. On both kinds of seat the seat's
  person decides them too.
- A folder the seat's account can't list is refused (`not_readable`).
- On a person's own account, and for a Windows seat's person, an emulator or core install asked
  through a grant stays refused (`emulators_own_account_yet`).
- On Windows the seat's account lists the folder and places its access itself, so a grant opens
  only a folder whose permissions that account may change.

## One profile

The seat serves the profile whose seat it is. A connect that names any other profile, the
owner's included, is refused as an unknown profile. A connect that names no profile plays as this
seat's profile. Only the owner's row also serves the owner and the profiles that share the
owner's desktop.

## A profile's own layer

Each profile except the owner may keep a layer of its own over the box's library, in the library
directory at `library-profiles/<profile id>/`. The layer holds `library-hidden.json`,
`library-scanners.json`, `library-overrides.json`, `library-picks.json` and
`session-settings.json`, each in the shape of the box's file, and `library-age-limit.json`, which
the box has no copy of: the strictest age rating the profile sees, and the titles allowed past it.
A file that doesn't read limits to the mildest rating.

- Only the host-minted id (12 lowercase hex characters) names a folder.
- Nothing in a layer runs: no custom entry, command, `prep` or hook.
- The host that writes the library writes the layers, and removing a profile removes its folder.
- A layer adds and narrows, and never widens. A title is hidden, or a source is off, when either
  the box or the profile says so. The profile's game override (for the game or its source) and
  its art pick for a slot win over the box's.
- Session settings are the profile's file when it has one, and only a profile with a seat of its
  own has them.

Who applies a layer:

- A seat reads its own profile's folder, found through the box's `profiles.json` in its trust
  directory, for its list, launches, art, game overrides and session settings.
- The owner's host applies the layer of the profile a session resolved to (sharing the owner's
  desktop or taking turns), at launch and for game overrides.
- On the box, `?as=<profile id>` on the library routes and on `session/settings` reads and writes
  that layer. For a profile with a seat of its own, `?as=` lists what its seat lists.
  `DELETE session/settings?as=` drops the profile's own session settings, so its seat takes the
  Seat defaults again.

## A profile's own titles

A seat host keeps titles of its own, launch command and `prep` included, in `library.json` in its
own config directory.

- On a seat host the custom-entry routes write there, under `own:<12 hex>` ids that the box never
  mints. A write that names any other id answers 409.
- On a person's own account only
  [their own session](/docs/developers/multi-seat-contract/own-account#the-persons-own-session)
  writes one. Any other lane answers 403 `library_own_account_person`, or
  `library_own_account` where that lane is closed.
- The seat's list carries them on top of its profile's view, marked `own`. They launch, run
  `prep` and serve art as the seat's user, regardless of the rules for what a seat lists of the
  box's library.

The box keeps a copy of the list so it can show these titles too:

1. `GET library/own` on the seat answers each title's id, title, platform and `http(s)` art, and
   never how it starts.
2. The box asks for it when a seat's host comes up, and again on each `library.changed` the seat
   sends.
3. The box stores it through `PUT library/own?as=<profile id>` on the host that writes the
   library: the owner's host behind a door, the box host on Windows.
4. That host keeps it as `own-titles.json` in the profile's layer, under the profile the seat
   belongs to. It drops a row with a bad id or title, and a cover or platform it would not store.
   An answer that isn't a list, lists more than 500 titles or repeats an id leaves the stored
   titles as they were.

`?as=` and the door's answer to a device list those rows, marked `own`, with no launch. The box
refuses to start one, with the same sentence a title gets that this desktop can't start.

## A path for an invited device

A friend's device reaches the box through an
[invite](/docs/how-it-works#a-friend-outside-your-network): both routers are open for the box's
port and for nothing else. A seat host answers on a port of its own. So before the box's host
redirects such a device, it has the seat host open a path.

```mermaid The seat host opens a path, then the box's host redirects
sequenceDiagram
  participant D as Friend's device
  participant B as Box host
  participant S as Seat host
  participant I as Invite server
  D->>B: ClientHello, a profile with a seat
  B->>S: POST invites/path
  S->>I: Hello
  I-->>S: Cookie, with the seat host's public address
  S->>D: Punch, for 5 seconds
  S-->>B: that address
  B-->>D: Redirect to that address
  D->>S: ClientHello, from the socket that reached the box
```

- The box's host asks only for a device whose certificate it approved or let in through an
  invite, and whose connection comes from a public IPv4 address. Every other device gets the
  plain `Redirect`. A browser is never asked for.
- The ask is `POST /api/v1/invites/path` on the seat host's loopback API. Its body names the
  invite server's address (`server`), the device's address (`device`) and the punch tag of the
  device's knock (`tag`). The answer's `addr` is the seat host's public address. Any other host
  answers `invite_path_not_seat`.
- The seat host sends `Hello` from the socket it serves QUIC on and reads its address from the
  `Cookie`. It registers nothing at the invite server. Without a `Cookie` within 2 seconds it
  answers `invite_path_no_answer`.
- The box's host asks again every 500 ms, for 8 seconds, or 15 when this connect started the
  seat. Without a path by then it refuses the connect as it does for a seat that is unavailable:
  a redirect to a closed port would only time out.
- The `Redirect` carries that address and port. The client dials it on the socket its join
  opened and doesn't join again.
- A seat host makes no invites of its own: making one answers `invite_seats`.

## Not a host of its own to clients

A seat host never advertises over mDNS, whatever `PUNKTFUNK_MDNS` says. Its `Welcome` carries
management port `0`, because its API answers on loopback only, so a client keeps using the box's
port, where the library comes from.

## No status tray

A seat host doesn't start or supervise a tray; the supervisor is the control surface.
