---
title: Linux seats
description: The Linux half of the seat contract — the root daemon, a seat's user, the trust and library copies, shared games, and how a seat gets its controllers.
---

Learn how the Linux daemon makes, starts and feeds a seat: its user, its copies of the box's
files, its games and its controllers.

On Linux the supervisor is the root daemon `punktfunk-seats` (`punktfunk-seats.service`), not
part of the box's host. For each seat it starts `punktfunk-seat@<user>.service`, which runs
`/usr/libexec/punktfunk/seat-session` as a system-range user, `pf-seat-<n>`. That user gets a
logind session of its own, a headless compositor (`kwin_wayland`, else gamescope) and a stock
`punktfunk-host serve`.

```mermaid What runs a Linux seat
graph TD
  DOOR[Door] -->|"seats.sock"| SUP[punktfunk-seats daemon]
  SUP -->|starts| UNIT["punktfunk-seat@user.service"]
  UNIT --> RUN[seat-session]
  RUN --> COMP[Headless compositor]
  RUN --> HOST[Seat host]
  HOST -->|"pads.sock"| SUP
```

The daemon's state is `/var/lib/punktfunk-seats`, and only root may change it; the paths on this
page are under it. The box's host directory, `/var/lib/punktfunk`, belongs to the door, and the
daemon reads it to make the trust copies. `punktfunk-seats doctor` checks systemd, logind, the
groups, a GPU render node, a compositor, the tools the daemon runs, the installed unit, the box's
identity and `/dev/cuse`.

## The package

`punktfunk-seats` is a package of its own. The host's rpm, deb and pacman packages depend on it
at their own version, and it installs its units without enabling them. On NixOS,
`services.punktfunk.seats.enable` turns it on. The SteamOS on-device build lays out the same
files under `/opt/punktfunk` and `/etc` (`scripts/steamdeck/door.sh`).

## The CLI

