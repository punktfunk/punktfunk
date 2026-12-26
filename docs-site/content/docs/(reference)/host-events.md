---
title: Host events
description: Every event the host publishes, the fields each one carries, and the event stream that scripts and plugins read.
---

Look up an event the host publishes, such as a device connecting or a game exiting, and the
fields it carries, or read the events live from a script. To run a command or call a webhook on an
event, see [Events & hooks](/docs/automation#hooks).

## The events

| Kind | Fires when | Carries |
|---|---|---|
| `client.connected` / `client.disconnected` | a device connects / goes away | name, fingerprint, plane (`native`, `gamestream`, or `web` for a browser), the `profile` it plays as (`id`, `display_name`; on `gamestream`, the owner's); disconnect adds `reason`: `quit`, `timeout` or `error` |
| `session.started` / `session.ended` | a session starts / ends | session id, client, fingerprint, plane, mode (`3840x2160@120`), HDR, `profile`. `session.ended` adds a `summary` (duration, codec, bitrate span, frames, bring-up time, and `ended`: `local`, `game_exited`, `host_ended`, `host_error`, `lost`, `stopped_by_operator` or `stolen`), the same shape as `GET /api/v1/session/last` |
| `stream.started` / `stream.stopped` | video starts / stops | mode, HDR, client, fingerprint, launched app, plane, `profile` |
| `game.launching` | the host is about to start a launched game; not when it picks up one still running | app id, title, store, client, fingerprint, plane, preset, `profile` |
| `game.running` | a launched game's own process runs (not just its launcher) | app id, title, store, client, fingerprint, plane, preset, `profile` |
| `game.window` | the game's window reaches the screen, often 5–40 s after `game.running`; not on every host (see [below](#reacting-to-a-game-not-a-stream)) | the same, plus the window's `title` and `app_id` |
| `game.exited` | a launched game is gone, also when it outlived its stream | the same, plus `reason`: `exited` (the player quit or it crashed) or `terminated` (the host closed it, per [these settings](/docs/when-a-game-ends)) |
| `pairing.pending` | an unpaired device knocks, once per device | name, fingerprint, plane (`native` for a browser too: it pairs into the same store) |
| `pairing.completed` / `pairing.denied` | a pairing is approved / denied | name, fingerprint, plane |
| `access.granted` / `access.changed` | you pick a device's access when pairing / edit it later | device, `grants` bits, `expires_unix` (absent: no expiry) |
| `access.expired` | a streaming device's access runs out | device |
| `invite.knock` | a device asks to be let in through a friend invite, once per device | device, `code` (what the device shows, to compare), `platform`, `invite` and `knock` ids. The name and the platform are what the device says |
| `display.created` / `display.released` | a virtual display is created / kept displays are released | backend and mode / count |
| `library.changed` | the game library changes | `source`: `manual`, the provider id, or `box` when the copy of the owner's library that Linux seats share changes |
| `downloads.changed` | a title's download changes state, or its files are removed | `app`, `title`, `state`: `queued`, `downloading`, `paused`, `installing`, `done`, `failed`, `cancelled` or `removed` |
| `emulators.changed` | a managed emulator is installed or removed | emulator `id` |
| `update.available` | a newer release is found, once per version | version, channel, install kind (`apt`, `windows-installer`, …) |
| `update.applied` | the updated host first starts | `from`, `to` |
| `action.invoked` | a [host power](/docs/host-power) action, **Next monitor** or **Release kept screens** is accepted, or fails | `id` (`power.sleep`, `power.reboot`, `power.shutdown`, `host.restart`, `display.next`, `display.release`), device (absent for the console), `outcome` |
| `plugins.changed` | a plugin registers, restarts or goes away | plugin id |
| `store.changed` | a plugin install or uninstall finished, or a catalog refreshed | nothing: re-read the store |
| `settings.changed` | host settings changed in the console | `ids`: the setting ids |
| `host.started` / `host.stopping` | the host comes up / shuts down | version, whether GameStream is on |
| `host.sleeping` | the machine is about to sleep, whatever asked for it | nothing; a hook can [hold the sleep](/docs/automation#before-the-host-sleeps) |

Each event is one JSON object with a rising `seq`, a `ts_ms` timestamp and a `schema` version.
Fields are only ever added, never renamed. With seats on, an event that a seat's host raised also
carries `seat`: the id of the profile whose seat raised it.

```json
{ "seq": 42, "ts_ms": 1784227449526, "schema": 1,
  "kind": "stream.started",
  "stream": { "mode": "2560x1440@120", "hdr": true,
              "client": "Living Room TV", "fingerprint": "9f86d081…",
              "app": "steam:570", "plane": "native",
              "preset": { "id": "3f9a0c11e2b4", "name": "Docked" } } }
```

The `client.*`, `session.*`, `stream.*` and `game.*` events also carry `preset`: the settings
preset the device streamed with. It is absent when the device used its plain settings, and on
Moonlight. `profile` names who plays (`id`, `display_name`); on Moonlight that is the owner.

## Reacting to a game, not a stream

`stream.stopped` means the stream ended; `game.exited` means the game did. The two differ on a
desktop stream with no game, and when the session outlives its game. To dim the lights, use
`game.running`, which fires when the game's process runs. To say "ready", use `game.window`, which
fires when its window is on screen; on a cold Proton prefix that can be half a minute later.

`game.window` fires only on a Linux or Windows host, for a game started from a Punktfunk app or at
the desk. It doesn't fire for a game started from Moonlight, under gamescope for a game that isn't
from Steam, on KWin without its window-list permission, or on GNOME without the Punktfunk
extension.

[Scripts](/docs/automation#commands) read `PF_EVENT_GAME_TITLE`, `PF_EVENT_GAME_APP` and, on
`game.exited`, `PF_EVENT_REASON`: `exited` when the player quit, `terminated` when the host closed
it. `PF_EVENT_GAME_PLANE` says where the game was started: `local` at the desk.

## A game at the desk

A game that a Punktfunk app on the host machine starts on the host's own screen
([Play on this device](/docs/play-on-this-device)) has no session and no device. Its
`game.launching`, `game.running`, `game.window` and `game.exited` carry `plane: "local"`,
`client: "desk"` and the owner's `profile`, and no `fingerprint` or `preset`. No `client.*`,
`session.*` or `stream.*` event fires for it.

A hook written for streams sees these `game.*` events too. Filter on `plane` to tell them apart
([Events & hooks](/docs/automation#hooks)): `local` for the desk, `native`, `web` or `gamestream`
for a stream. A hook that filters on a `fingerprint` never matches a desk game.

## The event stream

For a shell script, [`punktfunk-host ctl watch`](/docs/host-cli#ctl) prints one JSON object per
line, and resumes and reconnects by itself:

```sh
punktfunk-host ctl watch --kinds pairing.pending,stream.'*'
```

A `{"kind":"ctl.resync"}` line means events were missed: re-read the state you need.

To read Server-Sent Events directly, call the management API on the host with its token:

```sh
. ~/.config/punktfunk/mgmt-token   # sets PUNKTFUNK_MGMT_TOKEN
curl -Nk -H "Authorization: Bearer $PUNKTFUNK_MGMT_TOKEN" \
  "https://127.0.0.1:47990/api/v1/events?kinds=pairing.*,stream.*"
```

- Each frame carries `id:` (the `seq`), `event:` (the kind) and `data:` (the event JSON).
- `?kinds=` filters by kind or `domain.*`, comma-separated.
- Reconnect with `Last-Event-ID` or `?since=<seq>` to replay what you missed from the last ~1024
  events. If they're gone, an `event: dropped` frame comes first: re-read `/status`, `/clients`
  and the rest.
- Without a cursor the stream replays what it holds, then sends `event: live`. Don't act on the
  events before it: they happened before you connected.
- At most 32 streams at once; more get 503.
