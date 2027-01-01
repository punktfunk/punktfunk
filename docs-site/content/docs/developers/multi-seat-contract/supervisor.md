---
title: The supervisor
description: The seat supervisor's control channel and commands, the environment it starts a seat host with, and the check that a seat can stream.
---

Learn how the box's host talks to the seat supervisor, and what the supervisor hands each seat
host it starts.

The supervisor is `crates/host/pf-seats`. A platform plugs in through `PlatformBackend`
(`src/backend.rs`), whose doc comments are the backend's half of the contract. The host reads
its half in one place, `pf_paths::seat` (`crates/host/pf-paths/src/seat.rs`).

```mermaid The supervisor between the box's host and its seats
graph LR
  BOX[Box host] -->|requests| SUP[Supervisor]
  SUP -->|starts| SEAT[Seat host]
  BOX -->|"loopback API"| SEAT
```

The box's host sends the supervisor one request at a time over a local channel. The supervisor
starts each seat host with a fixed set of environment variables, and that environment is the
only thing that makes an ordinary host a seat host.

## Where it runs and listens

| | Windows | Linux |
|---|---|---|
| Runs as | The `PunktfunkHost` service, LocalSystem in session 0, beside the console host | The root daemon `punktfunk-seats` (`punktfunk-seats.service`) |
| Endpoint | `\\.\pipe\punktfunk-seats` | `/run/punktfunk/seats.sock`, `0660 root:punktfunk-door` |
| Who may connect | SYSTEM and Administrators. Remote clients are refused. | Root and the `punktfunk` user, judged by the peer's credentials. Once the owner's row is adopted, the owner's uid may also send `install_flatpak`, `remove_flatpak`, `install_emulator` and `remove_emulator`, and nothing else. |
| Ledger | `%ProgramData%\punktfunk\seats\` | `/var/lib/punktfunk-seats/seats/` |
| How long the client waits | 60 s for `list`, 30 min for `enable` with `prepare`, 5 min for anything else | 30 min for a Flatpak or emulator change, 2 s for `sync_library`, 180 s for anything else, and 30 s more for an `unlock` |

## Requests and answers

Each connection carries one request, and the supervisor serves at most eight at once. A
connection past that is closed unanswered.

- **Frame:** a four-byte big-endian length, then JSON, 64 KiB at most.
- **Request:** `{"schema_version": 1, "command": {"type": "<command>", …}}`.
- **Answer:** `{"status": "success", "schema_version": 1, "result": {"kind": "<result>", …}}`, or
  `"status": "error"` with `error: {code, message}`.
- **A refusal from the platform backend** also carries its own code, such as `credential_wrong`,
  as `error.refusal`, and `message` starts with `<refusal>: `. A reader that finds no `refusal`
  field takes the code from the start of `message`.
- **An error a person should read** names a translated message in `error.said`, with the values for
  its placeholders in `error.params`. The box's host shows that message, and `message` is for the
  log.

The types are `Request`, `Command` and `Response` in `crates/host/pf-seats/src/ipc.rs`.

A request carries nothing that proves who sent it: the endpoint decides that by who may connect. On
Linux, a peer that isn't allowed, or a command that this peer may not send, is closed unanswered.

`adopt`, `adopt_user`, `credential` and `unlock` carry an account's password. On Windows the
supervisor stores it encrypted. On Linux it checks the password once and forgets it.

## Commands

| Commands | Where |
|---|---|
| `list`, `create`, `start`, `stop`, `delete`, `doctor`, `seating`, `enable`, `disable` | Both. On Linux `enable` answers like `seating`, and `disable` is refused: seats are on while the daemon runs. |
| `adopt`, `credential` | Windows: [a seat on an existing account](/docs/developers/multi-seat-contract/windows#a-seat-on-an-existing-account) |
| `adopt_owner`, `install_flatpak`, `remove_flatpak`, `install_emulator`, `remove_emulator` | Linux: [the owner's row](/docs/developers/multi-seat-contract/door), box-wide Flatpaks and emulators |
| `sync_library` | Linux: [copy the owner's library now](/docs/developers/multi-seat-contract/linux#the-boxs-library). Elsewhere it answers `synced` with `changed: false`. |
| `pads`, `lend`, `take_back` | Lent controllers, on [Linux](/docs/developers/multi-seat-contract/linux#lent-controllers) and on [Windows](/docs/developers/multi-seat-contract/windows#lent-controllers). Each answers `pads`. |
| `adopt_user`, `unlock`, `unlock_state`, `challenge`, `left`, `sign_out`, `devices` | Linux: [A seat on a person's own account](/docs/developers/multi-seat-contract/own-account) |

## The environment a seat host is started with

The supervisor starts an ordinary `punktfunk-host serve` with the variables below. Don't set them
by hand, and always set them together. At startup the host logs a warning for each one that is
set but ignored.

| Variable | Value | Rule |
|---|---|---|
| `PUNKTFUNK_SEAT_SESSION` | `1` | Marks a seat host. Unset or any other value means the console host. A seat host is never the door: `--door` is ignored on it. |
| `PUNKTFUNK_SEAT_ID` | 32 lowercase hexadecimal characters | Required with `PUNKTFUNK_SEAT_SESSION=1`. If it is missing or malformed, a seat host with `PUNKTFUNK_TRUST_DIR` doesn't start, and any other seat host creates no audio devices. Ignored without `PUNKTFUNK_SEAT_SESSION=1`. |
| `PUNKTFUNK_SEAT_DISPLAY_SLOT` | Windows: `8`–`15` | The seat's display connector. If it is not a number, is out of range, or the [reservation marker](/docs/developers/multi-seat-contract/windows#the-reservation-marker) is absent, the host refuses every virtual-display session. |
| `PUNKTFUNK_TRUST_DIR` | Windows: the box's config directory. Linux: the seat's [trust copy](/docs/developers/multi-seat-contract/linux#the-trust-copy). | The seat reads the box's pairing store, `profiles.json`, per-device display overlays and `seat-defaults.json` from here, read only, and follows their changes. A relative path is ignored. |
| `PUNKTFUNK_PAIRING` | `refused` | Devices pair with the box. A device that asks the seat host for access is refused, and no PIN window opens. A seat host refuses pairing whether or not this is set. |
| `PUNKTFUNK_LIBRARY_DIR` | Windows: the box's config directory. Linux: the seat's trust copy, on every seat except the owner's row. | The seat reads the box's library from here, read only: `library*.json`, `library-metadata/`, the plugin grants and the firmware that plugins staged. On Windows it also reads the plugin manifests its entries launch through, and the managed emulators. The seat writes its play stats to its own `PUNKTFUNK_CONFIG_DIR`, never here. A relative path is ignored. |
| `PUNKTFUNK_SEAT_OWN_ACCOUNT` | `1` on a seat on a person's own account, on Windows and Linux | The host's only sign that it runs as a real person. Unset on a made seat and on the Linux owner's row. |
| `PUNKTFUNK_SEAT_OWNER` | Linux: `1` on the owner's row | This seat host is the owner's own, and also serves the owner and the profiles that share the owner's desktop. |
| `PUNKTFUNK_SEAT_HEADLESS` | Linux: `1`, set by the script `seat-session`, which starts the seat's desktop, and not by the environment file | Changes only the owner's row: it tells that row's host apart from the owner's own host at the desk, so Game Mode belongs to the host in the headless session. |
| `PUNKTFUNK_SEAT_DESK` | Linux: `1`, set by the user unit `punktfunk-seat-desk@.service`, and not by the environment file | The host streams the login that a person has [open at the desk](/docs/developers/multi-seat-contract/own-account#the-monitor-wins) and starts no session of its own. Ignored without `PUNKTFUNK_SEAT_SESSION=1`, and beside `PUNKTFUNK_SEAT_OWNER` or `PUNKTFUNK_SEAT_HEADLESS`. |
| `PUNKTFUNK_SEAT_STEAM` | Windows: the seat's own `steam.exe`, when the box has Steam | A seat starts Steam only from here ([Steam starts as the seat's copy](/docs/developers/multi-seat-contract/windows#steam-starts-as-the-seats-copy)). The supervisor copies the box's Steam client into the seat account's profile at the seat's first start. Until that file exists, the seat's Steam titles don't start. Unset or relative: no Steam on the seat. |

The supervisor also sets these ordinary [host settings](/docs/configuration), so that seats
don't collide. A seat host presents a certificate of its own, and accepts the devices that paired
with the box, each with the access level it has there.

| Variable | The supervisor's value |
|---|---|
| `PUNKTFUNK_CONFIG_DIR` | A per-seat directory. On Linux: the seat home's `.config/punktfunk` on a made seat, `seats/<id>/config` on a person's row, and unset on the owner's row. |
| `PUNKTFUNK_MGMT_BIND` | `127.0.0.1:<per-seat port>` |
| `PUNKTFUNK_NATIVE_PORT` | A per-seat port |
| `PUNKTFUNK_HOST_NAME`, `PUNKTFUNK_GAMESTREAM` | The seat's name, and `0`. Unset on the Linux owner's row. |
| `PUNKTFUNK_MDNS` | `0` |
| `PUNKTFUNK_AUDIO_OUTPUT_MODE` | Windows: `follow_default` |
| `PUNKTFUNK_WEBTRANSPORT` | Linux: `1` while the box's Seat defaults stream to browsers (`browser`), else `0` |
| `PUNKTFUNK_WEBTRANSPORT_PORT`, `PUNKTFUNK_WEBTRANSPORT_ORIGINS` | Linux, with `PUNKTFUNK_WEBTRANSPORT=1`: the seat's browser port (UDP 9783–9786 or 9791–9794), and the box's `browser_origins` when it has any |
| `PUNKTFUNK_MGMT_TOKEN` | Linux: fresh at each start, and written to `seats/hosts/<id>/mgmt-token` so the box's host can reach the seat's loopback API |

## Checking a seat can actually stream

On Windows, the supervisor keeps each seat's Remote Desktop session active. A seat host runs
outside the console session by design, and display activation fails while its session is
inactive.

Before it starts a Windows seat's host, the supervisor runs a one-second gate inside the seat's
own session: `punktfunk-host spike --source virtual` at 1280×720, 60 fps, H.265. The gate
extends the desktop onto its virtual display rather than making it the only display
(`PUNKTFUNK_NO_ISOLATE=1`). A gate that fails or doesn't finish fails the start. The Linux
supervisor runs no such gate.

To run the same check by hand, inside a Windows seat's session:

```
punktfunk-host spike --source virtual --seconds 5
```

It creates a virtual display, captures it, and encodes in the display driver. It exits non-zero
when anything is missing: no driver, no captured frame, no GPU encoder (a software encoder counts
as a failure), or no encoded output. Add `--hdr` to also require the 10-bit path.
