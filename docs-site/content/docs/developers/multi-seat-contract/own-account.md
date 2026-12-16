---
title: A seat on a person's own account
description: A seat that runs as a family member's own login — how the account is adopted, the person's own session and what it reaches, and which devices may open the seat.
---

Learn how a seat runs on a family member's own login: how the account is adopted, how the
person reaches their own settings, and which devices may open the seat.

A seat on the Linux door can run on an account the box already has. The console asks for one with
`seat: true`, `seat_account` (a Linux user name) and `seat_password` on `POST /api/v1/profiles`.
The seat runs the way the owner's row does, on a D-Bus of its own, but in a session of the unit's
`user` class, which a shutdown at the machine counts as another user's session. Its host is a
contract seat's host, not the owner's.

Three things make such a seat different, and each has a section below:

- The supervisor keeps no password. A device gets on only by
  [proving the person is there](#who-opens-a-persons-seat): with the password, or with a key the
  device enrolled.
- The person, not the operator, decides what runs as them, through
  [their own session](#the-persons-own-session) in the console.
- Nothing on the account changes: the row is [a guest on the account](#a-guest-on-the-account).

## Adopting the account

### Command

`adopt_user` carries `seat`, as `create` does, plus the account's `password`, and answers
`created`. The supervisor reads the account's uid itself.

The password goes once through PAM's `login` stack, the stack that `punktfunk-seat@.service` runs
its unit under: `pam_authenticate`, then `pam_acct_mgmt`, so a locked or expired account is
refused. Nothing keeps the password, and `credential` is refused for the row.

A refusal's code is one of `credential_wrong`, `credential_must_change`, `account_locked`,
`account_missing`, `account_not_ordinary`, `account_is_owner`, `account_taken`,
`unlock_locked_out` or `pam_unavailable`.

### The check

PAM runs in a child process, `punktfunk-seats pam-check <account>`, with an empty environment and
the password on stdin, so libpam never loads into the daemon.

- A child that hasn't answered in 30 seconds is killed, and the answer is `pam_unavailable`.
- Other commands don't wait for the check.
- The account's uid is read again before the row is written.

### Attempts

- After a failed check, a device waits 2 s × 2^failures, and 15 minutes after the fifth failure.
- In any 15 minutes, only two failed checks for one account reach PAM, from every source
  together. So a stack that locks after three failures, such as `pam_faillock`, is never driven
  there.
- That window doubles with every ten failed checks since the account's last right password, up to
  24 hours. A day without a failed check forgets them.
- A refusal answers `unlock_locked_out`, with the wait in its sentence.
- A check that gave no verdict (`pam_unavailable`) counts as failed.

### Which accounts

An ordinary user, the same kind the owner's row takes: uid 1000 up, outside 60001–65535 and below
2³¹, never a seat's account, and named by the owner's name rule, so `user@domain` from a
directory service passes. Not the box owner, by name or by uid, and not an account that another
row holds, by name or by uid.

### The row

The row has `adopted_uid`, the uid read at adopt, and no `owner`. A start, the certificate read
and the doctor refuse a row whose name now resolves to another uid. A stop or a delete still runs,
and reaches only the row's unit.

### A guest on the account

Nothing on the account changes: no `useradd`, `usermod` or `userdel`, no group, no mode or owner
of the home, and the daemon writes nothing inside the home.

- The row's files are under `/var/lib/punktfunk-seats` and `/run`. Its environment file stays
  root's.
- The host keeps its identity in `seats/<id>/config`, which is the person's, `0700`, and not in
  `~/.config/punktfunk`.
- A stop ends the row's unit and no other process of the user, their login and SSH included.
- A delete removes what the row made, and gives the account back.

### The monitor wins

While the person has a session on a logind seat, a start answers `account_at_desk`, and a running
unit ends within 2 seconds of their login. Nothing takes the row over: their own `punktfunk-host`
units are neither started nor stopped.

### What it does not take

The row doesn't take the owner's `host.env` and settings, the box's library as its own (it plays
the box's library from its trust copy), the door, or the owner's user host. Only the person can
read the row's trust copy.

### Their runner

The seat's plugin runner is `punktfunk-scripting-seat@<seat id>.service`, a user unit that the
scripting package ships, in the person's own user manager, which the seat's login session starts.

- The seat's host starts it while `plugin-runner-on` is in its config directory: at each of its
  own starts, and when the person switches it on. It stops the runner when they switch it off,
  and `seat-session` stops it with the seat.
- Nothing enables it, and its roots drop-in is in `$XDG_RUNTIME_DIR/systemd/user`, so nothing of
  it lands in their home.
- It reads the seat's config directory. It sees nothing of `/var/lib/punktfunk-seats` except what
  it binds, and nothing of `~/.config/punktfunk`.
- It runs no loose script, and starts only the packages their session installed
  (`PUNKTFUNK_PERSON_PLUGINS=1`).
- Where AppArmor restricts user namespaces, it runs under the profile
  `punktfunk-scripting-seat`.
- The seat's host never names their own `punktfunk-scripting`.

## The person's own session

A Linux seat's own host, made or on a person's own account, runs as the seat's account, so only
that account and root can read what it writes into its config folder. The person proves who they
are by being that account. The console password never reaches this lane.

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
`PUNKTFUNK_CONFIG_DIR`, mode `0600`, owned by its uid, in a folder it owns.

- It refuses a folder that is a link, belongs to another uid, or is open to group or others, and
  the lane stays closed.
- No copy list of the supervisor names the file.
- The owner's row, the door and a plain host write no token and take no ticket.
- A Windows seat keeps its token in memory ([below](#a-windows-seats-person)).

### The ticket

`punktfunk-host ctl console-url`, run as the person in the seat, signs a ticket
`<unix s>.<32 hex nonce>.<profile id>.<HMAC-SHA256 hex>` over
`pf-person-session:v1:<unix s>:<nonce>:<profile id>` with the token. It writes a page that opens
`https://127.0.0.1:47992/_auth/person?ticket=<ticket>`.

It signs only after the console proves itself. From a port it bound alone, it checks that the
console's certificate is one of the box's (on Linux, a line of `/run/punktfunk/console-pins`,
which the supervisor writes), and that `GET /_auth/peer` names that same address and port.
Anything else exits 4 and opens nothing, and on Linux it shows a desktop notification.

### The session

`POST /api/v1/auth/person/session` with `{"ticket"}`, from loopback with the seat host's admin
bearer, answers `{token, expires_at, profile}`.

- The console sends it through the box's seat proxy,
  `/api/v1/profiles/<id>/proxy/auth/person/session`, which holds that bearer. When an older box
  answers 403 `seat_part_is_box`, the console sends it to the seat host itself.
- The host takes a ticket at most 60 s from its stamp, once, and only for its own profile.
  Otherwise it answers 401 `person_ticket_refused`. After ten refusals in a minute it answers 429
  `person_ticket_wait`. A good ticket opens whatever was refused before it.
- A session lasts at most 12 hours. It ends with the host, or on `DELETE` with its token as the
  bearer. A host keeps 16 live sessions; past that, the oldest ends.
- A call with an expired session answers 401 `person_session_ended`.

### On the seat host

`Authorization: Bearer <session>`, from loopback, reaches every route scoped `profile-data` or
`profile-exec`, plus `GET host` and `GET status`. Anything else is 403, and so is an `as` that
names another profile.

`GET auth/person/profile` answers the session's own profile from the seat's trust copy,
`{id, display_name, accent?, has_avatar}`, and `GET auth/person/profile/avatar` its picture. Any
other lane gets 404 there.

### On the box

The console sends `X-Punktfunk-Person-Session` and `X-Punktfunk-Person-Profile`, with no bearer
and with `?as=` naming that profile, to the door (on Windows, to the box host) from loopback.

1. The door asks the profile's seat host `POST /api/v1/auth/person/verify` `{"token"}`, with its
   admin token.
2. It takes the call only when the answer names that profile. Any other call answers 401
   `person_session_ended`. Refusals are not counted, so no other local caller can close a profile
   to its own person.
3. The call reaches `mgmt_routes::PERSON` and the reads `GET library`, `library/page`,
   `library/art/{id}/{kind}`, `library/scanners`, `library/overrides` and `session/settings`, and
   never for the owner.
4. The owner's host takes the door's word with `X-Punktfunk-Person` and its admin token, as it
   does for a device's person.

`library/overrides` carries the box's shared sets as `box_sets`, which the person reads and points
at but never changes. It carries the box's entries as `box_games` and `box_sources`, only for the
titles and sources the profile's library lists.

### What only it writes, on a person's own account

`PUT hooks` and the custom-entry writes. The host marks each one with `person: true`, and it runs
only hooks, and lists only own titles, that carry the mark, so a file planted without the mark runs
nothing. A `prep` step runs only when an own title that the person wrote names it.

Any other lane is refused with `hooks_own_account_person` or `library_own_account_person`, reads
no hooks there, and reads a marked title as 404.

### Their emulators

The person adopts a copy of their own (`POST emulators/{id}/adopt`) and prepares their emulators
(`POST emulators/{id}/prepare`, without a `firmware_dir`). Every other lane gets
`emulators_own_account`. An install, a removal, content and the save exchange stay refused for the
person too, with `emulators_own_account_yet`. hermir's adoption list is in the account's own data
folder, where no other lane writes.

### Their plugins

The person installs and removes plugins (`store/install` from the built-in source only,
`store/uninstall`), switches [their runner](#their-runner) (`store/runtime`), reads a plugin page's
`ui-credential`, and decides folder grants. Their plugins, on their own tokens, register, publish
their titles (`library/provider/*`), ship logs and ask for folders.

- A store install puts the package on `plugin-run/person-plugins.json`, which the host writes and
  the runner reads, and a removal takes it off.
- The runner starts only those packages, and the host reads manifests and mints credentials for
  those alone. A package dropped into the seat's `plugins/` any other way runs nothing.
- A provider's rows on the seat's shelf are marked `person: true`.
- Any other lane is refused with `plugins_own_account_person` (`plugins_own_account` while the
  person lane is closed), and reads `store/runtime` as not installed.
- A catalog source is refused to the person too, with `plugin_own_account_unreviewed`.
- The `plugins` CLI there only reads.

## A Windows seat's person

A Windows seat host runs as SYSTEM, so no file belongs to the seat account alone. The host keeps
its person token in memory and hands out tickets of the same form through a pipe. The session, the
box's half and the marks above are the same; on Windows the box host checks with the seat host
itself.

### The pipe

`\\.\pipe\punktfunk-person-<WTS session id>` is owned by SYSTEM and open to SYSTEM and to the
account signed in to the seat's session. It is labelled medium integrity, with no read or write
up, and refuses remote clients.

A caller writes `ticket\n`. The host reads the caller's token, and answers with one ticket line
only when the caller's user is that account, its session is the seat's, its integrity is medium or
higher, and it runs in no AppContainer. It then sends one line of 64 hex characters for each
certificate the box's console may show. It hangs up on anyone else.

### The way in

`punktfunk-host ctl console-url` in the seat asks the pipe, refuses a pipe that SYSTEM doesn't
own, checks the console against the certificates the pipe named, and prints
`https://127.0.0.1:47992/_auth/person?ticket=<ticket>`.

- `--open` opens that page, or `/closed?why=refused` when no ticket came or the seat host names no
  certificate (exit 3).
- A console that doesn't prove itself opens nothing (exit 4), and the status tray shows a
  notification.
- The status tray's Open console runs `ctl console-url` in a session whose person pipe exists.

### What it reaches there

`GET host`, `GET status`, their profile and picture, their hooks, their own titles
(`library/custom` and its art), the store except its sources, `store/runtime`, `GET plugins`, a
plugin page's `ui-credential`, and folder decisions (`plugin-access`).

Every other profile route is 403, because that host would act as SYSTEM on what the call names.

- A hook the person saves may name no `hmac_secret_file` (`hooks_secret_file_person`).
- An install from outside the built-in source is refused (`plugin_seat_unreviewed`), because that
  store runs as SYSTEM. It writes into the seat's own `plugins/` only.
- Emulators stay the box's.

## A Windows seat's runner

### Who runs it

The seat's host starts `scripting-run.cmd` as the account signed in to the seat's session, with no
window, in a job that only the host holds.

- It starts the runner at each of its own starts and when the runner is switched on, while
  `plugin-runner-on` is in its config directory.
- The runner ends when it is switched off, when the host ends, and at the seat's sign-out.
- There is no scheduled task and no stored password.
- A run that ends with an error starts again within a minute.

### What that account reads

Each start grants the account:

- read on `plugin-token`, `plugin-run/plugin-tokens.json`, the TLS pin, `mgmt-endpoint` and
  `plugin-run`;
- read and `FILE_WRITE_ATTRIBUTES` on `plugins` and the runner bundle;
- Modify on `plugin-state`, where `runner.log` lands.

Switching off takes these back. The account gets no ACE on any other folder.

### Its sandbox

Each plugin runs in the AppContainer `punktfunk.plugin.<id>.<first 8 of the seat id>`, and reaches
the host on `\\.\pipe\punktfunk-seat-<seat id>-plugin-<id>`, open to the seat's account and that
container. So nothing of it is shared with the box's plugin of the same id. `~` in a manifest is
that account's profile. On a person's own account it runs only the packages their session
installed (`PUNKTFUNK_PERSON_PLUGINS=1`).

### Who installs

On a made seat, the operator and the person install, switch the runner and decide folders. On a
person's own account only the person does; any other lane gets `plugins_own_account_person` and
reads `store/runtime` as not installed.

## Who opens a person's seat

The supervisor, not the door, decides which device gets onto a person's row. The door relays the
request, and names the device by the fingerprint its QUIC handshake authenticated.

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

The picker (`enumerate`) learns what each person's profile needs through `unlock_state`. A device
with a key gets its challenge through `POST /profiles/{id}/unlock-challenge`, which the door turns
into `challenge`. The device then connects with a `ProfileUnlock` in its hello, and the door relays
that proof as `unlock`.

Every command below answers `invalid_request` for any other kind of row, `not_found` for a missing
row, and `invalid_request` for a fingerprint that isn't 64 lowercase hex characters or a device
name that isn't 1 to 64 printable characters. A refusal is `backend` with `<code>: <sentence>`,
where the sentence is what the person reads.

| Command | Answers | Rules |
|---|---|---|
| `unlock {id, device: {fingerprint, name}, proof}` | `unlocked {seat, started}` | Only while the session runs and the device is admitted. `started` is true when this unlock started the session. `proof` is below. |
| `unlock_state {id, fingerprint}` | `unlock_state {needs}` | `none` while the session runs and the device is admitted; else `key` when the device has a key; else `password`. |
| `challenge {id, fingerprint}` | `challenge {challenge, seat}` | 32 bytes from the OS as 64 hex characters, valid for 120 seconds and once, and the device's only live challenge. A device with no key gets `unlock_required`. |
| `left {id, fingerprint}` | `left` | The device disconnected, so its presence ends 600 seconds later unless it rejoins. |
| `sign_out {id, fingerprint}` | `signed_out` | Forgets that device, its stay and its key; without a fingerprint, every device. |
| `devices {id}` | `devices {devices}` | Each `{fingerprint, name, kind, added_unix, last_unix}`. `kind` is `key` with a key, else `stay`, else `for_now`. |
| `start` | `unlock_required` | Autostart never starts a person's row. The box host waits up to 210 seconds for an `unlock`. |

`unlock`'s `proof` is tagged by `kind`:

- **`none`**: an admitted device rejoins a running session. Otherwise it answers
  `unlock_required`.
- **`password {password, stay_signed_in, enroll}`**:
  1. The attempt limits apply, then PAM (`login` stack, auth then account) runs in the
     `pam-check` child, outside the supervisor's lock.
  2. On success, a stopped session is started the same way `start` starts one, so
     `account_at_desk` and the other start refusals apply. Then the device is present.
  3. `stay_signed_in` sets `stay`. `enroll` (`{alg: "p256" | "rsa2048", public}`) stores the
     device's key. A key that isn't a P-256 point on the curve, or a DER `RSAPublicKey` of exactly
     2048 bits, answers `invalid_request` before PAM runs.

  Refusals: `credential_wrong`, `account_locked`, `credential_must_change`, `pam_unavailable`,
  `unlock_locked_out`, or `capacity` when the row already lists 64 devices.
- **`key {signature}`**: the device's enrolled key signed the live challenge, which this uses up
  whatever the outcome. Then it continues as after a password, with no PAM call. A wrong
  signature, a challenge that is used up, expired or never asked for, and a box certificate that
  no longer matches its pin all answer `proof_invalid`. A failure counts against the device's own
  limit, never the account's.

The key signs 152 bytes with SHA-256: `"punktfunk-seat-unlock-v1"` ‖ the challenge ‖ the seat id's
32 hex characters ‖ the device fingerprint ‖ the box fingerprint. The signature is either ECDSA
P-256 as an ASN.1 DER signature, or RSA 2048 as a 256-byte signature, PKCS#1 v1.5 or PSS with a
32-byte salt.

### Opening the session with the password

A cold start that holds the person's password opens a real login session, as a display manager
does, so whatever their own login unlocks with that password (a keyring or wallet) unlocks too.

1. The unit's main process becomes `punktfunk-seats login <account>`, run as root.
2. It takes the password once from the supervisor over `/run/punktfunk/seats-login.sock`, which
   only root can open. The supervisor keeps the password for that one start, at most 30 seconds.
3. It runs one transaction on the `punktfunk-seat` PAM service: authenticate, account,
   credentials, session.
4. It drops to the person and execs `seat-session`.

A start without the password, such as a key unlock, uses systemd's own login. A helper that ends
before a session exists makes the supervisor start the row that plain way instead.

### The device list

The list is `seats/<id>/devices.json`, root's, `0600`. A password or key unlock makes the device
present:

- there is no end while it is connected;
- presence ends 600 seconds after `left`, and never more than 24 hours after the unlock;
- presence ends once the session stops, whether from a stop, the person's login at the machine, or
  a unit found failed or down.

An entry with neither `stay` nor a key goes away with its presence. A file the supervisor can't
read, or one that holds anything it wouldn't write itself, admits no device, and `doctor` shows
`device_list`.

### Who is admitted

A device that is present, or that stays signed in and has no key. A key never lets a device on
without a fresh proof, so a copied pairing key alone can't reach the seat.

The seat's `trust/<id>/punktfunk1-paired.json` holds only the box's records of admitted devices,
each as the box wrote it; the other trust files are copied as on any seat. The box's file is the
door's. If it is missing, unreadable, over 8 MiB or not `{"clients": [...]}`, the seat gets an
empty list. The list is rewritten on each change of who is admitted, and checked every 2 seconds
while the seat runs.

### The box pin

The first challenge or key proof pins the SHA-256 of the door's
`/var/lib/punktfunk/native-cert.pem` in `box-pin`. While the certificate differs from the pin,
every challenge and key proof is refused, and `doctor` shows `box_pin` as an error. Removing the
file takes a new pin.

### The audit line

Every `unlock` writes one journal line under the target `punktfunk::audit`, with `seat`,
`account`, `uid`, `device`, `proof`, `result`, `device_failures` and `account_failures`. It never
holds the password.

The row's [environment](/docs/developers/multi-seat-contract/supervisor#the-environment-a-seat-host-is-started-with)
is a contract seat's, with `PUNKTFUNK_SEAT_OWN_ACCOUNT=1` and
`PUNKTFUNK_CONFIG_DIR=seats/<id>/config`. From that variable, the runner keeps the session on a
private bus, leaves the user's other desktop processes alone, and writes no seat-only setup into
their home, as it does for `PUNKTFUNK_SEAT_OWNER` on the owner's row.
