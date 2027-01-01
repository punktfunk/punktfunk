---
title: What a seat host does differently
description: How a host that runs as a seat differs from a plain host — its display, the Seat defaults, what it reads from the box, its own titles and each profile's layer.
---

Learn what changes when `punktfunk-host serve` runs as a seat. A seat host is the same program as a
plain host. The supervisor starts it with a set of
[environment variables](/docs/developers/multi-seat-contract/supervisor#the-environment-a-seat-host-is-started-with),
and those turn on the rules below. Rules that only a Windows seat host has are on
[Windows seats](/docs/developers/multi-seat-contract/windows#a-windows-seat-host). Words such as
*box*, *door* and *owner's row* are explained in
[The words](/docs/developers/multi-seat-contract#the-words).

## Which role a host takes

A host decides its role once, from the environment and `--door`, in `pf_paths::seat::HostRole`.

| Role | Set by | Its desktop |
|---|---|---|
| Console host | None of the variables below | The machine's own, under its display settings |
| Door | `serve --door`, without `PUNKTFUNK_SEAT_SESSION` | None: it never streams |
| Contract seat | `PUNKTFUNK_SEAT_SESSION=1` | One virtual screen, under the seat contract below |
| Person's row, at the desk | `PUNKTFUNK_SEAT_SESSION=1` and `PUNKTFUNK_SEAT_DESK=1` | The login that the person has [open at the desk](/docs/developers/multi-seat-contract/own-account#the-monitor-wins), on one virtual screen under the seat contract below. Game Mode and the gamescope session are the login's own |
| Owner's row, at the desk | `PUNKTFUNK_SEAT_SESSION=1` and `PUNKTFUNK_SEAT_OWNER=1` | The owner's own, under the owner's display settings |
| Owner's row, headless | Those two and `PUNKTFUNK_SEAT_HEADLESS=1` | A session with no monitor, whose Game Mode the host starts. The stream's screen is the only one, whatever the owner's display settings say about monitors |

"A seat" on this page means a contract seat unless it says otherwise.

## The seat contract, not a display policy

A seat that is not the owner's row reads no `display-settings.json` of its own. Its desktop is
one virtual screen, at the resolution and refresh rate of the device that plays on it.

- The seat host never mirrors a real monitor, keeps one lit, powers one off or disables one in
  Device Manager. It never starts a game in a session separate from the seat's desktop.
- A second device joins the first one's screen, takes the seat over or is refused as busy. The
  door's [table](/docs/developers/multi-seat-contract/door#a-second-device-on-a-seat) decides, so a
  device that dials the seat directly gets the door's answer. Nobody's stream ends before the
  profile is open to that device.
- Four of the display settings that the web console keeps per device follow the device onto a seat:
  the largest mode, the scale, `mode_conflict`, and on Linux the display identity.
- How long the screen stays after a disconnect (linger), and the choice of which screens stay on
  (topology), are what a host without display settings does. The box's host-wide display identity
  never reaches a seat.
- On a KWin seat, each device gets an output name of its own, `Virtual-punktfunk-<n>`. A device
  whose identity is `shared` gets `Virtual-punktfunk`. A Windows seat keeps its one fixed display.
- `GET /display/settings` lists nothing in `enforced`, and per device only `max_mode`, `scale`,
  `mode_conflict`, and on Linux `identity`. Every display settings or session settings write
  answers 409.
- The graphics card picked in the box's web console is every seat's too: `gpu-settings.json` in
  `PUNKTFUNK_TRUST_DIR`. A change reaches the seat's next session, and `PUT /gpus/preference` on a
  seat answers 409.

## The Seat defaults

The Seat defaults are the box's settings that every seat starts from. The box writes them to
`seat-defaults.json` in its config directory, when it starts and after each settings change. The
seat re-reads the file when it changes, so a change reaches the seat's next session.

| Key | Means |
|---|---|
| `end_on_game_exit` | A seat's stream ends when its game exits. |
| `max_mode` | The largest mode a seat grants a device that has no cap of its own. |
| `takeover` | A device may end another device's stream on a seat, by the rule above. |
| `library_writable` | Linux: seats update games and install them into the owner's Steam libraries. The daemon reads this from the box's copy when a seat starts. |
| `dualsense_usbip` | The box's own **DualSense over USB/IP** switch. When it is on, a seat's virtual DualSense is a USB/IP device with a sound card, as the box's is. |
| `clipboard` | The box's **Shared clipboard** policy (`off`, `text` or `files`), applied to each seat's next session. |
| `browser`, `browser_origins` | Each seat has a listener of its own for browser clients (its *browser plane*), and admits pages from those origins. |
| `background_input` | Windows: every app a seat starts reads GameInput in the background. |
| `ipv6`, `ipv6_public` | Each seat listens on IPv6, and answers public IPv6 addresses, when the box does. |
| `seat_limit` | The box's seat limit. No seat applies it: the Linux daemon reads it from the box's copy before it adds a seat. |

A profile can hold session settings in [its own layer](#a-profiles-own-layer). Those come first, and
`end_on_game_exit` applies only when the profile has none. On a person's own Linux account, a game's
exit always returns to the desktop.

Two more settings, **Seats kept warm** and **Stop idle seats**, are the box's to apply, so they are
not in the file.

## The box's trust, its own key

The seat never writes the pairing store or the profiles.

- The seat checks a device's access level in its copy of the box's pairings. A change in the web
  console applies at the seat's next check, and within about three seconds to a running session. A
  lower access level takes effect there, and an unpaired device, an expired pairing or a removed
  profile ends the session.
- A player number picked in the web console for a session on a seat goes to the seat's host, which
  applies it to that session. The box then stores it with the device's pairing, if its own records
  place that device on that seat, so the device's next session starts as the same player.
- The seat creates its own certificate and key, and keeps them in `PUNKTFUNK_CONFIG_DIR`. It never
  uses the box's. While the seat runs, the supervisor records the SHA-256 of its certificate in the
  ledger.
- The box's `Redirect` carries that SHA-256 (field 7), and the list of profiles that a client fetches
  (`enumerate`) names it as `seat.pin`. So a client that trusts the box accepts the seat's
  certificate, and no other. Until the box has the SHA-256, the seat is unavailable.
- Sleep, restart and shut down are refused. The box's own host does those, and it ends the
  sessions on every seat first.

## The box's library, on Windows

A Windows seat runs none of the box's plugins. It lists and launches the box's titles as its own
user, and answers every change to the box's library with 409.

- Titles from sources that belong to one Windows account are left out: Playnite, Game Bar, Amazon,
  itch, Hydra and Heroic.
- It runs the box's emulators from `%ProgramData%\punktfunk\emulators`, with the firmware that the
  box's plugins put there.
- The box's host follows each running seat's event stream, and repeats its `game.*` events among its
  own, with `seat` naming the profile. The box's plugins hear them. The box's hooks don't.
- When a plugin holds a launch until it has finished its own work, a seat's launch waits for the
  box's plugins. The box's host runs them, then releases the launch on the seat. The door does the
  same for made seats on Linux ([Events](/docs/developers/multi-seat-contract/door#events)); a seat
  on a person's own Linux account runs its own plugins and waits for those only.
- When a launch on a seat needs a title that isn't installed, the box's host asks the plugin that lists
  it, and repeats that plugin's progress to the seat's host. The seat's host takes those reports and no
  other write under `library/provider/`. The door does the same on Linux.
- The box host's routes for saves and firmware take `?profile=<id>` for a profile with a seat. They
  read and write that seat account's copies, in its Windows profile folder. A seat host answers those
  routes with 409.

## The box's library, on Linux

The box's library is the owner's. A seat other than the owner's row runs none of the box's
plugins, and answers every change to the box's library with 409. It lists only titles that it can
start as its own user, by the title's launch `kind`:

| `kind` | Listed on a seat |
|---|---|
| `steam_appid`, a Steam game | Yes. The seat's own Steam starts it. |
| `steam_appid`, a non-Steam game (a Steam *shortcut*, whose id is longer than 32 bits) | Only one that this seat's Steam has: the supervisor added it, or a plugin on the seat found it ([The owner's non-Steam games](/docs/developers/multi-seat-contract/linux#the-owners-non-steam-games)) |
| `steam_ui`, Steam itself | Yes |
| `emulator` | Yes. It starts when the seat has a copy of the emulator that it can run, and its user can read the game file. |
| Any other | No: another launcher starts it from the owner's home, or it needs the owner's plugins |

Titles from sources that belong to one account are left out, as on Windows.

The owner's host installs an emulator for the whole box: one from Flathub through
`install_flatpak`, and one from an archive through `install_emulator`. Every seat then runs it, with
its own settings and saves in its home. [Seats on Linux](/docs/linux-seats) says which emulators
stay the owner's. When a seat starts a RetroArch title, it first installs the core that the title
names into its own RetroArch. It takes the firmware from its library copy.

## Its own runner's titles

The *runner* is the process that runs plugins, `punktfunk-scripting`. A seat's account has a runner
of its own, apart from the box's. A title that a plugin there publishes with
`PUT library/provider/{provider}` becomes one of
[the profile's own titles](#a-profiles-own-titles), with an `own:` id.

| Seat | Its own runner |
|---|---|
| A made Linux seat | The seat account's `punktfunk-scripting` user unit, which reads the seat's config directory. The package enables the unit for every account. |
| A person's own Linux account | [Their seat's own runner](/docs/developers/multi-seat-contract/own-account#their-runner) |
| Windows | [The seat's runner](/docs/developers/multi-seat-contract/own-account#a-windows-seats-runner) |

- On the box, a plugin can claim a whole store with `?store=`. The seat host ignores that claim, so
  no title from a seat's plugin hides one of the box's.
- The plugin's reports of running games and downloads refer to these titles. The box learns their
  names, details and pictures as it does for the profile's other own titles.
- On a person's own account, only that person's session and their plugins write these titles. A
  plugin's title that neither of them wrote isn't listed.

## Its own runner's folders

A plugin reaches a folder outside its own only when somebody allows it, which is called a *grant*.
For a plugin installed in the seat's own `plugins/`, the seat host reads the manifest and the grants
from the seat's own config directory, even when the box has a plugin with the same id. For any other
plugin it reads the box's copy.

- On a made seat, the operator and the seat's person both decide which folders its plugins reach. On
  a person's own account, only the person does.
- A folder that the seat's account can't list is refused (`not_readable`).
- A plugin can also ask to install an emulator or a core. On a person's own account, and for a
  Windows seat's person, that is refused (`emulators_own_account_yet`).
- On Windows the seat's account itself checks the folder and sets the permission on it. So a grant
  opens only a folder whose permissions that account may change.

## One profile

The seat serves the profile whose seat it is. A connect that names any other profile, the
owner's included, is refused as an unknown profile. A connect that names no profile plays as this
seat's profile. Only the owner's row also serves the owner and the profiles that share the
owner's desktop.

## A profile's own layer

Each profile except the owner's can have choices of its own on top of the box's library: its
*layer*. A layer is a folder in the library directory, `library-profiles/<profile id>/`, with these
files:

| File | Holds | The box has one too |
|---|---|---|
| `library-hidden.json` | Titles the profile hides | Yes |
| `library-scanners.json` | Sources the profile turns off | Yes |
| `library-overrides.json` | Its overrides per game and per source | Yes |
| `library-picks.json` | Its choices of cover art | Yes |
| `session-settings.json` | Its session settings. Only a profile with a seat of its own has them. | Yes |
| `library-accounts.json` | The [launcher accounts](/docs/developers/writing-plugins/recipes#tell-accounts-apart) the profile plays as. It doesn't add to the box's file, which is the owner's choice. A profile with a seat has none: its seat lists every game installed on the box, and of the owner's Steam shortcuts those the owner's choice shows. | Yes |
| `library-age-limit.json` | The strictest age rating the profile sees, and the titles allowed past it. When the file can't be read, the mildest rating is the limit. | No |
| `own-titles.json` | The names and details of [its own titles](#a-profiles-own-titles) | No |
| `own-metadata.json` | What the box's Art & Metadata sources found for its own titles | No |

- Only a profile id that the host made (12 lowercase hex characters) names a folder.
- Nothing in a layer runs: it holds no custom entry, command, `prep` step or hook.
- The host that writes the library writes the layers. Removing a profile removes its folder.
- A layer never shows more than the box does. A title is hidden, or a source is off, when either the
  box or the profile says so.
- The profile's own override, for a game or for its source, comes before the box's. So does its
  choice of an art picture.

Who applies a layer:

- A seat applies its own profile's layer to its list, launches, art, game overrides and session
  settings. It learns which profile it serves from the box's `profiles.json` in its trust directory.
- The owner's host plays the profiles that share the owner's desktop or take turns on it. It applies
  the layer of the profile that a session is for, at launch and for game overrides.
- On the box, `?as=<profile id>` on the library routes and on `session/settings` reads and writes
  that layer. For a profile with a seat of its own, `?as=` lists what its seat lists.
  `DELETE session/settings?as=` drops the profile's own session settings, so its seat takes the
  Seat defaults again.

## A profile's own titles

A seat can have titles that the box's library doesn't: the profile's *own titles*. The seat host
keeps them in `library.json` in its own config directory, with their launch command and `prep` steps.

- On a seat host the custom-entry routes write that file, with ids of the form `own:<12 hex>`, which
  the box never uses. A write that names any other id answers 409.
- On a person's own account, only
  [the person's own session](/docs/developers/multi-seat-contract/own-account#the-persons-own-session)
  writes one. Any other caller gets 403 `library_own_account_person`, or `library_own_account` when
  the seat host can't offer such a session.
- The seat's list shows them after the box's titles, marked `own`. They start, run their `prep` steps
  and serve their art as the seat's user. The rules for which of the box's titles a seat lists don't
  apply to them.
- The box's games are in the seat's launchers too, so a plugin on the seat finds them again. A title
  that the same plugin published on the box, with the same launch, shows once: as the box's title, so
  a hide there holds. That holds for a Steam shortcut too: when a plugin on the seat found it, the
  seat's Steam has it. A title that its account hides in the launcher isn't listed.

The box keeps a copy of the list so it can show these titles too:

1. `GET library/own` on the seat answers each title's id, name, art, store ids and details
   (platform, publisher, age ratings and the like), and never how it starts. For a plugin's title,
   `start` is a hash of the plugin and the launch, by which the box leaves its own titles' twins
   out. An answer over 2 MiB leaves the descriptions out. The art is an `http(s)` address. For a
   cover on the seat's disk it is the seat's own art route, and the box fetches the picture from the
   seat's host.
2. The box asks for this list when a seat's host comes up, and again on each `library.changed` that
   the seat sends.
3. The host that writes the library stores it: the box's host on Windows, the owner's host behind a
   door. The door hands it over with `PUT library/own?as=<profile id>`.
4. That host keeps the list as `own-titles.json` in the layer of the profile whose seat it is. It
   drops a title with a bad id or name, and a cover or detail that isn't valid. An answer that
   isn't a list, lists more than 500 titles, is larger than 2 MiB or repeats an id leaves the stored
   list as it was.

The box lists these titles, marked `own` and without a launch, when an admin names the profile with
`?as=` and when a device reads its library from the door. The box refuses to start one, with the
sentence it uses for any title that its own desktop can't start.

The box's [Art & Metadata sources](/docs/developers/writing-plugins/recipes#a-source-of-art-and-details)
fill these titles as they fill the box's, so a seat needs no source of its own:

- A plugin on the box reads each profile's own titles in the box's library list, marked `own`. A
  title that the profile hides isn't among them.
- The host that writes the library keeps the result as `own-metadata.json` in that profile's layer.
  On Linux, no other seat gets that file.
- An age limit goes by the rating of an own title that a plugin on the seat found, whether the
  plugin or a source on the box gave the rating. A title without `start` was added by hand, so the
  limit counts it as not rated: the person may have typed its name and its rating.

## A path for an invited device

A friend's device reaches the box through an
[invite](/docs/how-it-works#a-friend-outside-your-network). Both routers then let the box's port
through, and nothing else. A seat host answers on a port of its own. So before the box's host
redirects such a device, it asks the seat host to open a path: the seat host sends packets to the
device (the *punch*), and its router then lets the device's answers in.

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
- The request is `POST /api/v1/invites/path` on the seat host's loopback API. Its body names the
  invite server's address (`server`), the device's address (`device`) and the tag that the device
  expects in each punch (`tag`). The answer's `addr` is the seat host's public address. A host that
  isn't a seat host answers `invite_path_not_seat`.
- The seat host sends `Hello` from the socket it serves QUIC on, and reads its own public address
  from the `Cookie`. It registers nothing at the invite server.
- The seat host answers `invite_path_no_answer` when no `Cookie` comes within 2 seconds, or when it
  already sends punches to eight other devices.
- The box's host asks again every 500 ms, for 8 seconds, or for 15 when this connect started the
  seat. If there is no path by then, it refuses the connect and says that the seat is unavailable. A
  redirect to a closed port would only time out.
- The `Redirect` carries the seat host's public address and port. The client connects to it from the
  socket that it used for the invite, and doesn't use the invite again.
- A seat host makes no invites of its own: making one answers `invite_seats`.

## Clients see only the box [#not-a-host-of-its-own-to-clients]

A seat host never announces itself on the network (mDNS), whatever `PUNKTFUNK_MDNS` says. Its API
answers on loopback only, so its `Welcome` message names management port `0`. A client then keeps
using the box's port, where it gets the library from.

## No status icon [#no-status-tray]

A seat host never starts the status icon, and never restarts one that stopped. A seat is started and
stopped from the web console, through the supervisor.
