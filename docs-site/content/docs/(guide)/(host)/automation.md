---
title: Events & hooks
description: Run a command or call a web address when a stream starts, a game exits or a device asks to pair.
---

The host can do something for you when a stream starts, a game exits or a device asks to pair: turn
off notifications, send a message to your phone, switch the TV to HDR or open a
[hotspot for your phone](/docs/wifi-hotspot). You set this up on the console's **Automation** page
with a **hook**: an event on the host, and the command to run when it happens.

## Hooks

This example turns notifications off while you stream, on a Linux host with a GNOME desktop:

1. In the [web console](/docs/web-console), open **Automation** → **Add hook**.
2. Under **When**, choose **Stream started**.
3. Under **Then**, choose **Run a command** and enter
   `gsettings set org.gnome.desktop.notifications show-banners false`.
4. Press **Done**.
5. Add a second hook for **Stream stopped**, with the same command and `true` at the end.
6. Press **Save** and enter the console password.

You can change these parts of a hook:

- **When** can also be a whole group, such as **Any game event**.
- **Call a webhook** under **Then** sends the event to a web address instead of running a command. Use
  it for Home Assistant, or for a service that sends messages to your phone.
- **Only for a specific device or game** limits the hook to one device, profile, game or settings
  preset.

A hook can't stop or change what triggered it. Only a game's start and the computer's sleep can wait
for a hook: see [Hold the launch](#hold-the-launch) and
[Before the host sleeps](#before-the-host-sleeps).

Each profile with [a desktop of its own](/docs/several-people) has its own hooks. Choose the profile at
the top of **Automation**. Your own hooks don't run for games and streams on another profile's desktop.
On [someone's own account](/docs/own-account), only that person can set hooks, in their own console.

### Commands

On Linux and macOS, a command runs in a shell (`sh -c`) as the user that the host runs as. It gets each
field of the event in a variable, and the whole event as JSON on stdin:

```sh
#!/bin/sh
# PF_EVENT_KIND=stream.started  PF_EVENT_STREAM_MODE=2560x1440@120  PF_EVENT_STREAM_HDR=true
# PF_EVENT_STREAM_CLIENT='Living Room TV'  PF_EVENT_STREAM_APP=steam:570  PF_EVENT_JSON='{…}'
[ "$PF_EVENT_KIND" = stream.started ] && makoctl mode -a do-not-disturb
```

The host refuses a script that another account could change. A file that the command names by its full
path, and every folder above that file, has to belong to you or root, and other accounts must not be
able to write to it.

On Windows, a command runs as the person signed in, and not in a shell. Start a script with
`cmd /c C:\Scripts\on-stream.bat` or `powershell -File C:\Scripts\on-stream.ps1`. It gets the same
variables. The path of a file with the event JSON is added as the last argument.

At most 8 hooks run at once. The host skips any more and says so in its log.

### Run as administrator

On Windows, **Run as administrator** gives the command administrator rights without a UAC prompt. The
person signed in has to be an administrator. Allow it once per host, in PowerShell as administrator:

```powershell
punktfunk-host hooks elevated on
```

`punktfunk-host hooks elevated off` takes it back. While it is off, the console can't save such a hook,
and the host skips one that is already in the file.

On Linux, give the script its own sudoers rule. The script has to belong to root, because whoever can
edit it can run anything as root:

```sh
# sudo visudo -f /etc/sudoers.d/punktfunk
me ALL=(root) NOPASSWD: /usr/local/bin/tv-hdr.sh
```

The hook's command is then `sudo -n /usr/local/bin/tv-hdr.sh`. With `-n` it fails at once instead of
waiting for a password.

### Webhooks

The host sends the event as JSON in a POST request, and doesn't follow redirects.

- An address on your home network works, such as
  `http://homeassistant.local:8123/api/webhook/punktfunk`. `localhost` doesn't: use a command for a
  program on the host itself.
- An `https` address needs a certificate from a public authority. The host refuses one you signed
  yourself.

To let the receiver check that a request came from your host, put a secret in a file that only you can
read, and enter its path under **HMAC secret file**. Every request then carries
`X-Punktfunk-Signature: sha256=…`, which the receiver checks like this:

```python
import hmac, hashlib
expected = "sha256=" + hmac.new(secret, body, hashlib.sha256).hexdigest()
ok = hmac.compare_digest(request.headers["X-Punktfunk-Signature"], expected)
```

If the host can't read the secret, it doesn't send the request.

### Hold the launch

A hook on **Game launching** can make the game wait, for example until the TV has changed its mode. Tick
**Hold the launch until this finishes**. The game starts when the command has finished or the webhook
has answered. If that takes longer than **Timeout**, or fails, the game starts anyway. The device shows
its launch screen meanwhile.

Plugins can hold a launch too: see
[Plugin recipes](/docs/developers/writing-plugins/recipes#hold-a-launch).

### Before the host sleeps

A hook on **Host going to sleep** runs before the computer sleeps, whatever put it to sleep: the power
menu, a closed lid, an idle timer or [Sleep host](/docs/host-power) in the app. **Delay sleep until this
finishes** is ticked for you.

On a Linux host, this command ends the stream and releases a screen you
[kept until released](/docs/virtual-displays#keep-alive), each time the host goes to sleep:

```sh
punktfunk-host ctl stop-session && punktfunk-host ctl display release
```

The operating system limits how long the sleep can wait. After that the computer sleeps anyway, and the
hook finishes when it wakes.

| Host | The sleep waits |
|---|---|
| Linux | 5 s. For more, raise `InhibitDelayMaxSec` in `/etc/systemd/logind.conf`. |
| Windows | about 2 s |
| macOS | 30 s |

### Hooks in a file

The console stores your hooks in `~/.config/punktfunk/hooks.json`, or
`%ProgramData%\punktfunk\hooks.json` on Windows. You can edit that file, or `PUT` it to `/api/v1/hooks`.
Changes count from the next event.

```json
{
  "hooks": [
    { "on": "stream.started", "run": "/home/me/.config/punktfunk/scripts/on-stream.sh" },
    { "on": "pairing.pending", "webhook": "http://homeassistant.local:8123/api/webhook/punktfunk" },
    { "on": "game.launching", "filter": { "preset": "Docked" }, "hold": true, "timeout_s": 20,
      "run": "/home/me/.config/punktfunk/scripts/tv-profile.sh" }
  ]
}
```

| Field | Meaning |
|---|---|
| `on` | The name of an [event](/docs/host-events#the-events), such as `stream.started`, or of a group, such as `pairing.*`. Required, with `run`, `webhook` or both. |
| `run` | The command. |
| `webhook` | The web address. |
| `filter` | Runs the hook only if all of these match exactly: `fingerprint` (the device), `client` (the device's name), `plane` (how it connects: `native`, `gamestream`, `web` or `local`), `app` (the game's id), `preset` (its name or id), `profile` (its id). |
| `hold` | `true` makes the launch or the sleep wait. Only for `game.launching` and `host.sleeping`. |
| `timeout_s` | How long a command may run before the host stops it, or how long a launch or sleep waits: 1 to 600 seconds, default 30. |
| `debounce_ms` | The shortest time between two runs of this hook. Default 0. A hook with `hold` ignores it. |
| `disabled` | `true` switches the hook off and keeps it in the list. |
| `elevated` | Windows: runs `run` [as administrator](#run-as-administrator). |
| `hmac_secret_file` | The file with the secret that signs the webhook. |

To choose a device, use `fingerprint`: two devices can have the same name, and names change.
`GET /api/v1/clients` lists the fingerprints.

A game that starts on the host's own screen ([Play on this device](/docs/play-on-this-device)) also
runs your `game.*` hooks. Its `plane` is `local`, and it has no fingerprint. See
[A game at the desk](/docs/host-events#a-game-at-the-desk).

### A hook that doesn't fire

- **No hook runs.** One wrong entry in `hooks.json` turns every hook off. The host's log then says
  `hooks disabled until fixed` and names the problem. To read it, open **Diagnostics** →
  **Troubleshooting** in the console.
- **One hook doesn't run.** The log names a hook by its program or by the address of its webhook, and
  says if the host refused or skipped it. If a `client` filter doesn't match, the log shows the name the
  device really has.

## Commands for one game [#per-app-prepundo]

Some commands belong to one game: a frame rate limit, or HDR on the TV while it runs. These are called
prep steps. Each step has a `do` command that runs before the game starts, and an `undo` command that
runs when the stream ends.

Add `prep` to a [game you added by hand](/docs/game-library#adding-a-game-by-hand) in `library.json`, or
to an entry in GameStream's `apps.json`. The console shows the steps but can't edit them.

```json
{ "id": 2, "title": "Cyberpunk 2077", "cmd": "steam -applaunch 1091500",
  "prep": [
    { "do":   "/home/me/.config/punktfunk/scripts/mode.sh do",
      "undo": "/home/me/.config/punktfunk/scripts/mode.sh undo" }
  ] }
```

This `mode.sh` limits the game to the device's refresh rate with MangoHud, and turns HDR on in KDE
Plasma if the stream has HDR:

```sh
#!/bin/sh
set -eu   # stops if a variable is missing, which also skips the undo
CONF="${XDG_CONFIG_HOME:-$HOME/.config}/MangoHud/MangoHud.conf"
case "${1:-}" in
do)   cp -f "$CONF" "$CONF.pf-bak"
      printf 'fps_limit=%s\n' "$PF_STREAM_REFRESH" >>"$CONF"
      [ "$PF_STREAM_HDR" = 1 ] && kscreen-doctor output.HDMI-A-1.hdr.enable || true ;;
undo) mv -f "$CONF.pf-bak" "$CONF"
      [ "$PF_STREAM_HDR" = 1 ] && kscreen-doctor output.HDMI-A-1.hdr.disable || true ;;
esac
```

- The game waits for each `do`, up to 30 seconds. If a `do` fails, the game still starts, and the step's
  `undo` is skipped.
- The `undo` commands run in reverse order, also when the stream ends in an error.
- A game started at the desk runs no prep steps, because they belong to a stream.
- On Windows, `"elevated": true` runs a step as administrator, once you have
  [allowed it](#run-as-administrator).

Every step gets these variables, and `undo` sees the same values as its `do`:

| Variable | Value |
|---|---|
| `PF_STREAM_WIDTH`, `PF_STREAM_HEIGHT`, `PF_STREAM_REFRESH` | The size and refresh rate of the stream |
| `PF_STREAM_HDR` | `1` with HDR, otherwise `0` |
| `PF_APP_ID` | The game's id, if a Punktfunk app started it |
| `PF_APP_TITLE` | The game's title, if Moonlight started it |
| `PF_PRESET_ID`, `PF_PRESET_NAME` | The settings preset, if the device streams with one |

The device chooses the text in `PF_PRESET_ID` and `PF_PRESET_NAME`. Put them in quotes, and never build
a command from them.

## A game on its own workspace [#a-launch-on-its-own-workspace]

On Hyprland, sway, niri, Umbriel, mango and Aqueous, a game you start from the library opens on an
empty workspace of the streamed screen, not on top of your desktop. When the game ends, the host switches
back. If you reconnect while it runs, you return to the game. On every other desktop, the game opens on
what the screen already shows.

You can change this for a game you added by hand, in `library.json`:

```json
{ "title": "Hades", "on_window": {
    "workspace": "own", "focus": true, "fullscreen": false, "move_to_stream_output": true
} }
```

| Key | Default | What it does |
|---|---|---|
| `workspace` | `own` | `own` opens the game on an empty workspace, `current` on the one the screen shows. `launch_workspace` in `display-settings.json` sets the default for every game. |
| `focus` | `true` | Brings the window to the front. This key also works on Windows. |
| `fullscreen` | `false` | Makes the window full-screen. Most games do this themselves. |
| `move_to_stream_output` | `true` | Moves the window to the streamed screen if it opened on one of your monitors. |

## Scripts and plugins

- [Plugins](/docs/plugins) are ready-made add-ons, for example to
  [hand the host your real controller](/docs/plugin-setup#recipe-full-controller-passthrough-virtualhere).
- A script can read every event live: see [The event stream](/docs/host-events#the-event-stream).
- To write your own, see [Writing plugins](/docs/developers/writing-plugins) and the
  [TypeScript client](/docs/developers/management-api#typescript-sdk). Your host shows the full API at
  [`/api/docs`](/api). A plugin's token can't set hooks or approve devices: a script that does needs the
  [admin token](/docs/developers/management-api#credentials).
