---
title: Host events
description: Every event the host reports, the fields each one carries, and how a script reads them live.
---

The host reports an event when something happens, such as a device connecting or a game exiting. This
page lists every event and the fields it carries, and shows how a script reads them live. To run a
command or call a webhook on an event, see [Events & hooks](/docs/automation#hooks).

## The events

| Event | When | Fields |
|---|---|---|
| `client.connected` / `client.disconnected` | a device connects / goes away | name, fingerprint, plane, preset, profile; `client.disconnected` adds `reason`: `quit`, `timeout` or `error` |
| `session.started` / `session.ended` | a session, one device's picture and sound, starts / ends | session id, client, fingerprint, plane, mode (`3840x2160@120`), HDR, preset, profile. `session.ended` adds a `summary` (duration, codec, bitrate span, frames, bring-up time, and `ended`: `local`, `game_exited`, `host_ended`, `host_error`, `lost`, `stopped_by_operator` or `stolen`), the same shape as `GET /api/v1/session/last` |
| `stream.started` / `stream.stopped` | video starts / stops | mode, HDR, client, fingerprint, launched app, plane, preset, profile |
| `game.launching` | the host is about to start a game; not when a device returns to a game that still runs | app id, title, store, client, fingerprint, plane, preset, profile |
| `game.running` | the game's own process runs, not just its launcher | the same |
| `game.window` | the game's window reaches the screen, often 5–40 s after `game.running`; not on every host (see [below](#reacting-to-a-game-not-a-stream)) | the same, plus the window's `title` and `app_id` |
| `game.exited` | the game has ended, also when the stream ended before it | the same as `game.running`, plus `reason`: `exited` (the player quit or it crashed) or `terminated` (the host closed it, because of [these settings](/docs/when-a-game-ends)) |
| `pairing.pending` | a device that isn't paired asks for access, once per device | name, fingerprint, plane (`native` for a browser too) |
| `pairing.completed` / `pairing.denied` | a pairing is approved / denied | name, fingerprint, plane |
| `access.granted` / `access.changed` | you pick a device's access when pairing / edit it later | device, `grants` bits, `expires_unix` (absent: no expiry) |
| `access.expired` | a streaming device's access runs out | device |
| `access.refused` | a paired device tries to connect with a P-256 key, which the host no longer accepts; once per device until the host restarts | device. It [pairs again](/docs/pairing), after an app update if it needs one |
| `invite.knock` | a device asks to join through a friend invite, once per device and invite | device, `code` (the code the device shows, to compare), `platform`, `invite` (the invite's id) and `knock` (the request's id). The device chooses the name and the platform itself |
| `display.created` / `display.released` | a virtual display is created / kept displays are released | backend and mode / count |
| `library.changed` | the game library changes | `source`: `manual`, a plugin's id, or `box` for the copy of the owner's library that seats on Linux share |
| `downloads.changed` | a game's download changes state, or its files are removed | `app`, `title`, `state`: `queued`, `downloading`, `paused`, `installing`, `done`, `failed`, `cancelled` or `removed` |
| `emulators.changed` | the host installed or removed an emulator | emulator `id` |
| `update.available` | a newer release is found, once per version | version, channel, install kind (`apt`, `windows-installer`, …) |
| `update.applied` | the updated host first starts | `from`, `to` |
| `action.invoked` | a [host power](/docs/host-power) action, **Update host**, **Next monitor** or **Release kept screens** is accepted, or fails | `id` (`power.sleep`, `power.reboot`, `power.shutdown`, `host.restart`, `host.update`, `display.next`, `display.release`), device (absent for the console), `outcome` (`accepted`, or `failed:` and the reason) |
| `plugins.changed` | a plugin registers, restarts or goes away | plugin id |
| `store.changed` | a plugin install or uninstall finished, or a catalog refreshed | nothing: re-read the store |
| `settings.changed` | host settings changed in the console | `ids`: the setting ids |
| `host.started` / `host.stopping` | the host starts / shuts down | version, whether GameStream is on / nothing |
| `host.sleeping` | the computer is about to sleep, whatever asked for it | nothing; a hook can [hold the sleep](/docs/automation#before-the-host-sleeps) |

These fields mean the same in every event:

- `plane` is how the device connects: `native` for a Punktfunk app, `gamestream` for Moonlight, `web`
  for a browser, and `local` for [a game at the desk](#a-game-at-the-desk).
- `preset` is the settings preset the device streams with. It is absent when the device has none, and
  with Moonlight.
- `profile` is who plays (`id` and `display_name`). With Moonlight, that is the owner.

Each event is one JSON object with a rising `seq`, a `ts_ms` timestamp and a `schema` version. Fields
are only ever added, never renamed. An event from a [seat](/docs/several-people) also carries `seat`, the
id of the profile that plays there.

```json
{ "seq": 42, "ts_ms": 1784227449526, "schema": 1,
  "kind": "stream.started",
  "stream": { "mode": "2560x1440@120", "hdr": true,
              "client": "Living Room TV", "fingerprint": "9f86d081…",
              "app": "steam:570", "plane": "native",
              "preset": { "id": "3f9a0c11e2b4", "name": "Docked" } } }
```

## Reacting to a game, not a stream

`stream.stopped` means that the stream ended, and `game.exited` that the game did. A game can go on
after the stream, and a stream can show the desktop without a game. To dim the lights when a game
starts, use `game.running`. To say "ready", use `game.window`: the first start of a Windows game on
Linux can take half a minute until its window shows.

Not every game has a `game.window` event. It needs a Linux or Windows host, and a game that was started
from a Punktfunk app or at the desk. These games have none:

- games started from Moonlight
- in gamescope, games that aren't from Steam
- on KDE Plasma, if KWin doesn't let the host read its window list
- on GNOME, until the Punktfunk extension is loaded

A [hook's command](/docs/automation#commands) reads the game from `PF_EVENT_GAME_TITLE` and
`PF_EVENT_GAME_APP`, and on `game.exited` the reason from `PF_EVENT_REASON`.

## A game at the desk

A game that a Punktfunk app on the host computer starts on the host's own screen
([Play on this device](/docs/play-on-this-device)) has no session and no device. Its
`game.launching`, `game.running`, `game.window` and `game.exited` carry `plane: "local"`,
`client: "desk"` and the owner's `profile`, and no `fingerprint` or `preset`. It causes no `client.*`,
`session.*` or `stream.*` event.

A [hook](/docs/automation#hooks) on a `game.*` event also runs for these games. To run it only at the
desk, filter on the plane `local`. To run it only for streams, filter on `native`, `web` or
`gamestream`. A hook that filters on a `fingerprint` never runs for a game at the desk.

## The event stream

For a shell script, [`punktfunk-host ctl watch`](/docs/host-cli#ctl) prints one JSON object per line and
reconnects by itself. The event is in the object's `data` field:

```sh
punktfunk-host ctl watch --kinds pairing.pending,stream.'*'
```

Lines whose `kind` starts with `ctl.` come from the command itself. `ctl.resync` means that events were
missed, so re-read the state you need. Ignore `ctl.heartbeat`.

To read Server-Sent Events directly, call the management API on the host with its token:

```sh
. ~/.config/punktfunk/mgmt-token   # sets PUNKTFUNK_MGMT_TOKEN
curl -Nk -H "Authorization: Bearer $PUNKTFUNK_MGMT_TOKEN" \
  "https://127.0.0.1:47990/api/v1/events?kinds=pairing.*,stream.*"
```

- Each frame carries `id:` (the `seq`), `event:` (the kind) and `data:` (the event JSON).
- `?kinds=` filters by kind or `domain.*`, comma-separated.
- To continue after a disconnect, send the last `seq` as `Last-Event-ID` or `?since=<seq>`. The host
  keeps the last 1024 events. If yours is older, an `event: dropped` frame comes first: re-read
  `/status`, `/clients` and whatever else you use.
- The stream first replays the events the host still has, then sends `event: live`. Don't act on the
  events before `live`: they happened before you connected.
- At most 32 streams can be open at once. The host answers any more with 503.
