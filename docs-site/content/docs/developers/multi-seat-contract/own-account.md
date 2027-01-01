---
title: A seat on a person's own account
description: A seat that runs as a family member's own login — how the account is adopted, what the person can change and how they prove who they are, and which devices may open the seat.
---

Learn how a seat runs on a family member's own login: how the account is adopted, how the
person reaches their own settings, and which devices may open the seat.

On a Linux box behind the [door](/docs/developers/multi-seat-contract/door), a seat can run on an
account the box already has, such as a family member's. That account's owner is called the *person*
here, and the *operator* is whoever holds the web console's password. The console asks for such a
seat with `seat: true`, `seat_account` (a Linux user name) and `seat_password` on
`POST /api/v1/profiles`.

Three things make such a seat different from one on an account that the supervisor made:

- The supervisor keeps no password. A device opens the seat only with proof that the person is there:
  the account's password, or a key that the device registered earlier
  ([Who opens a person's seat](#who-opens-a-persons-seat)).
- The person, not the operator, decides what runs as them. They do so in
  [a session of their own](#the-persons-own-session) in the web console.
- The seat [changes nothing on the account](#a-guest-on-the-account).

The seat's host is a contract seat's host, not the owner's. Its desktop runs on a D-Bus of its own,
as the owner's row does. Its logind session has the class `user`, so somebody who shuts the machine
down is told that another user is logged in.

The first half of this page is about Linux. Two sections are about Windows:
[A Windows seat's person](#a-windows-seats-person) and
[A Windows seat's runner](#a-windows-seats-runner). How Windows adopts an account is on
[Windows seats](/docs/developers/multi-seat-contract/windows#a-seat-on-an-existing-account).

## Adopting the account

### Command

The box's host sends the supervisor `adopt_user`. It carries `seat`, as `create` does, plus the
account's `password`, and answers `created`. The supervisor reads the account's uid itself.

The supervisor checks the password once with PAM's `login` stack, the same stack that
`punktfunk-seat@.service` runs under. It calls `pam_authenticate`, then `pam_acct_mgmt`, so a locked
or expired account is refused. Nothing keeps the password. The command `credential`, which replaces a
stored password, is refused for such a row.

A refusal's code is one of `credential_wrong`, `credential_must_change`, `account_locked`,
`account_missing`, `account_not_ordinary`, `account_is_owner`, `account_taken`,
`unlock_locked_out` or `pam_unavailable`.

### The check

PAM runs in a child process, `punktfunk-seats pam-check <account>`, with an empty environment and
the password on stdin. So libpam and its modules never load into the daemon.

- A child that hasn't answered in 30 seconds is killed, and the answer is `pam_unavailable`.
- Other commands don't wait for the check.
- The account's uid is read again before the row is written.

### Attempts

- After a failed check, a device waits 2 s × 2^failures, and 15 minutes after the fifth failure.
- In any 15 minutes, only two failed checks for one account reach PAM, counted over all devices. So
  the supervisor never makes a stack that locks after three failures, such as `pam_faillock`, lock
  the account.
- Those 15 minutes double with every ten failed checks since the account's last right password, up to
  24 hours. After a day without a failed check, the count starts again.
- An attempt that these limits refuse answers `unlock_locked_out`, with the wait in its sentence.
- A check that gave no answer (`pam_unavailable`) counts as failed.

### Which accounts

Any ordinary user, by the same rules as for the owner's row:

- The uid is 1000 or higher, outside 60001–65535 and below 2³¹.
- The account is not one that the supervisor made for a seat.
- The name can come from a directory service, such as `user@domain`.

The box's owner is refused, and so is an account that another row has. Both are compared by name and
by uid.

### The row

The row in the ledger has `adopted_uid`, the uid read when the account was adopted, and no `owner`.
When the account's name later resolves to another uid, the supervisor refuses to start the seat or
to read its certificate, and the seat check (`doctor`) reports it. Stopping and deleting still work,
and reach only the row's own unit.

### The account stays as it is [#a-guest-on-the-account]

The supervisor changes nothing on the account. It runs no `useradd`, `usermod` or `userdel`, adds no
group, changes neither the mode nor the owner of the home folder, and writes nothing inside it. What
the person's desktop itself saves is the exception: a stream of
[their login at the desk](#the-monitor-wins) turns the monitors off, and a desktop such as KDE keeps
its screen layout in the home folder.

- The row's files are under `/var/lib/punktfunk-seats` and `/run`. Only root can change its
  environment file.
- The seat host keeps its identity in `seats/<id>/config`, not in `~/.config/punktfunk`. That folder
  belongs to the person, with mode `0700`.
- Stopping the seat ends the row's unit, or the row's host in the person's login at the desk. No other
  process of the person ends, such as that login or an SSH session.
- Deleting the seat removes what the row made. The account and its home stay.

### When the person logs in at the desk [#the-monitor-wins]

A person has one desktop at a time, and the one on the monitor comes first. When their seat runs and
they log in at the desk, the seat ends within 2 seconds. While they have a session on a logind seat,
the seat's own desktop never starts. A device that proved itself gets the login at the desk instead,
as logind describes it:

| The login at the desk | The device gets |
|---|---|
| In the foreground and locked (`LockedHint`) | The login |
| In the foreground and unlocked | The login, when the device would take a seat over from another device under [its rule](/docs/developers/multi-seat-contract/door#a-second-device-on-a-seat): `steal`, or `separate` with `take_over` in its hello. Otherwise `account_at_desk` |
| Behind another user's session | `account_at_desk` |

The same table holds for each device that comes back or joins while the login is streamed. A desktop
that never sets `LockedHint` counts as unlocked. A controller-only session and a speed test follow the
table too, and neither lifts the lock screen. Once a device streams the login, a second device also
meets the rules for [a second device on a seat](/docs/developers/multi-seat-contract/door#a-second-device-on-a-seat).

**The profile list.** While the person has a login at the desk, the seat's `in_use` is
`{"by": "desk", "last_used_s": null, "may_take": …}`. `may_take` is true when the login is unlocked in
the foreground and the door's `separate` row applies to the asking device, so its app asks first. It is
false for a device under `steal`, which gets the login without asking. It is also false for a locked
login, which opens without a question, and for one behind another user's session, which opens for
nobody. While another device streams the login, `by` is `device`.

**The host.** The supervisor starts the user unit `punktfunk-seat-desk@<seat id>.service` in the
person's own systemd manager. It is the seat's host, with the seat's ports, identity and trust copy,
and with `PUNKTFUNK_SEAT_DESK=1`. With that variable the host follows the seat contract but runs no
session of its own: it streams the desktop that is already there. Nothing enables the unit. It ends:

- 10 minutes after the last device left. Then every device proves itself again, also one that stays
  signed in.
- when another user's session comes to the foreground, within 2 seconds. Input would reach that user, so
  every session on this host ends with `account_at_desk`: streams, controller-only sessions and speed
  tests. The lock screen goes back up, and every device proves itself again.
- when the person logs out, or somebody stops the seat. The login itself stays.

**Its environment.** The unit runs as the person, so it can't read the seat's own environment file.
The supervisor writes a copy to `/run/punktfunk/seats/<seat id>.env`, which only that person can read.
The file exists only while the host does.

**The lock screen.** The device has just proved what the lock screen would ask for. So the host asks
logind to unlock the session (`loginctl unlock-session`) when a stream starts, and to lock it again
when the last stream ends, before the monitors come back. A desktop that was found unlocked is left
unlocked.

- While the lock screen is lifted, the file `lifted` in the unit's runtime folder
  (`/run/user/<uid>/punktfunk-seat-desk-<seat id>`) names the session. The table above then still
  counts that login as locked.
- After a crash, the unit's `ExecStopPost=` finds that file and locks the session. Then systemd starts
  the next host, which lifts the lock screen again for its first stream. The same happens when the
  supervisor ends a host that answers nothing.
- The person can write that file. It opens nothing but their own desktop, and only to devices that are
  on the seat's list.
- The owner's row never lifts a lock screen, because a paired device opens that row without a password.

The supervisor neither starts nor stops a `punktfunk-host` that the person runs in their own login.

### What stays the owner's [#what-it-does-not-take]

A person's row doesn't get what belongs to the box or its owner:

- It doesn't read the owner's `host.env` or settings.
- It can't change the box's library. It plays that library from its own trust copy, which only the
  person can read.
- It never runs the door or the owner's user host.

### Their runner

The *runner* is the process that runs plugins. A person's seat has one of its own, the user unit
`punktfunk-scripting-seat@<seat id>.service` from the scripting package. It runs in the person's own
systemd user manager, which the seat's login session starts.

- The file `plugin-runner-on` in the seat's config directory says that the runner is switched on. The
  seat's host starts the runner at each of its own starts while that file is there, and when the
  person switches the runner on.
- The seat's host stops the runner when the person switches it off. `seat-session` stops it when the
  seat stops, and `punktfunk-seat-desk@` when the host at the desk stops.
- The unit is never enabled. Its drop-in with the folders it may use is in
  `$XDG_RUNTIME_DIR/systemd/user`. So nothing of the runner is written into the person's home.
- It reads the seat's config directory. Of `/var/lib/punktfunk-seats` it sees only the folders that
  its unit binds, and of `~/.config/punktfunk` nothing.
- It runs no script that somebody merely put in a folder. It starts only the packages that the
  person's session installed (`PUNKTFUNK_PERSON_PLUGINS=1`).
- Where AppArmor restricts user namespaces, it runs under the profile
  `punktfunk-scripting-seat`.
- The person may also run `punktfunk-scripting` themselves. The seat's host never touches that one.

## The person's own session

The web console has a second kind of sign-in, for the person whose seat it is. In this session the
person changes what is theirs: hooks, their own titles, plugins. The console's password doesn't open
it. So on a person's own account, the operator can't make anything run as the person.

The person proves who they are by being the seat's account. A Linux seat's host runs as that account,
so only the account and root can read the secret that the host writes into its config folder. A
program in the seat signs a ticket with that secret, and the console exchanges the ticket for a
session. This works on a made Linux seat and on a person's own account.

```mermaid How the person reaches their own session
sequenceDiagram
  participant P as ctl in the seat
  participant C as Console
  participant B as Box
  participant S as Seat host
  P->>C: signed ticket
  C->>B: ticket, via proxy
  B->>S: auth/person/session
  S-->>B: session token
  B-->>C: session token
  C->>B: person calls
  B->>S: auth/person/verify
```

### The token

At start, the seat host writes 32 random bytes as hex to `person-token` in
`PUNKTFUNK_CONFIG_DIR`. The file has mode `0600` and belongs to the seat's account, and so does the
folder.

- When the folder is a link, belongs to another uid, or is open to the group or to others, the seat
  host writes no token. Nobody can then open a session of this kind.
- The supervisor never copies this file.
- The owner's row, the door and a plain host write no token and take no ticket.
- A Windows seat keeps its token in memory ([below](#a-windows-seats-person)).

### The ticket

The person runs `punktfunk-host ctl console-url` in the seat. It signs a ticket with the token, and
writes a page that opens `https://127.0.0.1:47992/_auth/person?ticket=<ticket>`. The ticket is
`<unix s>.<32 hex nonce>.<profile id>.<HMAC-SHA256 hex>`, and the HMAC covers
`pf-person-session:v1:<unix s>:<nonce>:<profile id>`.

Before it signs, the command checks that the box's console answers on that port, and not another
program:

- The console's certificate must be one of the box's. On Linux that is a line of
  `/run/punktfunk/console-pins`, which the supervisor writes.
- `GET /_auth/peer` must answer with the address and port that the command itself connected from. When
  another program only relays the connection, the answer names that program's port instead.

When a check fails, the command exits with code 4 and opens nothing. On Linux it also shows a desktop
notification. When nothing answers on the console's port, it exits with code 3.

### The session

`POST /api/v1/auth/person/session` with `{"ticket"}` on the seat host answers
`{token, expires_at, profile}`. The call must come from loopback, with the seat host's admin token.

- The console sends the ticket through the box's proxy for that seat,
  `/api/v1/profiles/<id>/proxy/auth/person/session`, which has the seat host's admin token. When an
  older box answers 403 `seat_part_is_box`, the console sends it to the seat host itself.
- The seat host accepts a ticket once, at most 60 seconds from its time stamp, and only for its own
  profile. Otherwise it answers 401 `person_ticket_refused`.
- After ten refused tickets in a minute, a refused ticket answers 429 `person_ticket_wait`. A good
  ticket still opens a session.
- A session lasts at most 12 hours. It ends earlier when the seat host ends, or on a `DELETE` of the
  same route with the session's token as the bearer.
- A seat host keeps 16 sessions. One more ends the oldest.
- A call with an expired session answers 401 `person_session_ended`.

### On the seat host

Calls to the seat host carry `Authorization: Bearer <session>` and come from loopback. Every
management route has a scope. On a Linux seat host, a person's session reaches:

- every route with the scope `profile-data` or `profile-exec`, which are the profile's own data and
  what runs as the profile;
- `GET host` and `GET status`;
- the pages of the person's plugins (`plugins/{id}/ui/…`);
- `GET auth/person/profile`, which answers the person's own profile from the seat's trust copy as
  `{id, display_name, accent?, has_avatar}`, and `GET auth/person/profile/avatar`, its picture. Any
  other caller gets 404 on these two.

Any other route answers 403, and so does an `as` that names another profile.

### On the box

The profile's layer, such as hidden titles and overrides, is on the box and not on the seat host. For
that part the console calls the door, or the box's host on Windows, from loopback. Such a call has no
bearer token. It carries `X-Punktfunk-Person-Session` and `X-Punktfunk-Person-Profile`, and names the
same profile in `?as=`.

1. The door asks the profile's seat host whether the session is real: `POST /api/v1/auth/person/verify`
   with `{"token"}` and that host's admin token.
2. The door accepts the call only when the answer names that profile. Any other call answers 401
   `person_session_ended`. The door doesn't count refusals, so another local program can't lock the
   person out.
3. An accepted call can use the routes in `mgmt_routes::PERSON`, which
   [A profile's lock](/docs/developers/multi-seat-contract/profile-locks#the-person) lists, and these
   reads: `GET library`, `library/page`, `library/art/{id}/{kind}`, `library/scanners`,
   `library/overrides` and `session/settings`. It never reaches the owner's profile.
4. The door passes a change on to the owner's host, with the profile in `X-Punktfunk-Person`. That
   host accepts the header only with its admin token.

The answer to `library/overrides` also lists what the box has set. `box_sets` are the box's shared
sets of overrides. The person can read and use them, and can't change them. `box_games` and
`box_sources` are the box's entries, only for titles and sources that the profile's library lists.

### What only the person writes, on their own account [#what-only-it-writes-on-a-persons-own-account]

On a person's own account, only their session writes hooks (`PUT hooks`) and custom entries. The host
marks each one with `person: true`. It runs only hooks with that mark, and lists only own titles with
that mark. So a file that somebody else put there runs nothing. A `prep` step runs only when an own
title that the person wrote names it.

Any other caller is refused with `hooks_own_account_person` or `library_own_account_person`. It reads
no hooks there, and gets 404 for a marked title.

### Their emulators

On a Linux account of their own, the person can do two things with emulators:

- point the seat at a copy of an emulator that they installed themselves
  (`POST emulators/{id}/adopt`);
- answer an emulator's first-run questions (`POST emulators/{id}/prepare`, without a `firmware_dir`).

Any other caller gets `emulators_own_account`. Installing and removing emulators, adding content to
them, and the save exchange are refused for the person too, with `emulators_own_account_yet`. The list
of the person's own copies is in the account's data folder. hermir, the library that installs and
starts emulators, keeps it there.

### Their plugins

In their session the person can:

- install and remove plugins (`store/install`, from the built-in source only, and `store/uninstall`);
- switch [their runner](#their-runner) on and off (`store/runtime`);
- open a plugin's page (its `ui-credential`);
- decide which folders a plugin reaches.

The person's plugins have tokens of their own. With them they register, publish titles
(`library/provider/*`), send logs and ask for folders.

- The file `plugin-run/person-plugins.json` lists the packages that the person installed. The host
  writes it, when a package is installed or removed.
- The runner starts only the packages on that list. The host reads manifests and creates credentials
  for those alone. A package that came into the seat's `plugins/` any other way runs nothing.
- The titles that a plugin publishes there are marked `person: true`.
- Any other caller is refused with `plugins_own_account_person`, or with `plugins_own_account` when the
  seat host can't offer a person's session. It reads `store/runtime` as not installed.
- Adding another catalog source is refused for the person too, with `plugin_own_account_unreviewed`.
- The `plugins` command only reads there.

## A Windows seat's person

A Windows seat host runs as SYSTEM, not as the seat's account. So a file that the host writes proves
nothing about who reads it. Instead the host keeps its person token in memory, and gives out signed
tickets, of the same form, through a named pipe. The session, the part on the box and the `person`
marks are the same as on Linux. The box's host asks the seat host itself, because Windows has no door.

### The pipe

The pipe is `\\.\pipe\punktfunk-person-<WTS session id>`. SYSTEM owns it, and only SYSTEM and the
account signed in to the seat's session can open it. It has a medium integrity label, so a process
with a lower one can neither read nor write it. It refuses remote clients.

A caller writes `ticket\n`. The host then reads the caller's Windows token, and answers only when all
of these are true:

- the caller's user is the account signed in to the seat's session;
- the caller's session is the seat's;
- its integrity is medium or higher;
- it doesn't run in an AppContainer.

The answer is one line with the ticket, then one line of 64 hex characters for each certificate that
the box's console may show. The host hangs up on anyone else.

### How the person opens the console [#the-way-in]

`punktfunk-host ctl console-url` in the seat asks the pipe for a ticket, and refuses a pipe that
SYSTEM doesn't own. It checks the console's certificate against the ones the pipe named, and prints
`https://127.0.0.1:47992/_auth/person?ticket=<ticket>`.

- With `--open` it opens that page. When no ticket came, or the seat host named no certificate, it
  opens `/closed?why=refused` instead and exits with code 3.
- When the console's certificate is another one, the command opens nothing and exits with code 4. The
  status icon then shows a notification.
- **Open console** on the status icon runs `ctl console-url` in a session that has such a pipe.

### What it reaches there

On a Windows seat host, a person's session reaches:

- `GET host`, `GET status`, their profile and its picture;
- their hooks, and their own titles (`library/custom` and its art);
- the plugin store, except its sources, and `store/runtime`;
- `GET plugins`, a plugin page's `ui-credential`, and the page itself (`plugins/{id}/ui/…`);
- folder decisions (`plugin-access`).

Every other route of the profile answers 403, because the host would carry it out as SYSTEM.

- A hook that the person saves can't name an `hmac_secret_file` (`hooks_secret_file_person`).
- The store on a seat host runs as SYSTEM. So it refuses a plugin from outside the built-in source
  (`plugin_seat_unreviewed`), and writes only into the seat's own `plugins/`.
- Emulators stay the box's.

## A Windows seat's runner

### Who runs it

The seat's host starts the runner, `scripting-run.cmd`, as the account signed in to the seat's
session. The runner has no window, and is in a Windows job object that only the host holds.

- While `plugin-runner-on` is in its config directory, the host starts the runner at each of its own
  starts. It also starts the runner when somebody switches it on.
- The runner ends when it is switched off, when the host ends, and at the seat's sign-out.
- There is no scheduled task and no stored password.
- A run that ends with an error starts again within a minute.

### What that account reads

The seat's config directory belongs to SYSTEM. At each start of the runner, the host gives the seat's
account these rights in it:

- read on `plugin-token`, `plugin-run/plugin-tokens.json`, the seat host's certificate,
  `mgmt-endpoint` and `plugin-run`;
- read and `FILE_WRITE_ATTRIBUTES` on `plugins` and on the runner's program folder;
- Modify on `plugin-state`, where the runner writes `runner.log`.

Switching the runner off removes these rights. The account gets rights on no other folder there.

### Its sandbox

Each plugin runs in an AppContainer, a Windows sandbox, named
`punktfunk.plugin.<id>.<first 8 of the seat id>`. It reaches the host on the pipe
`\\.\pipe\punktfunk-seat-<seat id>-plugin-<id>`, which only the seat's account and that container
can open. So the seat's plugin shares nothing with the box's plugin of the same id.

- `~` in a plugin's manifest is the seat account's profile folder.
- On a person's own account, the runner runs only the packages that the person's session installed
  (`PUNKTFUNK_PERSON_PLUGINS=1`).

### Who installs

On a made seat, both the operator and the person install plugins, switch the runner and decide which
folders a plugin reaches. On a person's own account, only the person does. Any other caller gets
`plugins_own_account_person`, and reads `store/runtime` as not installed.

## Who opens a person's seat

This section is about Linux. A seat on an existing Windows account never asks a device for the
account's password, because the supervisor stores that password and signs the account in.

The supervisor, not the door, decides which device may open a person's seat. The door relays the
request, and names the device by the fingerprint of the certificate that its QUIC handshake proved.

```mermaid A device opens a person's seat
sequenceDiagram
  participant D as Device
  participant R as Door
  participant S as Supervisor
  D->>R: enumerate
  R->>S: unlock_state
  R-->>D: what it needs
  D->>R: unlock-challenge
  R->>S: challenge
  D->>R: hello with proof
  R->>S: unlock
  S-->>R: unlocked
  R-->>D: Redirect
```

1. The client asks for the list of profiles (`enumerate`). For a person's profile, the door asks the
   supervisor what this device still needs (`unlock_state`), and puts the answer in the list.
2. A device with a key asks for something to sign, a *challenge*, with
   `POST /profiles/{id}/unlock-challenge`. The door gets it from the supervisor (`challenge`).
3. The device connects with a `ProfileUnlock` in its hello: the password, or the signature. The door
   passes that proof on as `unlock`.

A browser can open such a seat only over a direct connection to the box. The door refuses a connection
that a page server relays, because that server could read the password.

### The words for a device

- A device is *present* from the moment its password or key is accepted, and for up to ten minutes
  after it disconnects ([The device list](#the-device-list)).
- A device *stays signed in* (`stay`) when the person chose that. Without a key, it needs no new proof
  to come back to a session that runs.
- A device can *enroll* a key: it creates a key pair and sends the public half with the password. It
  then opens the seat with that key.
- A device is *admitted* when the seat accepts it without a new proof
  ([Who is admitted](#who-is-admitted)).

### The commands

Every command below answers:

- `not_found` for a row that doesn't exist;
- `invalid_request` for a row that isn't on a person's own Linux account, for a fingerprint that isn't
  64 lowercase hex characters, and for a device name that isn't 1 to 64 printable characters.

Any other refusal has the error code `backend`, with a code of its own and a sentence that the person
reads ([Requests and answers](/docs/developers/multi-seat-contract/supervisor#requests-and-answers)).

| Command | Answers | Rules |
|---|---|---|
| `unlock {id, device: {fingerprint, name}, proof, take_over}` | `unlocked {seat, started}` | It answers this only when the session runs and the device is admitted. `started` is true when this unlock started the session. `proof` is described below. `take_over` says that the device may have an unlocked [login at the desk](#the-monitor-wins). It is left out when false. |
| `unlock_state {id, fingerprint}` | `unlock_state {needs}` | `none` when the session runs and the device is admitted. Otherwise `key` when the device has a key, and `password` when it has none. |
| `challenge {id, fingerprint}` | `challenge {challenge, seat}` | 32 random bytes as 64 hex characters. A challenge works once, within 120 seconds, and a new one replaces the device's last one. A device with no key gets `unlock_required`. |
| `left {id, fingerprint}` | `left` | The door sends it when the device disconnects. The device's presence then ends 600 seconds later, unless it comes back. |
| `sign_out {id, fingerprint}` | `signed_out` | Forgets the device, with its key and whether it stays signed in. Without a fingerprint, forgets every device. |
| `devices {id}` | `devices {devices}` | Each device is `{fingerprint, name, kind, added_unix, last_unix}`. `kind` is `key` for a device with a key, `stay` for one that stays signed in, and `for_now` for any other. |
| `start` | `unlock_required` | A person's seat never starts without proof, and not at boot either. |

The box's host waits up to 210 seconds for the answer to `unlock`, because the password check and the
start of the session both happen in that time.

### The proof

The `proof` in `unlock` has a `kind`:

| `kind` | Fields | For |
|---|---|---|
| `none` | None | A device that is admitted already |
| `password` | `password`, `stay_signed_in`, `enroll` | A device that the person types the password on |
| `key` | `signature` | A device with a key |

**`none`**: the device comes back to a session that runs. When the session doesn't run, or the device
isn't admitted, the answer is `unlock_required`. At the desk it can also be `account_at_desk`.

**`password`**:

1. The [attempt limits](#attempts) apply. Then PAM checks the password as
   [when the account was adopted](#the-check).
2. When the password is right and the session is stopped, the supervisor starts it. That start can be
   refused like any other, for example with `account_at_desk`. Then the device is present.
3. `stay_signed_in` keeps the device signed in. `enroll` (`{alg: "p256" | "rsa2048", public}`) stores
   the device's key. The key must be a point on the P-256 curve, or a DER `RSAPublicKey` of exactly
   2048 bits. Any other key answers `invalid_request` before PAM runs.

The refusals are `credential_wrong`, `account_locked`, `credential_must_change`, `pam_unavailable` and
`unlock_locked_out`, and `capacity` when the row already lists 64 devices.

**`key`**:

1. The device's key has signed the challenge. The challenge is used up now, whatever the outcome.
2. When the signature is right, the supervisor goes on as after a right password, without PAM.

All of these answer `proof_invalid`: a wrong signature, a challenge that is used up, too old or was
never asked for, and a box certificate that differs from [the box pin](#the-box-pin). A failure counts
against the device's own limit, never against the account's.

The key signs 152 bytes with SHA-256: `"punktfunk-seat-unlock-v1"` ‖ the challenge ‖ the seat id's
32 hex characters ‖ the device fingerprint ‖ the box fingerprint. The signature is one of:

- ECDSA P-256, as an ASN.1 DER signature;
- RSA 2048, as a 256-byte signature, PKCS#1 v1.5 or PSS with a 32-byte salt.

### Opening the session with the password

A desktop often keeps saved passwords in an encrypted store, such as KDE's wallet or GNOME's keyring.
The account's password unlocks that store at login. So when the person's password starts a stopped
seat, the supervisor opens a real login session with it, as a display manager does, and the store
unlocks too.

1. The main process of the seat's unit is a helper, `punktfunk-seats login <account>`, which runs as
   root.
2. The helper takes the password once from the supervisor, over `/run/punktfunk/seats-login.sock`,
   which only root can open. The supervisor keeps the password for that one start, for at most 30
   seconds.
3. The helper runs one PAM transaction on the `punktfunk-seat` service: authenticate, account,
   credentials, session.
4. A child process of the helper switches to the person's account and execs `seat-session`.

A start without the password, such as one with a key, uses systemd's own login, and the store of saved
passwords stays locked. When the helper ends before a session exists, the supervisor starts the seat in
that way too.

### The device list

The supervisor keeps the devices in `seats/<id>/devices.json`, which belongs to root and has mode
`0600`. A right password or key makes a device present. That lasts while the device is connected, and
ends with the first of these:

- 600 seconds after the device disconnected (`left`);
- 24 hours after the password or key, even while the device is connected;
- when the session stops: somebody stops it, the person logs in at the machine, or the unit failed.

A device that neither stays signed in nor has a key leaves the list when its presence ends.

When the supervisor can't read the file, or finds something in it that it wouldn't write itself, no
device is admitted. The seat check (`doctor`) then shows `device_list`.

### Who is admitted

A device is admitted while it is present. A device that stays signed in and has no key is always
admitted. A device with a key must prove the key again once its presence has ended, even when it stays
signed in. So somebody who copied a device's pairing alone can't open the seat.

The seat host learns who is admitted from its copy of the box's pairings. The supervisor writes
`trust/<id>/punktfunk1-paired.json` with only the box's records of admitted devices, each as the box
wrote it. The other trust files are copied as for any seat.

- The supervisor writes the file again when an admitted device is added or removed, and compares it
  every 2 seconds while the seat runs.
- The source is the door's pairing file. When it is missing, can't be read, is over 8 MiB or isn't
  `{"clients": [...]}`, the seat gets an empty list.

### The box pin

A key's signature covers the box's certificate, so the supervisor remembers which certificate that is.
At the first challenge or key proof, it writes the SHA-256 of the door's
`/var/lib/punktfunk/native-cert.pem` to the file `box-pin`. While the certificate differs from that
file, the supervisor refuses every challenge and key proof, and `doctor` shows `box_pin` as an error.
After somebody removes the file, the next challenge writes it again.

### The audit line

Every `unlock` writes one line to the journal, under the target `punktfunk::audit`. It has `seat`,
`account`, `uid`, `device`, `proof`, `result`, `device_failures` and `account_failures`. It never
holds the password.

### The seat's environment

The seat's [environment](/docs/developers/multi-seat-contract/supervisor#the-environment-a-seat-host-is-started-with)
is that of any contract seat, with two differences: `PUNKTFUNK_SEAT_OWN_ACCOUNT=1`, and
`PUNKTFUNK_CONFIG_DIR=seats/<id>/config`.

`seat-session`, the script that starts the seat's desktop, reads the first one. It then keeps the
session on a D-Bus of its own, leaves the person's other desktop processes alone, and writes none of
the settings that a made seat gets into the person's home. It does the same for
`PUNKTFUNK_SEAT_OWNER` on the owner's row.

The host in the person's login at the desk gets the same values from
[a file of its own](#the-monitor-wins).
