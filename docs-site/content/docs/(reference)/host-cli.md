---
title: Host CLI
description: Every punktfunk-host command and flag you can run by hand, and what each one does.
---

`punktfunk-host` is the host's command in a terminal. You rarely need it: the [web
console](/docs/web-console) and [`host.env`](/docs/configuration) hold the settings. Where a flag
and a `host.env` line set the same thing, the flag wins.

On a Mac, the command is inside the app:
`"/Applications/Punktfunk Host.app/Contents/MacOS/punktfunk-host"`.

| Command | What it does | Platform |
|---|---|---|
| [`serve`](#serve) | Run the host. | all |
| [`ctl`](#ctl) | Control a running host: pairing, devices, sessions, displays, statistics, events. | all |
| [`settings`](#settings) | Change one console setting from a terminal. | all |
| [`plugins`](#plugins) | Install, remove and list plugins, give them folders, turn the plugin runner on. | all |
| [`library`](#library) | Print the [game library](/docs/game-library) as JSON. | all |
| [`detect-conflicts`](#detect-conflicts) | Report other Moonlight-compatible hosts on this computer. | all |
| `openapi` | Print the management API's OpenAPI document. | all |
| [`abr-record`](#abr-record) | Print the record of a session: frames, bitrate, delays. | all |
| [`punktfunk1-host`](#punktfunk1-host) | A small host for tests. | all |
| `--version` | Print the host version. | all |
| [`list-monitors`](#list-monitors) | List the physical monitors by the name the host uses for each. | Linux, macOS |
| [`mirror-test`](#list-monitors) | Capture one of them with no client, to check that capture works. | Linux |
| [`anchor-test`](#list-monitors) | Move the pointer across one of them, to check that it lands on the right monitor. | Linux |
| [`hdr-probe`](#hdr-probe-and-probe-compositor) | Say whether this host can stream 10-bit HDR, and what is missing. | Linux |
| [`probe-compositor`](#hdr-probe-and-probe-compositor) | Exit 0 once the desktop can create a virtual display. | Linux |
| [`hdr-p010-selftest`](#hdr-probe-and-probe-compositor) | Check the graphics card's color conversion for HDR. | Windows |
| [`service`](#service-windows) | Register, control and remove the Windows service. | Windows |
| [`tray`](#tray-windows) | Start or stop the status icon beside the clock. | Windows |
| [`driver`](#driver-windows) | Check or remove the bundled drivers. | Windows |
| [`pad-endpoint`](#pad-endpoint-windows) | Repair the audio device of a virtual DualSense. | Windows |
| [`seats`](#seats-windows) | Turn seats off, or delete their accounts, without the service. | Windows |
| [`hooks`](#hooks-windows) | Let hooks and prep steps run as administrator. | Windows |
| [`web`](#web-windows) | Print the web-console login password. | Windows |

`punktfunk-host --help` prints the common commands. `ctl`, `plugins`, `service`, `tray`, `driver`
and `web` print their usage when run with no arguments. Commands not listed here, such as `spike`,
`input-test` and `zerocopy-probe`, are developer tools.

## `serve`

Runs the host. The installed service runs this command for you.

```sh
punktfunk-host serve
```

| Flag | `host.env` line | Meaning |
|---|---|---|
| `--gamestream` / `--moonlight` | `PUNKTFUNK_GAMESTREAM=1` | Also serve [Moonlight](/docs/moonlight) clients. Only on a network you trust: GameStream pairs over plain HTTP. |
| `--native-port <PORT>` | `PUNKTFUNK_NATIVE_PORT` | UDP port for Punktfunk apps (default `9777`). |
| `--mgmt-bind <IP:PORT>` | `PUNKTFUNK_MGMT_BIND` | Address of the management API (default `0.0.0.0:47990`). With `127.0.0.1:47990` only this computer reaches it, and paired clients can't show your library. |
| `--webtransport` | `PUNKTFUNK_WEBTRANSPORT=1` | Also accept the [browser client](/docs/browser-client) (preview). |
| `--webtransport-port <PORT>` | `PUNKTFUNK_WEBTRANSPORT_PORT` | Its UDP port (default `9778`). |
| `--webtransport-bind <IP>` | `PUNKTFUNK_WEBTRANSPORT_BIND` | Its interface (default: all). |
| `--open` | — | Let devices stream without pairing. Every device that reaches the host can then use it. With the browser client on, the host also needs `PUNKTFUNK_WEBTRANSPORT_ORIGINS`, or it doesn't start. |
| `--no-mdns` | `PUNKTFUNK_MDNS=0` | Don't announce the host on the network. Clients then [add it by its address](/docs/pairing#add-a-host-by-its-address). |
| `--door` | — | You don't pass this flag yourself. The [**Reachable without logging in**](/docs/linux-seats) switch on Linux starts a system service with it. That service answers devices and shows the console while nobody is logged in. Every device that connects gets a [seat](/docs/how-it-works#words-used-here). |
| `--native` | — | Does nothing. The host always serves Punktfunk apps. |

Devices must pair unless you pass `--open`. You start pairing from the web console:
[Pair a device](/docs/pairing).

The management API is the HTTPS interface that the console, `ctl` and the apps use:

- **From the network**, a paired device can read the host's status and library, and do what its
  [access level](/docs/access-levels) allows.
- **From the host itself**, a program with the token in `mgmt-token` can do everything. The host
  writes that file at its first start, into `~/.config/punktfunk`, or `%ProgramData%\punktfunk` on
  Windows.

Every endpoint is in the [API Reference](/api).

## `ctl`

Controls a running host from a terminal on the same computer. It does most of what the
[web console](/docs/web-console) does day to day.

```sh
punktfunk-host ctl pending
punktfunk-host ctl approve 3
```

| Verb | What it does |
|---|---|
| `status` | The host's state, its [fingerprint](/docs/security#remembered-devices), and how many sessions and paired devices it has. |
| `sessions` | The active sessions and any launched game. |
| `summary` | Host version, what is streaming and to which device, how many devices are paired, and other streaming hosts on this computer. |
| `pair status` | Whether the host accepts a PIN now, and whether a Moonlight client waits for one. |
| `pair arm` | Start pairing for a Punktfunk app and print the PIN. `--ttl <s>` sets how long the PIN works and `--expires-in <s>` how long the device's access lasts. `--preset <full\|controller\|view>` sets the access level. `--fingerprint <fp>` accepts only that one device. |
| `pair disarm` | Stop pairing. |
| `pending` | Devices waiting for approval, with the name each one claims and the end of its fingerprint. |
| `approve <ID>` | Let one in. Takes `--name`, `--preset` and `--expires-in`. |
| `deny <ID>` | Refuse one. |
| `pin <PIN> <UNIQUEID> <FP> <PEER_IP>` | Submit a Moonlight client's PIN, with the other three values exactly as `ctl pair status` shows them. |
| `clients` | Paired devices, Moonlight clients included. It marks a pairing that no longer works. |
| `rename <FP> <NAME>` | Name a device. |
| `access <FP> <PRESET>` | Set a device's [access level](/docs/access-levels): `full`, `controller` or `view`. |
| `unpair <FP>` | Remove one device. `unpair --all` removes every device, Moonlight clients included. It asks first, unless you add `--yes`. |
| `stop-session` | Stop the active session. The command waits until the display stops streaming, 5 seconds at most, so you can run `display release` right after it. |
| `end-game` | End launched games that nobody is streaming, for example a game that waits for its device to reconnect. A game in a live session keeps running. So does a game someone plays [on the host itself](/docs/play-on-this-device): end that one from an app or the web console. |
| `launch <ID>` | Start a library title on the host's own screen, with no stream: `launch steam:570`. |
| `display` | The display settings, every display preset, and the virtual displays that are in use or kept. |
| `display preset <ID>` | Switch to a [display preset](/docs/how-it-works#words-used-here). Settings that aren't part of a preset stay, such as which screen is streamed. |
| `display release [SLOT]` | Remove kept displays now, or only the one in `SLOT`. A display that is streaming stays. |
| `stats` | Resolution, codec and bitrate of the live stream. While a capture records, also frame times and lost frames. |
| `stats record start\|stop` | Start or stop the performance capture; `stop` saves it to disk. The web console uses the same capture, so only one runs at a time. |
| `watch` | Host events as they happen, one JSON object per line. `--kinds pairing.pending,stream.*` filters them. `--since <seq>` continues after that event. |
| `console-url` | Print a link that opens the web console already signed in. Details [below](#a-link-that-signs-you-in). |

In `stats`, `target` is the bitrate the encoder aims for. `sent` is what the host really sent, and
it shows only while a capture records. A still screen sends little, so compare the `new` fps with
the `repeated` fps.

For scripts, add `--json` to any verb. The result is `{"v":1,"data":…}`, or
`{"v":1,"error":{"code":…,"message":…}}` when it fails, both on stdout. That format stays the same
between versions. The tables for people can change.

| Exit code | Meaning |
|---|---|
| `0` | Success. |
| `1` | The host refused the request; the message says why. |
| `2` | Usage error. |
| `3` | No host answers, or it never ran on this computer. |
| `4` | The certificate is wrong: another program answers on the management port, so don't retry. With `console-url`, the console didn't prove that it belongs to this host. Right after a seat starts, trying again helps. |

`watch` starts with the next event and reconnects by itself. `--since 0` first prints the past
events the host still has. `watch` adds two lines of its own:

- `{"kind":"ctl.resync"}`: it missed events, so run `ctl status` and `ctl pending` again.
- `{"kind":"ctl.disconnected"}`: it lost the host and is reconnecting.

`ctl` signs in with the host's own `mgmt-token` file, after it has checked the host's certificate.
You can't give it a token on the command line or in the environment.

### A link that signs you in

`ctl console-url` prints a link that opens the web console already signed in. On Linux and macOS it
is a `file://` page. `--open` also opens it. Inside a seat, it opens that player's own console. On
Windows it works only inside a seat.

On the host's own console, `--devices` opens the **Devices** page, and `--invite` opens **Invite a
friend** there. Nothing opens when no console is running, or when the console can't prove that it
belongs to this host. On Linux a notification says so.

## `settings`

```sh
punktfunk-host settings set gamestream true
```

Changes one setting of the console's **Host** page. The host doesn't have to run. Restart it
afterwards to apply the change. The value is `true` or `false`, a number, or text. `null` puts back
the default.

The id is the setting's variable from
[Configuration](/docs/configuration#settings-in-the-web-console) in lower case, without
`PUNKTFUNK_`: `PUNKTFUNK_MAX_FPS` is `max_fps`. Four ids are different:

| Variable | Id |
|---|---|
| `PUNKTFUNK_10BIT` | `ten_bit` |
| `PUNKTFUNK_10BIT_SDR_WIDEN` | `sdr10_widen` |
| `PUNKTFUNK_444` | `chroma_444` |
| `PUNKTFUNK_SEAT_IDLE_STOP_MIN` | `seat_idle_stop` |

No command prints the current values. They are in `host-settings.json` in the host's config
directory, `~/.config/punktfunk` or `%ProgramData%\punktfunk` on Windows.

## `plugins`

`punktfunk-host plugins` does what the console's **Plugins** page does. A plugin is a program that
runs on your host, so read [plugins](/docs/plugins) first.

| Command | What it does |
|---|---|
| `punktfunk-host plugins add <name…>` | Install plugins and restart the runner. A plugin that isn't Punktfunk's own also needs `--allow-public-registry`. |
| `punktfunk-host plugins remove <name…>` | Uninstall plugins, remove their games from the library, and restart the runner. |
| `punktfunk-host plugins list` | List installed plugins and their versions. |
| `punktfunk-host plugins enable` | Enable and start the runner. |
| `punktfunk-host plugins disable` | Stop and disable the runner. |
| `punktfunk-host plugins status` | Show whether the runner is installed, enabled and running. |
| `punktfunk-host plugins grant <plugin> <dir> [--write]` | Let a plugin read a folder. With `--write` it can also change it. |
| `punktfunk-host plugins grant <plugin> 127.0.0.1:<port>` | Let a plugin connect to a server on this computer, on a Linux or macOS host. `revoke` takes it back. |
| `punktfunk-host plugins access` | List what plugins may reach, what they ask for, and what you refused. |
| `punktfunk-host plugins revoke <plugin> <dir>` | Take that access back. |

## `library`

`punktfunk-host library` prints the game library as JSON, the same as `GET /api/v1/library`. Use it
to check whether the host sees your games.

`punktfunk-host library art --clear` deletes the covers the host downloaded and saved.

## `punktfunk1-host`

A small host for tests. It serves Punktfunk apps only, with no Moonlight and no console. Devices
have to pair, and the PIN is in its log at startup.

```sh
punktfunk-host punktfunk1-host --source virtual
```

| Flag | Meaning |
|---|---|
| `--port <N>` | UDP port (default `9777`). |
| `--source <SRC>` | `synthetic` (default, test frames), `synthetic-abr` (frames sized from the live bitrate; no display or GPU needed) or `virtual` (a real virtual display). |
| `--content <SCRIPT>` | What `synthetic-abr` encodes: `steady` (default), `idle-then-motion`, `frame-driven:<fps>`, or `motion-then-still:<fps>` (a minute of motion, then `<fps>` new frames a second among repeats). |
| `--fill <PCT>` | Share of each frame's bit budget `synthetic-abr` fills, 1–100 (default 100). |
| `--recovery-ms <MS>` | How long `synthetic-abr` takes to answer a keyframe request (default 0). |
| `--keyframe-answer <KIND>` | `idr` (default) or `wave:<n>`: answer only every n-th keyframe request with one. |
| `--idr-pct <PCT>` | A keyframe's size as a percent of an ordinary frame (default 1000). |
| `--bringup-ms <MS>` | How long `synthetic-abr` holds its first frame back (default 2500). |
| `--no-ramp` | Don't offer the client a link measurement before the first frame. |
| `--seconds <N>` | Session length for `virtual` and `synthetic-abr` (default 30). |
| `--frames <N>` | Session length for `synthetic` (default 300). |
| `--max-concurrent <N>` | Sessions that stream at once (default 4, `0` = unlimited). The others wait. |
| `--max-sessions <N>` | Exit after N sessions (default `0`, serve forever). |
| `--allow-tofu` | Also accept unpaired clients. Trusted LANs only. |
| `--pairing-pin <PIN>` | Fixed pairing PIN, for test harnesses. A guessable PIN defeats the rate limit. |
| `--idle-timeout-ms <MS>` | How long a client can be silent before it counts as gone (default 8000). |
| `--no-mdns` | Don't announce the host on the network. |

## `service` (Windows)

The installer runs `service install`. You need these only to change an option, or to start, stop
or restart the service by hand. Run them from an **Administrator** prompt.

```powershell
punktfunk-host service install [--gamestream=on|off] [--allow-public-network[=on|off]]
                               [--mgmt-bind=IP:PORT] [--web-bind=ADDR]
punktfunk-host service start | stop | restart | status | uninstall
```

| Subcommand or option | What it does |
|---|---|
| `install` | Registers the auto-start `PunktfunkHost` service, adds the firewall rules, and writes `%ProgramData%\punktfunk\host.env` if missing. Re-run it to change an option. |
| `--gamestream=on\|off` | The GameStream setting, as in the console. |
| `--allow-public-network[=on\|off]` | Also open the ports on networks Windows calls **Public**. By default they are open on Private and Domain networks only. Without this option, the previous choice stays. |
| `--mgmt-bind=IP:PORT` | Sets `PUNKTFUNK_MGMT_BIND` and opens that port. |
| `--web-bind=ADDR` | Sets `PUNKTFUNK_UI_BIND`, the console's address: `127.0.0.1`, `0.0.0.0`, or one of yours. |
| `uninstall` | Stops and deletes the service and its firewall rules. The host stays installed: [Uninstall](/docs/uninstall). |
| `start` / `stop` / `restart` | Start, stop or restart the service. A restart also applies an edit to `host.env`. |
| `status` | Same as `sc query PunktfunkHost`. |

See [Keep the host running](/docs/running-as-a-service) and [Windows host](/docs/windows-host).

## `tray` (Windows)

The tray is the Punktfunk status icon beside the clock. `punktfunk-host tray start` brings it back
after an update or a crash, without signing out. `tray stop` closes it, and `tray status` says
whether it is installed and running.

## `driver` (Windows)

The installer manages the drivers. These commands check the virtual display driver, or remove one
driver without uninstalling the host:

```powershell
punktfunk-host driver check                # does the virtual display driver answer?
punktfunk-host driver uninstall            # the virtual display driver
punktfunk-host driver uninstall --gamepad  # the virtual controller driver
punktfunk-host driver uninstall --audio    # the host's virtual speaker and microphone devices
```

## `pad-endpoint` (Windows)

Run this when the console says **The controller speaker doesn't accept 4-channel audio** and a Steam
update didn't help. It checks the audio device of the virtual DualSense and creates it again if it
refuses four channels. Run both lines as administrator:

```powershell
punktfunk-host pad-endpoint repair
punktfunk-host service restart
```

The host looks at the device only when it starts, so the restart is needed. `--index 1` repairs the
device of the second controller. See [Controller audio](/docs/controller-audio).

## `seats` (Windows)

While the host runs, turn [seats](/docs/windows-seats) off under **Profiles** → **Seats**. That also
stops the seats first. These two commands work without the service, and the uninstaller uses them.
Run them as administrator:

| Command | What it does |
|---|---|
| `punktfunk-host seats off` | Turns seats off. Remote Desktop, its firewall rules and the shared Steam shortcuts go back to how they were before. The seats' accounts stay. |
| `punktfunk-host seats delete-accounts` | Deletes the Windows accounts Punktfunk made for seats, with everything in their user folders, and prints the name of each. |

## `hooks` (Windows)

Run as administrator, `punktfunk-host hooks elevated on` lets hooks and prep steps marked `elevated`
run with the signed-in administrator's full rights. After `punktfunk-host hooks elevated off`, they
don't run at all. The change applies at once. See
[Run as administrator](/docs/automation#run-as-administrator).

## `web` (Windows)

`punktfunk-host web password` prints the password of the [web console](/docs/web-console). Run it as
administrator. You need it after a silent install (winget, `/VERYSILENT`), which shows the password
nowhere else.

It works only until the first sign-in, because the console then keeps only a hash of the password.
To set a new one, see [Forgot or change your password](/docs/forgot-password).

## `abr-record`

Prints the record of a session: what the host sent each second, what the client got, and every
bitrate change. The host writes a record for every session, unless
[`PUNKTFUNK_ABR_RECORD=0`](/docs/configuration#diagnostics) is set.

```sh
punktfunk-host abr-record <FILE>
punktfunk-host abr-record --csv <FILE>
punktfunk-host abr-record --replay <FILE>
```

The first form prints a line per second and a line per change. Rates are in Mbit/s and times in
milliseconds:

```
  time   target     sent frames reported   lost       transit        wait      decode
  0:00.000 rate: 20.0 Mbit/s, set by the host
  0:00     20.0     18.0     54       54      0       0.0/0.0     0.3/0.3    6.1/29.1
  0:01.599 rate: 15.0 Mbit/s, set by the client's controller
  0:01     15.0     18.0     60       60      1       0.0/6.0     0.3/0.3     6.1/6.1
  0:02     15.0     15.0     60       60      0      0.0/84.0     0.3/0.3     6.1/6.1
  0:03.200 session ended
  0:03     15.0      1.5      6        6      0       0.0/0.0     0.3/0.3     6.1/6.1
```

The last three columns show the middle and the worst value of that second:

- `transit` is the way from the host to the client. It counts from the session's first frame, so
  only its change matters.
- `wait` is the time a frame waits for the decoder.
- `decode` is the time the decoder needs.

With [**New Automatic bitrate**](/docs/configuration#what-some-settings-do) on, the record also has
a `decision` line whenever the host changes what it aims for.

`--csv` prints a row for every video frame.

`--replay` shows what **New Automatic bitrate** would decide from the same facts, for a session that
ran without it too. It looks at that one session alone, even if others shared the connection.

The records are `.pfar` files, in a folder per device. They are in
`%ProgramData%\punktfunk\logs\abr` on Windows and in `~/.config/punktfunk/logs/abr` on Linux and
macOS. The oldest are deleted first.

## `list-monitors`

Prints the names of the physical monitors, for `PUNKTFUNK_CAPTURE_MONITOR` when you [stream a real monitor](/docs/stream-a-monitor). On Linux the name is the connector, such as `HDMI-A-1`. On macOS
it is the display number. Run the command on the desktop you want to stream.

```
$ punktfunk-host list-monitors
Kwin:
  HDMI-A-1        1920x1080@60 at +0,+0    scale 1  Dell U2412M  [primary]
  DP-2            2560x1440@144 at +1920,+0  scale 1  ACME 27  [PINNED]
```

The tag at the end is `primary`, `disabled`, `punktfunk virtual display` (one the host created) or
`PINNED` (the monitor you chose to stream).

Two checks for Linux take a name from that list:

```sh
punktfunk-host mirror-test --monitor DP-2 [--seconds N] [--cpu]
punktfunk-host anchor-test --monitor DP-2 [--width W --height H] [--none]
```

`mirror-test` captures the monitor with no client, for 5 seconds unless you set another time. It
reports the first frame, the number of frames and the size. Move the mouse while it runs, because a
still screen gives almost no frames. `--cpu` copies the frames through the processor instead of the
graphics card.

`anchor-test` moves the pointer to the center and the four corners of the monitor, one second apart.
The log line `libei: absolute input maps into this output` names the monitor it reached. `--none`
moves the pointer without choosing a monitor, for comparison. The test needs input through libei,
which GNOME uses. On KDE Plasma, set `PUNKTFUNK_INPUT_BACKEND=libei` for this command.

## `hdr-probe` and `probe-compositor`

Two checks for Linux. They need no client.

```sh
punktfunk-host hdr-probe
punktfunk-host probe-compositor
```

`hdr-probe` says why a stream isn't HDR. It checks:

- on GNOME, whether a monitor is in HDR mode
- whether `punktfunk-gamescope` is there and HDR is on
- whether the graphics card encodes 10-bit HEVC and AV1
- on Hyprland, the capture plugin

Then it gives one result for Punktfunk's own clients and one for Moonlight. It needs the environment
of the host's service: [HDR → Check it](/docs/hdr#check-it) has the command and explains the output.

`probe-compositor` exits 0 once the [compositor](/docs/how-it-works#words-used-here) is ready, so a
script can wait for the desktop. It checks that KWin offers its screencast interface, and that
Hyprland, niri, Umbriel, mango and Aqueous answer on their control sockets. GNOME, gamescope, Sway and the
other wlroots compositors pass once the host finds them.

On Windows, `hdr-p010-selftest` checks how the graphics card converts HDR pictures, with no display
and no session. It prints PASS or FAIL with the largest error:

```powershell
punktfunk-host hdr-p010-selftest 1920x1080 nvidia
```

Both arguments are optional. The first is the size of your stream (default `64x64`). A size with
1080 lines uses another part of the driver, so test that too. The second is for a computer with two
graphics cards: the maker of the one that encodes, `intel`, `nvidia` or `amd`.

## `detect-conflicts`

Lists Sunshine, Apollo and other Moonlight-compatible hosts installed on this computer. For scripts,
it exits **1** when one runs or starts on its own, and **0** otherwise. `serve` makes the same check
at startup.

Running one beside Punktfunk isn't supported, because both need the same ports and the virtual
display. See
[Troubleshooting](/docs/troubleshooting-connect#another-streaming-host-sunshine-apollo--is-installed).

## The client's `punktfunk` command

The computer you play *on* has its own command, `punktfunk`. Its verbs and exit codes are on
[the `punktfunk` CLI](/docs/clients#scripting-the-punktfunk-cli). `punktfunk wake` is on
[Wake on LAN](/docs/wake-on-lan#from-the-command-line).
