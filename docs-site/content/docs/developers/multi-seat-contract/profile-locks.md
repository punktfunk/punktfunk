---
title: A profile's lock
description: Where a profile's lock, PIN and device keys are kept, which host checks them, and what a device that passes the lock may change.
---

Learn where a profile's lock lives, how a host decides whether a device may open a locked
profile, and what that device may then change.

A profile can be locked. A locked profile opens only for the devices on its list, and a device
gets on the list in one of three ways:

- The operator adds it in the web console. It then stays on the list until somebody signs it out.
- Somebody types the profile's PIN on it. The device is then *present*: the profile stays open to it
  while it is connected and for ten minutes after, up to a day. When the person chose to keep the
  device signed in, it needs no PIN after that either.
- It *enrolls* a key together with the PIN: it creates a key pair and sends the host the public half.
  When its presence has ended and it comes back, it proves that it still has the key, or somebody
  types the PIN.

A profile on a person's own Linux account has no lock of this kind: the account's password takes its
place ([Who opens a person's seat](/docs/developers/multi-seat-contract/own-account#who-opens-a-persons-seat)).

```mermaid How a host decides whether a device opens a profile
graph TD
  A[A connect resolves a profile] --> B{Locked?}
  B -->|no| OK[Admitted]
  B -->|yes| C{On the list?}
  C -->|"stay, or present"| OK
  C -->|"holds a key"| K[Asks for the key proof or the PIN]
  C -->|no| P{Has a PIN?}
  P -->|yes| PIN[Asks for the PIN]
  P -->|no| NO[Refused]
```

## The file

The locks are in `profile-locks.json`, a file of its own beside the box's pairing store. Only the
box's own host writes it: the plain host, or the door. On Linux the file has mode `0600`. On Windows
only SYSTEM and Administrators can read it.

The file's `profiles` map each profile id to:

| Field | Holds |
|---|---|
| `locked` | Whether the lock is on. |
| `pin` | The PIN's hash, as `iterations`, `salt` and `hash`. Absent when the profile has no PIN. A PIN is 4 to 8 digits, hashed with PBKDF2-HMAC-SHA256, 600,000 iterations and a 16-byte salt. |
| `wrong_pins`, `pin_misses` | The wrong PINs counted against the profile ([The PIN](#the-pin)). |
| `devices` | The list, in the same form as [`devices.json`](/docs/developers/multi-seat-contract/own-account#the-device-list) of a seat on a person's own account. A device that the operator added is marked `stay` and `added`. |

- Removing a profile removes its entry.
- Unlocking a profile keeps its list and its PIN for the next lock. Locking it replaces the list with
  the devices that the request names.
- One desktop has one lock. The owner is the first profile whose `os_account` is `operator`. Any
  later profile with that `os_account` shares the owner's desktop. It has no entry of its own, and
  opens with the owner's lock, list and PIN.
- A profile that takes turns on the PC's own screen keeps a lock of its own.

## The check

The host asks nothing of a device when the profile is unlocked, or when the list *admits* the device:
it is present, or it stays signed in and has no key. Otherwise:

- A device that has a key on the list is asked for a proof with that key, or for the PIN.
- Any other device is asked for the PIN. When the profile has none, the device is refused.

Every host makes this check when a device connects, the door and the seat hosts included. It comes
after the host knows which profile the device gets, and before anything starts for it. The same check
decides:

- whether a device may wake a profile's seat;
- what the list of profiles tells the device it needs (`enumerate`);
- whether a device may read the library as a profile (`as=`). A device that may not gets the answer
  for an unknown id;
- whether the door passes on a device's call about its own play;
- whether a Moonlight client may start or resume a game, which it does as the owner.

When a device stops being admitted during a session, the session ends within a second. That holds for
Punktfunk and for GameStream sessions.

Behind a door, Moonlight devices are paired with the owner's host and not with the door. So before the
door adds one to a list, it asks that host for its paired devices (`GET /clients`).

## A file that doesn't read

When the file exists but can't be read, no device can open any profile, and nobody can change a lock.
The host logs the error. When there is no such file, no profile is locked.

## The PIN

The client sends a PIN in the message `ProfileUnlock`, as kind 1. Only the box's own host checks it.

- A right PIN makes the device present. It also marks the device `stay` when the message asks for
  that.
- After a wrong PIN the device has to wait, as long as
  [after a wrong account password](/docs/developers/multi-seat-contract/own-account#attempts).
- Ten wrong PINs for one profile within 15 minutes, counted over all devices, stop PIN entry for that
  profile until the oldest of the ten is 15 minutes old.
- After the first ten, those 15 minutes double with every further ten wrong PINs, up to a day. A right
  PIN or a new PIN sets them back to 15 minutes.

How the host counts:

- The profile's count is in the file, so a restart doesn't clear it. `wrong_pins` holds the time of
  each wrong PIN in unix seconds, and `pin_misses` their number since the last right one.
- The time that one device has to wait is in memory only.
- The host counts a try in the file before it hashes the PIN, and removes it again when the PIN is
  right. So neither a crash nor several tries at once get past the limit.
- Each try writes one line to the log, under the target `punktfunk::audit`. The line never holds the
  PIN.

## The key

A device can send a key to enroll together with a right PIN, as it can with an account's password. The
host stores the key in the device's entry on the list, in the map `keys`, under the id of the profile
that the PIN was typed for. It leaves out a key that it can't use to check a signature.

- Profiles that share a lock each have a key of their own in that map, at most 8 per device. Removing
  a profile removes its keys.
- An entry can hold a single `key` field instead, which names no profile. That key opens any profile
  of the lock, until a proof with it for one profile makes it that profile's key.
- A device with a key is admitted only while it is present. After that, `enumerate` answers `pin_key`
  for a profile that the device has a key for.

To prove the key:

1. The device calls `POST /profiles/{id}/unlock-challenge`, which answers `{challenge, profile}`.
   The challenge is 32 bytes as 64 hex characters. It works once, within 120 seconds, and a new one
   replaces the device's last one for that profile.
2. The key signs 187 bytes: `"punktfunk-profile-unlock-v1"` ‖ the challenge ‖ the profile id,
   padded with zero bytes to 64 ‖ the device fingerprint ‖ the fingerprint of the host that the device
   connected to. The signature has the same form as
   [for a seat](/docs/developers/multi-seat-contract/own-account#the-proof).
   `clients/shared/profile-unlock-vectors.json` has test vectors for both.
3. The device sends the signature in `ProfileUnlock`, as kind 2. The host checks it with that
   profile's key alone. When it is right, the device is present.

A failed proof counts against the device's own limit, and not against the profile's PIN count. It
answers `close_lock_key_failed`, or `close_lock_not_allowed` when the profile has no PIN.

When the operator adds a device in the console, the device loses its keys, because it then stays signed
in without them. Signing a device out removes its keys too.

## A seat host

A seat host reads the locks and never changes them. It never takes a PIN or a key proof: the box's own
host has checked those before it sends a device to the seat.

- A Windows seat reads the box's own file, in `PUNKTFUNK_TRUST_DIR`.
- A Linux seat reads its [trust copy](/docs/developers/multi-seat-contract/linux#the-trust-copy). The
  copy holds only the lock of the seat's own profile, without the PIN.
- When that profile is locked, the trust copy also holds only the pairings of the devices that the
  lock admits. For the owner's row that is the owner's lock.
- When the supervisor can't read the box's lock file, the seat gets no pairings at all.

## The person

The *person* is the human that a profile stands for. The host treats a device as that person when the
profile is locked and its list admits the device now, with nothing more to prove. The owner's profile
has no such device, and neither has a profile on a person's own account, whose person has
[a session of their own](/docs/developers/multi-seat-contract/own-account#the-persons-own-session).

The person's device may change that profile's
[own layer](/docs/developers/multi-seat-contract/seat-host#a-profiles-own-layer), and nothing else. It
calls these routes with `?as=<profile id>` (`mgmt_routes::PERSON` in the code):

- `PUT library/hidden/{id}`
- `PUT library/overrides/games/{id}`
- `PUT library/overrides/sources/{source}`
- `PUT library/scanners/{id}`
- `PUT` and `DELETE session/settings`

What such a call may contain:

- To hide a title or add an entry for a game, the person must name a title that the profile's library
  lists. To add an entry for a source, they must name a source that has such a title. Removing an entry
  needs neither.
- The person can't choose art on these routes. The host would fetch the picture's address itself, and a
  device could make it call any address on the host's network.

| Call | Answer |
|---|---|
| Without `as` | 403 `profile_change_not_allowed` |
| From a device that isn't the profile's person: the profile is unlocked, the device isn't on its list, or the profile still needs the PIN | 403 `profile_change_not_allowed` |
| For the owner's profile | 403 `profile_change_not_allowed` |
| For an id that no profile has | 404 `profile_unknown` |

The host checks this again on every call. The box's own host decides: the plain host, the Windows box's
host, or the door.

The door then passes the call to the owner's host, which writes the library. It names the profile in
`X-Punktfunk-Person` and the device in `X-Punktfunk-Device`. The owner's host accepts the first header
only with its admin token, only on these routes, and only for the profile that `as` names, never the
owner's. It needs no pairing record for the device. No other seat host decides anything here.
