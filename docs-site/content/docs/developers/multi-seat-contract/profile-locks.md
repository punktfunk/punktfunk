---
title: A profile's lock
description: Where a profile's lock, PIN and device keys are kept, which host checks them, and what a device that passes the lock may change.
---

Learn where a profile's lock lives, how a host decides whether a device may open a locked
profile, and what that device may then change.

A locked profile opens only for the devices on its list. A device that isn't on the list needs
the profile's PIN, and a device that enrolled a key needs a fresh proof with that key (or the
PIN) each time it comes back.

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

`profile-locks.json` sits beside the box's pairing store. It is never part of `profiles.json`.
Its one writer is the box's own host, the plain host or the door. On Linux the file is `0600`;
on Windows only SYSTEM and Administrators can read it.

The file's `profiles` map each profile id to:

| Field | Holds |
|---|---|
| `locked` | Whether the lock is on. |
| `pin` | Optional: `iterations`, `salt` and `hash`. PBKDF2-HMAC-SHA256, 600,000 iterations, a 16-byte salt. A PIN is 4 to 8 digits. |
| `devices` | The same list as a person's row's `devices.json`. A device the operator added is `stay` and `added`. |

- Removing a profile removes its entry.
- Unlocking keeps the list and the PIN. Locking replaces the list with the devices the lock
  names.
- One desktop has one lock. The owner is the first profile whose `os_account` is `operator`. Any
  later profile with that `os_account` shares the owner's desktop, has no entry of its own, and
  opens with the owner's lock, list and PIN. A take-turns profile keeps its own.

## The check

A device opens a profile when the profile is unlocked, or when its list admits the device
because the device is `stay` or present.

- A device the list holds a key for is asked for the key's proof or the PIN.
- Any other device is refused, or asked for the PIN when the profile has one.

Every host asks this after a connect resolves its profile and before the profile is placed or
played, the door and a seat host alike. These ask it too:

- a wake;
- the picker (`enumerate`);
- a device's library read as a profile (`as=`), which a refused device sees as an unknown id;
- the door's forwarding of a device's own play;
- a GameStream launch or resume, as the owner.

A session, Punktfunk or GameStream, whose device stops being admitted ends within a second. On a
door a Moonlight device is paired with the owner's host, so adding one to a list asks that host's
`GET /clients`.

## A file that doesn't read

If the file exists but can't be read, every profile is refused to every device, every edit is
refused, and the host logs it. A missing file locks nothing.

## The PIN

Only the box's own host checks a PIN, which the client sends as `ProfileUnlock` kind 1.

- After a wrong PIN a device waits, as it does after a wrong account password.
- Ten wrong PINs for one profile within 15 minutes, counted over all devices, close PIN entry for
  that profile until the oldest of them is 15 minutes old.
- After the first ten, every further ten wrong PINs double that window, up to a day. `pin_misses`
  in the file counts them. A right PIN or a new PIN puts the window back to 15 minutes.
- A device's waits live in memory. The profile's count lives in the file as `wrong_pins` (unix
  seconds), so a restart doesn't clear it.
- A try counts in the file before its hash runs, and is taken back when the PIN is right.
- A right PIN makes the device present, or `stay` when the message asks for that.
- Each try writes one line under `punktfunk::audit`. The line never holds the PIN.

## The key

A right PIN can bring a key to enrol, as a password does. The host stores it in the device's
entry under `keys`, keyed by the profile id it was typed for. A key the host can't verify with is
left out.

- Profiles that share a lock keep one key each, at most 8 per entry. Removing a profile drops its
  keys.
- An entry's single `key` field, from before `keys` existed, opens any profile of its lock until a
  proof makes it that profile's key.
- A device with a key is admitted only while it is present. Once it has left, `enumerate` says
  `pin_key` on a profile it holds a key for.

To prove the key:

1. The device calls `POST /profiles/{id}/unlock-challenge`, which answers `{challenge, profile}`.
   The challenge is 32 bytes as 64 hex characters, valid for 120 seconds and once, and it is the
   device's only live challenge for that id.
2. The key signs 187 bytes: `"punktfunk-profile-unlock-v1"` ‖ the challenge ‖ the profile id,
   padded with zero bytes to 64 ‖ the device fingerprint ‖ the fingerprint of the host the device
   dialled. It signs the same way as for a seat
   ([`challenge`](/docs/developers/multi-seat-contract/own-account#who-opens-a-persons-seat)).
   `clients/shared/profile-unlock-vectors.json` holds test vectors for both.
3. The host verifies with that profile's key alone. A right proof makes the device present.

A failed proof costs only the device's own limit, and answers `close_lock_key_failed`, or
`close_lock_not_allowed` when the profile has no PIN. A device the console adds drops its keys and
stays until it is signed out; signing it out drops them too.

## A seat host

A seat host reads the box's file, read only, and never takes a PIN or a key proof.

- A Windows seat reads it from `PUNKTFUNK_TRUST_DIR`.
- A Linux seat reads the [trust copy](/docs/developers/multi-seat-contract/linux#the-trust-copy),
  which holds its profile's lock without the PIN. A locked profile's seat gets only the pairing
  records its lock admits, as a person's row does, and the owner's row follows the owner's lock.
  A lock file there that doesn't read gives an empty pairing list.

## The person

A device that a locked profile's list admits now, without asking anything, is that profile's
person, unless the profile is the owner or sits on a person's own account.

With `?as=<id>` the person may call `mgmt_routes::PERSON`, which writes only that profile's own
layer:

- `PUT library/hidden/{id}`
- `PUT library/overrides/games/{id}`
- `PUT library/overrides/sources/{source}`
- `PUT library/scanners/{id}`
- `PUT` and `DELETE session/settings`

A hide or a game entry it adds must name a title the profile's library lists, and a source entry
must name a source that has such a title. Taking one away needs neither. Art picks stay off,
because the host would fetch a pick's URL itself.

| Caller | Answer |
|---|---|
| A device with no `as` | Not let in |
| A device that isn't the person, an open profile, a profile that needs its PIN, or the owner's id | 403 `profile_change_not_allowed` |
| An unknown id | 404 `profile_unknown` |

The host asks on every call. The box's own host decides, or the door on a door. The door passes
the call to the owner's host, which writes the library, with `X-Punktfunk-Person` beside
`X-Punktfunk-Device`. That host honours the header only with its admin token, only on these
routes, only for the profile `as` names and never for the owner, and it needs no pairing record
for the device. No other seat host decides anything here.
