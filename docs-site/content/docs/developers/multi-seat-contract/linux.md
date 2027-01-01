---
title: Linux seats
description: The Linux half of the seat contract — the root daemon, a seat's user, the trust and library copies, shared games, and how a seat gets its controllers.
---

Learn how the Linux daemon creates and starts a seat, and how the seat gets its copies of the box's
files, its games and its controllers. Words such as *made seat* and *owner's row* are explained in
the [overview](/docs/developers/multi-seat-contract#the-words).

On Linux the supervisor is the root daemon `punktfunk-seats` (`punktfunk-seats.service`), not
part of the box's host. For each seat it starts `punktfunk-seat@<user>.service`. That unit runs
`/usr/libexec/punktfunk/seat-session` as the seat's user, in a logind session of its own.
`seat-session` starts a headless compositor (KWin, or gamescope where KWin isn't installed or
doesn't start), then a stock `punktfunk-host serve`.

```mermaid What runs a Linux seat
graph TD
  DOOR[Door] -->|"seats.sock"| SUP[punktfunk-seats daemon]
  SUP -->|starts| UNIT["punktfunk-seat@user.service"]
  UNIT --> RUN[seat-session]
  RUN --> COMP[Headless compositor]
  RUN --> HOST[Seat host]
  HOST -->|"pads.sock"| SUP
```

A **made seat** runs as a user that the daemon created. The **owner's row** and a **person's row**
run on an account that a person already had. The daemon gives that account less, because its home,
its games and its processes are the person's:

| | Made seat | Owner's row, person's row |
|---|---|---|
| [Shared games](#games), [the owner's libraries](#the-owners-libraries), [granted roots](#granted-roots) and [non-Steam games](#the-owners-non-steam-games) | Mounted into the seat | Not mounted |
| [The owner's adopted emulators](#the-boxs-library) | Listed for the seat | Not listed |
| [Save exchange](#save-exchange) | Yes | No |
| [`/dev/uinput`](#devuinput) | A stand-in that the daemon serves | The box's own node |
| [A stop](#stopping) | Ends every process of the user | Ends the seat's unit alone |

The daemon's state is `/var/lib/punktfunk-seats`, and only root may change it. Relative paths on
this page are under it. The box's host directory, `/var/lib/punktfunk`, belongs to the door, and
the daemon reads it to make the trust copies. `punktfunk-seats doctor` checks systemd, logind, the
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
| `release-owner` | Deletes the owner's row. The account stays. |
| `stop-all` | Stops every live seat. |
| `door on <user>`, `door off <user>`, `door ports` | Runs the [door switch](/docs/developers/multi-seat-contract/door#switching) itself, as root. The script `door-helper` ends in these commands. They send no request and need no running supervisor. |

## Box-wide Flatpaks

`install_flatpak {id}` adds Flathub to the system installation when the box lacks it, and
installs the app there for every account. Each user keeps its own data in `~/.var/app/<id>`.
`remove_flatpak {id}` uninstalls it, and answers the same when the app is already gone. Every user
keeps their data of it. Both answer `flatpak {id, version}`.

Each change runs in a unit of its own, through `systemd-run`: Flatpak starts `bwrap`, which as root
needs `CAP_SYS_ADMIN`, and the daemon's unit has no such capability.

- Both name an app. An id that names a runtime is never installed or removed through them.
- An id is reverse-DNS: letters, digits, `.`, `_` and `-`, at least one dot, at most 255 bytes,
  and no leading `-`. Any other id is refused before `flatpak` runs.
- One change runs at a time. A second one meanwhile answers `conflict`.

## Box-wide emulators

hermir is the library that installs and sets up emulators for Punktfunk, from a catalog of its own.
`install_emulator {id, reinstall?}` has it install an emulator of that catalog under `emulators/`,
or update the copy that is there. With `reinstall` it downloads and places the copy again. The build
is an AppImage or an archive from the emulator's GitHub releases. `remove_emulator {id}` removes the
copy. Both answer `emulator {id, row}`, where `row` is hermir's record of the copy as JSON. A
removal's answer has no `row`.

The system user `punktfunk-emulators` owns that folder, mode `0755`, and runs each change. The
daemon creates the user at the first install, and runs `punktfunk-seats install-emulator <id>` as
that user through `setpriv`. The command refuses to run as root.

- No download runs as root, and neither does an AppImage that unpacks itself. Neither the owner
  nor a seat can change what another account runs.
- hermir installs a download only after checking it against the sha256 that GitHub publishes.
- Whatever modes a release was packed with, each file of a copy ends up readable by every
  account, writable by `punktfunk-emulators` alone, and never setuid.
- Each account finds the copies there (hermir's `machine_prefix`) and keeps its config and saves
  in its own home.
- A change is refused with `emulator_running` while a process runs a program from the copy's
  folder.
- An id is `[a-z0-9-]`, 1 to 64 bytes, with no leading `-`.
- One change runs at a time. A second one meanwhile answers `conflict`.

## The user

A made seat's account has the comment `punktfunk-seat=<id>`. The daemon changes or deletes only an
account whose comment matches exactly.

- The name is `pf-seat-1` to `pf-seat-8`. A create for any other name is refused.
- The home is `seats/<id>/home`, mode `0700`.
- The user joins two groups: `render`, and `punktfunk-games`, the group of the shared games folder.
  Turning the door on adds the owner to `punktfunk-games` too.
- The user never joins `punktfunk`, which may power the box off, nor `input`, which reads every
  input device on the box.

## The environment

The [variables](/docs/developers/multi-seat-contract/supervisor#the-environment-a-seat-host-is-started-with)
go into `/run/punktfunk/seats/<user>.env` (root, `0600`), which systemd reads as root. The seat's
`mgmt-token` belongs to the `punktfunk` user, or to root when that user doesn't exist. Every seat
user shares `punktfunk-games`, so no secret relies on group read access. A person's seat that streams
[their login at the desk](/docs/developers/multi-seat-contract/own-account#the-monitor-wins) has a
second file, `/run/punktfunk/seats/<seat id>.env`, which belongs to that person (`0400`).

## The trust copy

The seat reads `trust/<id>/`, not the box's directory. The copy holds:

- `punktfunk1-paired.json`, `profiles.json`, `seat-defaults.json` and `profiles/`;
- `display-settings.json` and `gpu-settings.json`, the owner's, taken from the library copy;
- the seat's [profile locks](/docs/developers/multi-seat-contract/profile-locks), when the box has
  any.

While the seat runs, the daemon recopies a file within 2 seconds of a change. The box's private key
is never part of the copy. A seat other than the owner's row also finds the box's library there, as
its `PUNKTFUNK_LIBRARY_DIR`.

`root` owns every file of the copy, so the seat's account can read it and can't change it. What lets
the account read depends on the seat:

- **Made seat:** the files are `0640` and belong to the seat user's own group.
- **Owner's row, person's row:** each file has an ACL entry for the account, since other people may
  share the account's group. On a filesystem without ACLs the account owns the files instead,
  `0600`.

## The box's library

The owner's host writes the library, and its plugins scan the owner's home. Within 2 seconds of a
change, the daemon copies these from the owner's `~/.config/punktfunk` to `library/`
(`root:punktfunk-door`, `0640`), and from there into each seat's trust copy:

| What | Notes |
|---|---|
| `library.json`, `library-accounts.json`, `library-hidden.json`, `library-metadata.json`, `library-overrides.json`, `library-picks.json`, `library-scanners.json` | The library files. |
| `library-steam-entries.json` | The entries that the Decky plugin made in the owner's Steam. The library and every seat leave them out. |
| `library-metadata/` | At most 4096 entries, folders included, and 8 GiB. |
| `library-profiles/<profile id>/` | Each profile's layer: `library-accounts.json`, `library-age-limit.json`, `library-hidden.json`, `library-overrides.json`, `library-picks.json`, `library-scanners.json`, `own-metadata.json`, `own-titles.json` and `session-settings.json`. |
| `plugin-run/plugin-grants.json` | The folders that the owner lets each plugin read. Nothing else of `plugin-run` is read: the plugins' tokens live there. |
| `plugin-state/<provider>/firmware/<platform>/<file>` | The firmware that plugins staged, at exactly that depth, up to 1 GiB a file. One provider's firmware copies at most 4096 entries and 8 GiB. Nothing else of `plugin-state` is read: the plugins' sign-ins live there. |
| `display-settings.json` | The owner's display settings. |
| `gpu-settings.json` | The graphics card that the owner picked. |

`library/` holds every profile's folder. A seat's trust copy holds only the folder of its own
profile: the one whose `os_account` names that seat in the box's `profiles.json`. When the folder
stops being that seat's, the copy loses it.

- A link, a file with a second hard link, and a file over its cap are not copied. An entry past a
  folder's cap is not copied.
- One copy pass rewrites about 512 MiB of changed files, counting every provider's firmware
  together. A changed file past that keeps its last copy until a later pass.
- A config folder the daemon can't open, such as a home that isn't mounted yet, leaves the copy as
  it was.
- Deleting the owner's row deletes `library/`.

**The owner's adopted emulators** are the ones that the owner had installed and told Punktfunk to
use. The daemon reads their list, `~/.local/share/punktfunk/emulators/adopted.json` in the owner's
home, and writes the ones a made seat may run to `library/emulator-adoptions.json`. Each made seat
gets that file in its trust copy, and runs the emulator with its own config and saves.

- An emulator goes on the list when every account may run it, and only the owner or root can
  change what runs. One inside the owner's home, or on a FUSE filesystem, never does.
- One that stays off the list is an `adopted_emulator` warning in `punktfunk-seats doctor`, which
  says why.

`sync_library` makes the copy at once, and answers `synced` with whether anything changed. The
supervisor also accepts both under their first names, `level_library` and `leveled`. It waits 1.5
seconds for a change that holds the copies, such as a seat's removal, then answers the error
`busy`.

### Play stats

Each host counts what it plays in `library-stats.json` in its own config directory, and writes no
other host's. A device reads its library from the door, which plays nothing. So the daemon copies
every host's file to where the door reads it, within 2 seconds of a change:

| Copy in `library/` | From |
|---|---|
| `library-stats.json` | The owner's `~/.config/punktfunk` |
| `seat-stats/<seat id>/library-stats.json` | The seat's `PUNKTFUNK_CONFIG_DIR`, whether the seat runs or not |

- Only the door gets these copies. No trust copy holds them.
- The seat's account can write its file, so the daemon treats it as untrusted. A link, a file with a
  second hard link and a file over 8 MiB are not copied. The seat's last good copy stays, and the
  other seats' files are still copied.
- For each title, the door adds the numbers of all files. A seat's file counts for a profile only
  when that profile plays on that seat. A file that doesn't parse adds nothing.
- Removing a seat removes its copy.

### First-seen times

Clients sort **Recently added** by the time a host first listed each title. Each host keeps those
times in `title-first-seen.json` in its own config directory, where `0` stands for a title that was
there before the file.

On a box with a door, the door lists the library and the owner's host holds the times from before
the door. So the daemon copies the owner's file to `library/title-first-seen.json`, with the checks
and the cap of the owner's play stats. Only the door gets the copy.

- The door takes the copy's times into its own file and never writes the copy. When both have a time
  for a title, the earlier one counts, and any time counts over `0`.
- A title in neither file gets the time that the door first lists it. A title that only a seat has is
  one of those.
- A copy that is missing or doesn't parse changes no time and holds no title back.

On Windows the console host lists the library before and after seats are turned on, so nothing is
copied.

## Games

This section and the next three are about made seats. The owner's row and a person's row use the
libraries of their own Steam.

`games/steamapps/` is one Steam library that every made seat writes: it belongs to the group
`punktfunk-games`, setgid, with a default ACL. Each seat has its own `compatdata`, `shadercache`
and `downloading` under `seats/<id>/`. They are bind-mounted over the shared ones, so a Wine prefix
is never shared between seats.

A seat sees the folder at `/run/media/punktfunk/games`, as **Shared games** in Steam, in these
cases only:

- `library_writable` is off, or the seat is shown none of the owner's libraries
- the folder holds a game, or a file that isn't Steam's own

A made seat doesn't see the drives in the box's `/run/media`: the seat gets a `/run/media` of its
own, with nothing in it but the `punktfunk` folder. Steam in Game Mode adopts every mounted drive
that has a `steamapps` folder as a library, and a mounted drive belongs to the owner alone.

## The owner's libraries

At each start the daemon shows a made seat every library that the owner's Steam lists in
`config/libraryfolders.vdf`. The seat sees each one at `/run/media/punktfunk/<key>`, where `<key>`
is a hash of the path of the library's `steamapps`.

`steamapps` is the owner's own folder, shown through an *idmapped mount*. Such a mount swaps two
user ids: a file that is the owner's on disk appears as the seat user's, and a file that the seat
writes is the owner's on disk. So the seat's Steam plays, updates and runs Proton from the library
without a copy of it.

- **What stays the seat's own:** `compatdata` and `shadercache`, from `seats/<id>/private/<key>`,
  are mounted over the owner's.
- **The folder around `steamapps`** is the seat's own too. It is
  `<library>/.punktfunk-seats/<id>` on the library's drive, so Steam reads that drive's free space.
  Where the owner can't write beside `steamapps`, it is `seats/<id>/libraries/<key>`.
- **The list:** the daemon reads that one list, never the copy that Steam keeps in `steamapps`,
  because seats can write there.
- **Links and drives:** a `steamapps` may be a link to another drive when the owner or root made
  it, outside any folder that seats write. A drive that is mounted inside `steamapps` isn't part of
  what a seat sees.
- **The name:** the library in the owner's Steam folder is labeled **Host library** in the seat's
  Steam, in the box's language. Steam names the others after their drives. A label that the player
  set stays.
- The owner's Steam settings are never changed.

A library is skipped, with a line in the daemon's log, in these cases:

- it is gone, or its `steamapps` isn't the owner's
- its filesystem takes no idmapped mount: anything but btrfs, ext4, xfs, f2fs, and ZFS from
  OpenZFS 2.2
- its path has a character that a systemd unit file can't carry

With `library_writable` off (`PUNKTFUNK_SEAT_LIBRARY_WRITABLE`), the mount is read-only. The seat
then has its own `downloading` and `temp` as well, and its own copy of the few files that a launch
must write: `common/SteamLinuxRuntime_*/var`, `files/.ref` in each
`common/SteamLinuxRuntime_*/*_platform_*`, and `common/Proton*/dist.lock`.

### Every other way into a library is closed

A file that a seat writes in `steamapps` is the owner's on disk. The seat could mark such a program
set-user-ID, so that it runs as the owner. The seat's own mount is `nosuid`, which ignores that
mark, but the drive's usual path doesn't ignore it. So a seat's user must never reach the file by
that path:

```text
<library>/                   its ACL denies each made seat's user
  steamapps/                 a seat reaches this only through its own mount
  .punktfunk-seats/<id>/     each seat's own folder; .punktfunk-seats is 0700
  anything else              a seat sees it at the same path, through a mount of its own
```

- This holds for every library the owner's Steam lists on a filesystem that takes an idmapped
  mount, skipped ones too. The daemon sets it at each seat's start, and at its own start for the
  seats that are down.
- The mounts of *anything else* are made at the seat's start. A file or folder that appears there
  later reaches the seat at its next start.
- There are no such mounts where the seat can't see the library's path anyway, as in `/run/media`,
  and none for the folder of the owner's own Steam, which holds the owner's sign-in.
- A ZFS dataset keeps no ACL until `acltype=posix` is set. The daemon logs that its library
  folder isn't closed, and only the seat's unit hides `steamapps` there.
- Deleting a seat takes its entry out of the ACLs.

## Granted roots

A *root* is a folder that the owner lets a plugin read, such as a ROM folder. At each start, every
root in the library copy's `plugin-grants.json` appears to a made seat, read-only and at its own
path. So a ROM that the library names opens on the seat.

- On btrfs, ext4, xfs, f2fs and ZFS the mount is idmapped, so the seat reads the owner's files as
  the owner. Elsewhere it is a plain read-only bind mount.
- When a root lies in the owner's home, the seat sees an empty folder in place of that home, with
  only the root inside it.
- A root granted later reaches the seat at its next start.

The mount rules, and the roots and libraries each rule skips, are in
`crates/host/pf-seats/src/linux/libraries.rs`.

## The owner's non-Steam games

A *shortcut* is a game that the owner added to Steam by hand. At each start, the owner's shortcuts
that the box's catalog lists reach the made seat's own Steam. The seat never writes to the owner's
files. It sees each game's folder through an *overlay*, which shows two folders as one: the owner's
files below, read-only, and the seat's changes above. On this page that merged folder is called a
*view*.

```text
/run/media/punktfunk/shortcuts/<key>     the view: what the seat's Steam runs
  seats/<id>/overlays/<key>/upper        the seat's changes
  seats/<id>/overlays/<key>/mask         a prefix only: replaces the owner's profile
  seats/<id>/overlays/<key>/hide         a prefix only: hides the owner's `users` folder
  seats/<id>/overlays/<key>/unfolded     a case-folded folder only: its copy, while the seat runs
  the owner's folder, idmapped           read-only
```

The shortcut's program, start folder and launch options are rewritten to name the view. The launch
options lose `STEAM_COMPAT_DATA_PATH`, which names a prefix of the owner's. A shortcut whose folder
or prefix couldn't be mounted brings no tile and no link, and the supervisor's log says why.

### The Proton prefix

A Windows game runs in a Proton *prefix*: a folder with a Windows drive and registry of its own.
The owner's prefix is the one that the launch options name, else `compatdata/<appid>` in a Steam
library, which may be a link. The seat gets a view of that whole folder with the owner's profile
taken out, and its `steamapps/compatdata/<appid>` is a link to the view. A folder that the seat
already had at that name is renamed `<appid>.earlier`.

| Where the game's folder is | What the seat sees |
|---|---|
| In the prefix the game runs in | The folder is part of the prefix's view. |
| Elsewhere, in another prefix, or in the prefix's `users` folder | The folder has a view of its own. |
| It holds more than one game, such as `drive_c` itself | The view is the whole prefix without the owner's profile, because the folder alone would show that profile. |

A prefix has no view when a signed-in Windows Steam is in it, or when Steam hasn't made it yet. The
seat's Steam then makes a prefix of its own.

Two layers, `mask` and `hide`, sit between the owner's prefix and the seat's changes. They take out
the owner's sign-ins and saves:

- `pfx/drive_c/users` is empty. A *whiteout*, the marker that tells an overlay a name is deleted,
  hides the owner's folder. The whiteout needs the second layer, `hide`, because the supervisor
  has no right to set the attribute that would do the same in `mask`.
- `pfx/user.reg` holds the owner's keys under `Software\Wine` and nothing else. Those are Wine's
  settings, such as the DLL overrides that Protontricks sets.
- `pfx/.update-timestamp` is hidden, so Wine updates the prefix at the seat's first start. The
  update fills the seat's registry and its `users` folder.

`pfx/user.reg` and `pfx/creation_sync_guard` always exist in the view. If one were missing, Proton
would copy its default prefix over this one. That copy stops at the first link into the owner's
Proton folder, which the seat can't reach. With both files there, Proton points those links at the
seat's own Proton instead, in the seat's layer.

A `mask` whose `pfx/user.reg` is a whiteout is out of date, and no Proton starts under it. The next
start replaces it. If the seat's layer has no `version` file, which Proton writes when a prefix is
complete, that start also removes the layer's `pfx/user.reg` and `tracked_files`.

### Case-folded folders

SteamOS keeps `/home` on an ext4 that can ignore the case of file names, and Proton turns that on
for the `drive_c` it makes there. An overlay over such a folder mounts, then fails every file in it.
So the overlay goes over a copy, `unfolded`: plain folders with a hard link to each file, which take
no space. The copy needs the owner's folder and the seats' state on one drive. Where they aren't, a
game's folder is read-only on the seat, and a prefix isn't mounted.

### The Proton tool

A shortcut runs with the Proton version that the owner picked for it: its own row in Steam's
`CompatToolMapping`. Without one, a Windows program gets a copy of the owner's row `0`, Steam's
default. A Proton that the owner installed by hand arrives as a view at
`/run/media/punktfunk/tools/<key>`, linked into the seat's `compatibilitytools.d`.

The rules for which shortcuts reach a seat are in `crates/host/pf-seats/src/linux/shortcuts.rs`.

## Save exchange

The owner's host can't open a made seat's home, so the two hosts pass emulator saves through a pair
of folders: `seats/<id>/saves/out` and `saves/in`. Both belong to the seat user, mode `0770`, with
an ACL entry and a default ACL entry for the box owner's uid, so no other seat reaches them. The
daemon makes them at each start, sets the entries for the owner that the ledger names then, and
keeps their contents until the seat is deleted.

1. When an `emulator` title launches, the seat host first exports every save of that emulator and
   platform into `out/`. It lists them, with the platform's firmware, in `out/units.json`.
2. The launch then waits for the plugins that
   [hold it](/docs/developers/writing-plugins/recipes#hold-a-launch), such as one that restores a
   save. After that, the seat host puts back each `in/<name>` that has an `in/<name>.import.json`
   for that emulator and platform beside it, and removes the pair. A save with no place yet, such
   as one for a game that never ran on this seat, stays in `in/` for the next launch.
3. When the game exits, the seat host exports what changed, except a save that still waits in `in/`.

The owner's host uses these folders when a save route names a profile (`?profile=`): it lists
`units.json`, copies a save from `out/` into the plugin's folder, and leaves an import in `in/`. It
reads only plain files that the seat user owns, and never writes through a link. A seat's ROM
folders are read-only, so no emulator there keeps a save beside its game.

## Stopping

A stop first stops the seat's unit. What follows depends on whose account it is:

- **Made seat:** the daemon ends the user's session (`loginctl terminate-user`), and kills what is
  left after 3 seconds. If a process of the user still runs after 10 seconds, the stop fails with
  `user_busy`. The daemon also closes every pad relay and USB/IP socket that it handed the seat.
- **Owner's row, person's row:** nothing more happens. The account's other processes are that
  person's. A person's row that streams their login at the desk stops its host there, and the login
  stays.

## Pads

A *pad* here is a virtual game controller: the seat's own copy of a controller that a player holds
at their client. A seat's user can't make one. `/dev/uinput` and `/dev/uhid`, the two device files
that create input devices, open only for whoever is logged in at the desk.

So the daemon makes the pads. A seat host asks its *pad broker*, the socket
`/run/punktfunk/pads.sock`, for a pad of one kind (`pf_inject::pad_broker::Request`).

- The daemon builds the pad from its own tables and keeps the kernel's file descriptor. The seat
  gets one end of a *relay*: a socket that carries the pad's input to the daemon and the game's
  answers back.
- For a uinput pad, the relay carries the seat's `input_event` frames one way and rumble the other.
- For a uhid pad, the relay carries the `uhid_event`s that the seat would write and read, except
  `CREATE2` and `DESTROY`. Only the daemon sends those two.
- The pad lives until the seat closes the relay.
- The broker answers only a running seat's user, the owner's row included, and gives one seat at
  most eight pads.

A box without the daemon gives a seat no pad.

## Who owns a pad's device nodes

Every pad appears in `/dev` as nodes that other programs could open. The daemon makes sure that only
the pad's own seat can:

1. It puts a stamp on each pad it makes: the pad's `phys` attribute starts with `punktfunk-seat:`.
2. It records the device in `/run/punktfunk/pads/vouched`, which only root may read. Any user could
   write a stamp, so the stamp alone proves nothing.
3. The udev rule `65-punktfunk-seats.rules` runs `punktfunk-seats node-owner` on every stamped
   `input` and `hidraw` node.

| Node | Belongs to |
|---|---|
| Stamped, and in the record | The seat's user, `0600`, on a logind seat of its own. Neither the box's own Steam nor another seat sees it. |
| Stamped, and not in the record | Root |
| No stamp: the box's own hidraw and joystick nodes | Whoever had them, but while the daemon runs, other users lose their access. The group and the ACL of the user at the desk stay. |
| Any seat device's keyboard or mouse node | Root |

The last row is about nodes that udev classes as a keyboard or a mouse, and not as a joystick. An
emulated Steam Deck has a keyboard and a mouse beside its controller. Whoever can write such a node
types into the kernel's own keyboard and pointer handlers, which serve the box's console.

## Lent controllers

The operator can lend a controller attached to the box, over USB or Bluetooth, to a seat. The lend
is kept in the seat's ledger row. A row holds up to four controllers, and each controller is on one
row only. While the seat is down the controller is *parked*: nobody can open it.

- **Where a lend is recorded:** the directory `/run/punktfunk/pads/lent/`, root's alone, exists only
  while something is lent. It has one file per controller, which names the seat's user or says that
  the controller is parked.
- **When it changes:** the record names the seat's user before the seat's unit starts, and says
  parked when the seat stops or fails. Deleting the row gives the controller back to the desk.
- **How a USB controller is recognized:** by its vendor, product and serial, in any port. One without a
  serial, or with the same serial as another that is plugged in, is recognized by its vendor,
  product and USB port. A record also holds the port where the controller was at the lend: while two
  devices match the record, only the one in that port is the lent one.
- **How a Bluetooth controller is recognized:** by its vendor, product and Bluetooth address. The same
  controller on a cable is another controller to the daemon.

While that directory exists, `65-punktfunk-seats.rules` runs `punktfunk-seats node-owner` on
every node of a real USB device or of a Bluetooth HID device:

- A lent controller's nodes become the seat user's as udev creates them, `0600`, without
  `uaccess`, on a logind seat name of its own. While the controller is parked they are root's alone.
- Its keyboard and mouse nodes are always root's alone, so a Steam Controller's desktop mode
  reaches nobody.
- A USB device's own node under `/dev/bus/usb` is root's alone too. It speaks raw USB, and through it
  a program could take a keyboard interface from the kernel.
- A Bluetooth device has one hidraw node for everything it reports. When the device has a full
  keyboard, that node is root's alone, and the seat gets the joystick nodes. A Valve controller is
  the exception: its keyboard is its desktop mode, and it reports as a controller only through
  hidraw.
- BlueZ makes most Bluetooth devices through `/dev/uhid`, and the kernel doesn't say which program
  made one. So whoever can open that file can make a device with the address of a lent controller.
  While the controller is connected, such a copy stays the desk's. While it is off, the copy reaches
  the seat as a game controller, never as a keyboard or a mouse.

When a controller changes hands, the daemon also has to end the handles that the last holder still
has open. It unbinds the USB device from its driver and binds it back, which ends every handle, a
raw USB one too. Between the two steps it sends the device a `change` event. The device itself
stays through all of this, so only that event runs the rules on its own node, and each new node
takes its logind seat from the device. For a Bluetooth
controller the daemon does the same with the HID device and its HID driver. The radio link stays up,
so the player notices nothing. A parked controller needs no such cycle when its seat starts,
because only root could open it: the daemon only runs the rules on its nodes again.

A controller lent to the owner's row also opens for the owner's session at the desk, because both
run as one user. The seat host never serves a lent controller as a pad, so it is in no session's
pad list, and using it doesn't count as a device being present.

## Lending

The daemon reads the hardware itself, and nothing that the door says about a device counts. It
lends a device only when all of this is true:

- It is on a real USB bus and is not a hub, or it is a Bluetooth HID device.
- Every USB interface is HID, audio, CDC-ACM, CDC data or vendor-specific.
- It is a game controller: udev classes it as a joystick, or it is a known receiver of the Steam
  Controller.

The socket requests `lend {id, key}` and `take_back {key}` move a controller. `pads` lists every
controller that can be lent and every lent one, connected or not. All three answer `pads`.

The management API has the same for the operator, on the admin lane, for the box only:

- `GET /api/v1/profiles/pads` lists the controllers. Where the host can't lend, it answers
  `supported: false`.
- `PUT /api/v1/profiles/pads/{key}` with `{"profile": "<id>"}` or `{"profile": null}` lends a
  controller or takes it back. It answers 409 for a profile with no seat, a fifth controller, or a
  controller that isn't connected or isn't a game controller. Taking back one that isn't connected
  works.
- `PUT /api/v1/profiles/pads/{key}/label` with `{"label": "<name>"}` names a controller in the web
  console.

## `/dev/uinput`

Steam Input on a seat makes controllers of its own, through `/dev/uinput`. A made seat gets a
stand-in for that file. Before the seat's unit starts, the daemon serves a CUSE device, a device
file that a program answers instead of the kernel: `/dev/punktfunk/uinput-<user>`, the user's,
`0600`. The unit binds it over `/dev/uinput`. For each open of the stand-in the daemon opens the
real `/dev/uinput` once, up to 16 per seat.

Only gamepad capabilities pass: `EV_SYN`; `EV_KEY` for joystick and gamepad buttons,
`BTN_DPAD_*` and `BTN_TRIGGER_HAPPY*`; `EV_ABS` without pressure, tilt, tool or multitouch axes;
`EV_MSC`; `EV_FF`; and the accelerometer property. Any other bit is refused with `EPERM`, so a
seat never makes a keyboard or a mouse. This needs `/dev/cuse`, which `doctor` reports.

## USB pads

Some pads must look like a real USB device to a game: the virtual Deck, the Steam Controllers, the
DualSense and the Switch 2 controllers. The kernel's virtual USB port, vhci, takes such a device
over a socket (USB/IP). The daemon serves the device, never the seat:

1. A seat host that can't write vhci's `attach` file sends the pad broker a `Serve` request with the
   pad's kind. For a Steam Controller it also sends the identity of the player's own controller,
   whose serial may be 1 to 16 letters and digits.
2. The daemon starts a *pad server*, `punktfunk-seats serve-usb`, a process that answers every
   descriptor and control transfer from `pf-inject`'s tables.
3. The daemon records which seat has the vhci port, in `/run/punktfunk/pads/vhci/<port>`, and writes
   `attach`. A seat gets at most four ports.
4. The seat gets one end of a relay, and sends only input reports, by interface.

Closing the relay ends the pad server and the device.

## Game Mode

A seat runs either a desktop or Steam's Game Mode, and a player can switch between them during a
stream. The seat host keeps the mode, `desktop` or `game`, in the file `seat-session` in its config
directory, and starts in the mode it ran last. A seat without KWin is always in Game Mode.

- Steam and `steamosctl` ask for a switch over D-Bus. So the seat host owns
  `com.steampowered.SteamOSManager1` on the seat's session bus and serves `SessionManagement1`.
  `steamos-session-select` and `steamos-desktop-return`, first on the seat's `PATH`, call it too.
- A switch never reaches the box's login screen.
- The owner may run a host at the desk beside the owner's row. Only the row's headless host does
  any of this. The host at the desk leaves Game Mode, its bus name and its gamescope to the box. So
  does a person's host at the desk.
- A seat never updates the box. The supervisor binds `/run/punktfunk/seat-no-update` over each of
  `steamos-polkit-helpers/steamos-update`, `steamos-polkit-helpers/jupiter-biosupdate` and
  `jupiter-initial-firmware-update` that the box has.