| Command | Does |
|---|---|
| `list`, `create <name>`, `adopt-owner <user>`, `start <id>`, `stop <id>`, `delete <id>`, `doctor`, `seating`, `pads`, `lend <seat id> <key>`, `take-back <key>` | Sends the matching [socket request](/docs/developers/multi-seat-contract/supervisor#commands). |
| `release-owner` | Deletes the owner's row. |
| `stop-all` | Stops every live seat. |
| `door on <user>`, `door off <user>`, `door ports` | The [door switch](/docs/developers/multi-seat-contract/door#switching) itself, for root, which `door-helper` execs. They send no request and need no running supervisor. |

## Box-wide Flatpaks

`install_flatpak {id}` adds Flathub to the system installation when the box lacks it, and
installs the app there for every account. Each user keeps its own data in `~/.var/app/<id>`.
`remove_flatpak {id, purge}` uninstalls it; `purge` deletes root's data of the app, never a
seat's. Both answer `flatpak {id, version}`.

- Both name an app. An id that names a runtime is never installed or removed through them.
- An id is reverse-DNS: letters, digits, `.`, `_` and `-`, at least one dot, at most 255 bytes,
  and no leading `-`. Any other id is refused before `flatpak` runs.
- One change runs at a time. A second one meanwhile answers `conflict`.

## Box-wide emulators

`install_emulator {id}` installs a catalog emulator's archive build (an AppImage or an archive
from its GitHub releases) under `emulators/` in the state directory, or updates it when it is
already there. `remove_emulator {id}` removes it. Both answer `emulator {id, row}`, where `row` is
hermir's record of the copy as JSON; a removal has none.

The system user `punktfunk-emulators` owns that folder, mode `0755`, and runs each change. The
daemon creates the user at the first install, and runs `punktfunk-seats install-emulator <id>` as
that user through `setpriv`. The verb refuses to run as root.

- No download runs as root, and neither does an AppImage that unpacks itself. Neither the owner
  nor a seat can change what another account runs.
- hermir installs a download only after checking it against the sha256 that GitHub publishes.
- Whatever modes a release was packed with, each file of a copy ends up readable by every
  account, writable by `punktfunk-emulators` alone, and never setuid.
- Each account finds the copies there (hermir's `machine_prefix`) and keeps its config and saves
  in its own home.
- A change waits while a process runs a program from the copy's folder, and answers
  `emulator_running`.
- An id is `[a-z0-9-]`, 1 to 64 bytes, with no leading `-`.
- One change runs at a time. A second one meanwhile answers `conflict`.

## The user

A made seat's account has the comment `punktfunk-seat=<id>`. The daemon changes or deletes only an
account whose comment matches exactly.

- The name is `pf-seat-1` to `pf-seat-8`. A create for any other name is refused.
- The home is `seats/<id>/home`, mode `0700`.
- It joins `render`, and `punktfunk-games`, the shared games folder's group, which the owner
  joins too.
- It never joins `punktfunk`, which may power the box off, nor `input`, which reads every input
  device on the box.

## The environment

The [variables](/docs/developers/multi-seat-contract/supervisor#the-environment-a-seat-host-is-started-with)
go into `/run/punktfunk/seats/<user>.env` (root, `0600`), which systemd reads as root. The seat's
`mgmt-token` belongs to the `punktfunk` user, or to root when that user doesn't exist. Every seat
user shares `punktfunk-games`, so no secret relies on group read access.

## The trust copy

The seat reads `trust/<id>/`, not the box's directory. The copy holds:

- `punktfunk1-paired.json`, `profiles.json`, `seat-defaults.json` and `profiles/`;
- `display-settings.json`, the owner's, taken from the library copy;
- the seat's [profile locks](/docs/developers/multi-seat-contract/profile-locks), when the box has
  any.

The files are `root:<seat user>`, `0640`. While the seat runs, the daemon recopies a file within
2 seconds of a change. The box's key never crosses into the copy. A seat other than the owner's
row also finds the box's library there, as its `PUNKTFUNK_LIBRARY_DIR`.

## The box's library

The owner's host writes the library, and its plugins scan the owner's home. Within 2 seconds of a
change, the daemon copies these from the owner's `~/.config/punktfunk` to `library/`
(`root:punktfunk-door`, `0640`), and from there into each seat's trust copy:

| What | Notes |
|---|---|
| `library.json`, `library-hidden.json`, `library-metadata.json`, `library-overrides.json`, `library-picks.json`, `library-scanners.json` | The library files. |
| `library-metadata/` | At most 4096 entries, folders included, and 8 GiB. |
| `library-profiles/<profile id>/` | Each profile's layer: `library-age-limit.json`, `library-hidden.json`, `library-overrides.json`, `library-picks.json`, `library-scanners.json`, `own-titles.json` and `session-settings.json`. `library/` holds every profile's folder. A seat's trust copy holds only the folder of the profile whose `os_account` names that seat in the box's `profiles.json`, and loses a folder that stops being its own. |
| `plugin-run/plugin-grants.json` | Nothing else of `plugin-run` is read: the plugins' tokens live there. |
| `plugin-state/<provider>/firmware/<platform>/<file>` | The firmware that plugins staged, at exactly that depth, up to 1 GiB a file. One provider's firmware copies at most 4096 entries and 8 GiB. Nothing else of `plugin-state` is read: the plugins' sign-ins live there. |

- A link, a file with a second hard link, and a file over its cap are not copied. An entry past a
  folder's cap is not copied.
- One copy pass rewrites about 512 MiB of changed files, counting every provider's firmware
  together. A changed file past that keeps its last copy until a later pass.
- Play stats stay with each host.
- A config folder the daemon can't open, such as a home that isn't mounted yet, leaves the copy as
  it was.
- Deleting the owner's row deletes `library/`.

`sync_library` makes the copy at once, and answers `synced` with whether anything changed. The
supervisor also accepts both under their first names, `level_library` and `leveled`. It waits 1.5
seconds for a change that holds the copies, such as a seat's removal, then answers the error
`busy`.

## Games

`games/steamapps/` is one library that every seat writes (group `punktfunk-games`, setgid, with a
default ACL). Each seat's own `compatdata`, `shadercache` and `downloading` under `seats/<id>/` are
bind-mounted over the shared ones, so Wine prefixes never cross between seats.

A seat sees the folder at `/run/media/punktfunk/games`, as **Shared games** in Steam, in these
cases only:

- `library_writable` is off, or the seat is shown none of the owner's libraries
- the folder holds a game, or a file that isn't Steam's own

A seat other than the owner's row sees an empty `/run/media`. Steam in Game Mode adopts every
mounted drive that has a `steamapps` folder as a library, and a mounted drive belongs to the
owner alone.

## The owner's libraries

At each start the daemon shows every library the owner's Steam lists
(`config/libraryfolders.vdf`) at `seats/<id>/libraries/<key>`, where `<key>` is a hash of its
path.

- Its `steamapps` is the owner's own, through an idmapped mount. The seat's Steam plays, updates
  and runs Proton from it as the seat user, and every file stays the owner's on disk.
- The daemon reads that list alone, not the copy Steam keeps in `steamapps`, where seats write.
- A `steamapps` may be a link to another drive when the owner or root made it, outside any folder
  seats write.
- A drive that is mounted inside `steamapps` isn't part of what a seat sees.
- The seat's own `compatdata` and `shadercache` cover the owner's.
- A library is skipped, with a line in the daemon's log, when it is gone, when its `steamapps`
  isn't the owner's, or when its filesystem takes no idmapped mount (anything but btrfs, ext4,
  xfs, f2fs and ZFS from OpenZFS 2.2).
- With `library_writable` off (`PUNKTFUNK_SEAT_LIBRARY_WRITABLE`), the mount is read-only. What a
  launch must write (`common/SteamLinuxRuntime_*/var`, `common/SteamLinuxRuntime_*/*/files/.ref`,
  `common/Proton*/dist.lock`) gets a private copy under `seats/<id>/private/<key>`.
- The library in the owner's Steam folder is labelled **Host library** in the seat's Steam, in the
  box's language. Steam names the others after their drives. A label the player set stays.
- The owner's Steam settings are never changed.

What a seat writes there is the owner's on disk, so a seat's user is kept from it by any other
way: a file could otherwise run as the owner.

```text
<library>/                   its ACL denies each made seat's user
  steamapps/                 a seat writes here through its mount alone
  .punktfunk-seats/<id>/     each seat's own folder; .punktfunk-seats is 0700
  anything else              a seat sees it at the same path, through a view
```

- This goes for every library the owner's Steam lists on a filesystem that takes an idmapped
  mount, a skipped library too. The daemon does it at its own start for the seats that are down,
  and at each seat's start.
- The view is made at the seat's start. A file or folder that appears there later is in the next
  start's view.
- The folder of the owner's own Steam has no view.
- A ZFS dataset keeps no ACL until `acltype=posix` is set. The daemon logs that its library
  folder isn't closed, and only the seat's unit hides `steamapps` there.
- Deleting a seat takes its entry out of the ACLs.

## Granted roots

At each start, every root that the owner granted a plugin, as the library copy's
`plugin-grants.json` lists it, appears to the seat read-only at its own path, so a ROM the
library names opens on the seat.

- On btrfs, ext4, xfs, f2fs and ZFS the mount is idmapped, so the seat reads the owner's files as
  the owner. Elsewhere it is a plain read-only bind.
- A root in the owner's home is reached through an empty folder laid over that home.
- A root granted later reaches the seat at its next start.

The mount rules, and the roots and libraries each rule skips, are in
`crates/host/pf-seats/src/linux/libraries.rs`.

## The owner's non-Steam games

At each start, the owner's Steam shortcuts that the box's catalog lists reach the seat's own
Steam. The seat never writes to the owner's files: it sees each game through an overlay, with
the seat's changes in a layer of its own.

```text
/run/media/punktfunk/shortcuts/<key>     what the seat's Steam runs
  seats/<id>/overlays/<key>/upper        the seat's changes
  seats/<id>/overlays/<key>/mask         a prefix only: what stands in for the owner's profile
  seats/<id>/overlays/<key>/hide         a prefix only: ends the owner's `users`
  seats/<id>/overlays/<key>/unfolded     a case-folded folder only: its copy, while the seat runs
  the owner's folder, idmapped           read-only
```

- The shortcut's program, start folder and launch options are moved to the view. The launch
  options lose `STEAM_COMPAT_DATA_PATH`, which names a prefix of the owner's.
- The Proton prefix the owner's Steam runs a game in is a view of its own: that prefix's whole
  `compatdata` folder, masked. The seat's `steamapps/compatdata/<appid>` is a link to the view.
  A folder the seat already had at that name is renamed `<appid>.earlier`. The prefix is the one
  the launch options name, else `compatdata/<appid>` in a Steam library, which may be a link.
- A game's folder in the prefix it runs in is part of that view. A folder elsewhere, in another
  prefix, or in the prefix's `users` folder has a view of its own.
- A prefix that holds a signed-in Windows Steam, or that Steam hasn't made yet, has no view: the
  seat's Steam makes a prefix of its own.
- A start folder that holds more than one game, such as `drive_c` itself: the view holds the whole
  prefix, masked, since the folder alone would show the owner's profile.
- The mask replaces three things in the prefix, so the seat starts with no sign-ins or saves of
  the owner's:
  - `pfx/drive_c/users` is empty. A whiteout in `hide` ends the owner's there, since the
    supervisor has no right to mark the folder opaque.
  - `pfx/user.reg` holds the owner's keys under `Software\Wine` and nothing else. Those are
    Wine's settings, such as the DLL overrides Protontricks sets.
  - `pfx/.update-timestamp` is hidden, so Wine updates the prefix at the seat's first start. The
    update fills the seat's registry and its `users` folder.
- `pfx/user.reg` and `pfx/creation_sync_guard` always exist in the view, so Proton never fills
  the prefix from its default one. That copy stops at the first of the prefix's links into the
  owner's Proton folder, which the seat can't reach. Proton points those links at the seat's
  Proton instead, into the seat's layer.
- SteamOS keeps `/home` on an ext4 that can fold the case of names, and Proton turns that on for
  the `drive_c` it makes there. An overlay over such a folder mounts, then fails every file in it.
  So the overlay goes over a copy with plain folders and a hard link to each file, which takes no
  space. It needs the owner's folder and the seats' state on one drive. Otherwise a game's folder
  is read-only on the seat, and a prefix isn't mounted.
- A mask with a whiteout at `pfx/user.reg` was made by an earlier version, and no Proton could
  start under it. It is replaced at the next start. A seat's layer without Proton's `version`
  file then loses its `pfx/user.reg` and `tracked_files`, which a failed start left.
- A shortcut's Proton tool is the owner's: the shortcut's own row in `CompatToolMapping`, else,
  for a Windows program, a copy of the owner's row `0`. A custom tool arrives as a view, linked
  into the seat's `compatibilitytools.d`.

- A shortcut whose folder or prefix could not be staged brings no tile and no link. The
  supervisor's log says why.

The rules for which shortcuts reach a seat are in `crates/host/pf-seats/src/linux/shortcuts.rs`.

## Save exchange

Each seat has `seats/<id>/saves/out` and `saves/in`. Both belong to the seat user, mode `0770`,
with an ACL entry and a default ACL entry for the box owner's uid, so no other seat reaches them.
The daemon makes them at each start, sets the owner's entries for the owner's row it knows then,
and keeps their contents until the seat is deleted.

1. At a launch of an `emulator` title, before its hold, the seat host exports every save unit of
   that emulator and platform into `out/`, and lists them, with the platform's firmware, in
   `out/units.json`.
2. Once the hold is released, it puts back each `in/<name>` that sits beside an
   `in/<name>.import.json` for that title, then empties `in/`.
3. When the game exits, it exports what changed.

The owner's host answers the save routes' `?profile=` from there: it lists `units.json`, copies a
unit's file from `out/` into the plugin's folder, and leaves an import in `in/`. It reads only
plain files that the seat user owns, and never writes through a link. A seat's ROM roots are
read-only, so nothing saves beside a game there.

## Stopping

The daemon stops a seat by ending the seat's user (`loginctl terminate-user`). If the user is
still running after 10 seconds, the stop fails with `user_busy`. The stop also takes back every
pad relay and USB/IP socket the daemon handed the seat. A stop of the owner's row ends neither,
because that account is a person's.

## Pads

A seat user can't open `/dev/uinput` or `/dev/uhid`: they belong to the console user. A seat host
that can't write the device node asks the daemon's pad broker, `/run/punktfunk/pads.sock`, for a
pad by kind (`pf_inject::pad_broker::Request`).

- The daemon builds the pad from its own tables, keeps the kernel fd, and hands the seat one end
  of a relay socket.
- A uinput pad's relay carries the seat's `input_event` frames down and rumble back.
- A uhid pad's relay carries the `uhid_event`s the seat would write and read, except `CREATE2`
  and `DESTROY`, which stay the daemon's.
- The pad lives until the seat hangs up.
- The socket admits only a running seat's user (the owner's row included), and up to eight pads
  per seat.

A box without the daemon gives a seat no pad.

## Who owns a pad's device nodes

The daemon stamps each pad's `phys` with `punktfunk-seat:…` and records the device in
`/run/punktfunk/pads/vouched`, which only root may read. `65-punktfunk-seats.rules` runs
`punktfunk-seats node-owner` on every stamped `input` and `hidraw` node:

- a recorded device's node becomes that seat user's, `0600`, on a logind seat of its own, so
  neither the box's own Steam nor another seat sees it;
- any other stamped node is root's.

While the daemon runs, every other hidraw node keeps its group and seat0's ACL, but loses `other`
access.

An input node that udev classes as a keyboard or a mouse, and not as a joystick, is root's alone,
whichever seat device it belongs to. An emulated Steam Deck carries a keyboard and a mouse beside
its controller, and whoever can write such a node types into the kernel's own keyboard and pointer
handlers, which serve the box's console.

## Lent controllers

The operator can lend a controller plugged into the box to a seat. The seat's ledger row keeps
the lend, up to four controllers, and each key sits on one row only.

- While a lend exists, the daemon records it under `/run/punktfunk/pads/lent/`, root's alone,
  one file per controller: the seat's user, or a mark for parked.
- A record goes live before the seat's unit starts, and parks when the seat stops or fails.
  Deleting the row gives the controller back to the desk.
- The key is the controller's vendor, product and serial, found in any port, or its vendor,
  product and USB port when it has no serial. A record also holds the port the lend found the
  controller in: while a second device with the same key is plugged in, only the one in that port
  is the lent one.

While that directory exists, `65-punktfunk-seats.rules` runs `punktfunk-seats node-owner` on
every node of a real USB device.

- A lent controller's nodes become the seat user's as udev creates them, `0600`, without
  `uaccess`, on a logind seat name of its own; while parked they are root's alone.
- Its keyboard and mouse nodes are always root's alone, so a Steam Controller's desktop mode
  reaches nobody. So is the device's own node under `/dev/bus/usb`, through which raw USB could
  take a keyboard interface from the kernel.

On every change of hands, the daemon unbinds the USB device from its driver and binds it back.
Its interfaces go away and every open handle ends, a raw USB handle too. Between the two steps
the daemon sends the device a `change` event: the device itself stays, so only that event runs
the rules on its own node, and each new node takes its seat from the device.

A controller lent to the owner's row also opens for the owner's session at the desk, which is the
same uid. The seat host never serves a lent controller as a pad, so it is in no session's pad
list and its input doesn't count as presence.

## Lending

The daemon reads the hardware itself. It lends only a device on a real USB bus that is not a hub,
whose every interface is HID, audio, CDC-ACM, CDC data or vendor, and that is a game controller
by udev's joystick class or a known receiver. What the door says about a device counts for
nothing.

- `lend {id, key}` and `take_back {key}` change hands. `pads` lists the controllers plugged in
  and every lent one. Each answers `pads`.
- The management API's admin lane, box scope, serves `GET /api/v1/profiles/pads` and
  `PUT /api/v1/profiles/pads/{key}` with `{"profile": "<id>"}` or `{"profile": null}`.
- The `PUT` answers 409 for a profile with no seat, a fifth controller, or a controller that
  isn't plugged in or isn't a game controller. Taking back an unplugged one works.
- Where the host can't lend, `GET` answers `supported: false`.

## `/dev/uinput`

Before a seat's unit starts, the daemon serves it a CUSE device,
`/dev/punktfunk/uinput-<user>` (the user's, `0600`), and the unit binds it over `/dev/uinput` for
the seat's Steam Input. Each open is one real uinput device that the daemon makes, up to 16 per
seat.

Only gamepad capabilities pass: `EV_SYN`; `EV_KEY` for joystick and gamepad buttons,
`BTN_DPAD_*` and `BTN_TRIGGER_HAPPY*`; `EV_ABS` without pressure, tilt, tool or multitouch axes;
`EV_MSC`; `EV_FF`; and the accelerometer property. Any other bit is refused with `EPERM`, so a
seat never makes a keyboard or a mouse. This needs `/dev/cuse`, which `doctor` reports.

## USB pads

A seat's USB/IP pad (the virtual Deck, the Steam Controllers, the DualSense, the Switch 2) is
served by the daemon, never by the seat.

1. A seat that can't write vhci's `attach` sends a `Serve` with the pad kind. For a Steam
   Controller it also sends the client pad's identity, whose serial passes as 1–16 letters and
   digits.
2. The daemon starts a pad server, `punktfunk-seats serve-usb`, which answers every descriptor
   and control transfer from `pf-inject`'s tables.
3. The pad server records the vhci port in `/run/punktfunk/pads/vhci/<port>` and writes `attach`.
   A seat gets four ports.
4. The seat gets one end of a relay, and sends only input reports, by interface.

Closing the relay ends the pad server and the device.

## Game Mode

The seat host keeps the seat's mode, `desktop` or `game`, in `seat-session` in its config
directory, and starts in the mode it ran last.

- It owns `com.steampowered.SteamOSManager1` on the seat's session bus and serves
  `SessionManagement1`, which `steamosctl` and Steam call. `steamos-session-select` and
  `steamos-desktop-return`, first on the seat's `PATH`, call it too.
- A switch never reaches the box's login screen.
- On the owner's row, only the headless host runs the seat's mode. The owner's own host at the
  desk leaves Game Mode, its bus name and its gamescope to the box.
- A seat never updates the box. The supervisor binds `/run/punktfunk/seat-no-update` over each of
  `steamos-polkit-helpers/steamos-update`, `steamos-polkit-helpers/jupiter-biosupdate` and
  `jupiter-initial-firmware-update` that the box has.
