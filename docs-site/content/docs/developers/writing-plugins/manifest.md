---
title: Manifest and sandbox
description: What a plugin declares in its package.json, what its sandbox can never reach, how the host builds a game's command, and how a plugin asks for folders and ports it could not know.
---

Declare what your plugin reads, writes and runs, and learn what it can never reach whatever it
declares.

The manifest is a `punktfunk` block in the plugin's `package.json`; the
[minimal plugin](/docs/developers/writing-plugins#a-minimal-library-plugin) has one. It ships inside
the reviewed tarball, so nothing the plugin does at runtime widens it, and a plugin without one
doesn't start. The runner builds the plugin's sandbox from it, and the host builds every command it
starts for the plugin from it. What the package couldn't know in advance, such as where someone
keeps their ROMs, the plugin asks for at runtime, and the operator decides.

```mermaid What the manifest decides
graph LR
  M[Manifest] --> SB[Sandbox]
  M --> EX[Commands the host runs]
  REQ[Plugin asks for a folder or port] --> OP[Operator allows] --> SB
```

## Fields

| Field | Meaning |
|---|---|
| `schema` | `1`. Any other value is refused. |
| `id` | The plugin id: `[a-z][a-z0-9-]*`, at most 64 characters. Use the same string as the plugin's `name`; it keys the plugin's token, state dir and library provider. |
| `reads` | Paths the plugin reads: absolute, `~/`-rooted, or on Windows starting with `%ProgramData%`, `%ProgramFiles%`, `%ProgramFiles(x86)%` or `%SystemDrive%`. A missing path is skipped. On Windows, `~/` names every user profile on the computer. |
| `files` | Folders the plugin reads the files of, and nothing below them. Use it for a folder that holds a game tree: on Windows a `reads` entry updates the permissions of every file below it, and a `files` entry takes effect at once. One `*` component names each folder under it: `%ProgramFiles%/EA Games/*/__Installer` is every game's `__Installer`, and a new game's within a minute. Needs host 0.46 or newer; an older host drops the entry, so also ask for it from `wants`. |
| `writes` | Paths it also writes. On Linux and macOS, one under `/tmp` binds read-write at once. Any other waits for the operator: the host files it as a pending folder request when the plugin is installed, binds it once allowed and leaves it unbound after a no. On Windows only the operator grants a write. |
| `network` | `true` to reach the network. |
| `registry` | Windows registry keys it reads, as `HKLM\Software\…` or `HKCU\Software\…`: a launcher's own key, never one that holds credentials or policy, nor a parent of one. A key under `HKCU`, like a path under `~/`, marks a source that belongs to one account; the host grants it in every signed-in account's hive. |
| `exec` | Named argv templates the host may run for this plugin's titles ([below](#commands-the-host-runs-for-you)). |

## What the sandbox never reaches

No manifest entry and no grant opens these:

| Never | Paths |
|---|---|
| System roots | `/`, the home directory or its parents, `/proc`, `/sys`, `/dev`, `/run` (except `/run/media`), and macOS's per-user temp folders under `/var/folders` |
| Keys and the host's own files | `~/.ssh`, `~/.gnupg`, `~/.config/punktfunk` |
| Linux and macOS: a browser profile, keyring or cloud credential, or a parent of one | `~/.mozilla`, `~/.config/google-chrome`, `~/.var/app/org.mozilla.firefox`, `~/.local/share/keyrings`, `~/.aws`, `~/.kube`, `~/Library/Keychains`, `~/Library/Application Support/Firefox` and the like, and so `~/.config`, `~/.local`, `~/.var/app` and `~/Library` whole |
| Windows: the same | A profile's `AppData\Local\Google\Chrome\User Data`, `AppData\Roaming\Microsoft\Protect`, `.aws` and their kind |
| Linux and macOS: `/tmp` itself and what a desktop keeps there | `/tmp/.X11-unix`, `/tmp/tmux-*`, an SSH agent's `/tmp/ssh-*` and the like, and `~/.Xauthority`. A `writes` entry under `/tmp` binds only its own path. |

A write also never reaches what runs when someone signs in, starts a session or reloads the
compositor, nor a parent of it. On Linux and macOS that is `~/.config/systemd`,
`~/.config/autostart`, `~/.config/hypr`, `~/.local/bin`, `~/.local/share/applications`,
`~/.local/share/gnome-shell`, `~/Library/LaunchAgents`, `~/Library/Preferences` and the shell and X
start-up files such as `~/.bashrc`, `~/.profile` and `~/.xinitrc`; reading them with `reads` is
fine. On Windows it is a profile's Start Menu, `AppData\Local\Microsoft\WindowsApps` and Quick
Launch folders.

## Commands the host runs for you

A plugin never starts a game. It publishes titles, and the host builds each command.

An `exec` template names a program and its arguments with `{param}` placeholders. A title supplies
the values, and the host builds the argv itself. `exe` is a program name looked up on `PATH`, or
an absolute path on this computer's own disks inside the plugin's roots and outside every `writes`
entry; it may be a `{param}` of kind `path`. `cwd` is optional and follows the same rule. Each
parameter declares its kind:

| Kind | Accepts |
|---|---|
| `name` | Printable text, up to 128 characters |
| `id` | `[A-Za-z0-9._-]`, up to 128 characters |
| `digits` | ASCII digits, up to 32 |
| `path` | An absolute path inside the plugin's declared or granted roots |
| `args` | Extra argv elements, up to 32 values. The only kind that may start with `-` or repeat |

No other value may start with `-`. When the plugin publishes a title whose values don't fit, the
host drops that title.

### Emulator titles

A ROM needs no template. `launch: { kind: "emulator", value: "pcsx2", args: [...] }` names a
catalog emulator, with the arguments `platform`, `file` and optionally `core`; `file` must lie
inside the plugin's roots. The host starts `file` in its best copy of that emulator, after the
emulator's first-run setup and with the platform's firmware. An emulator title takes no flags: a
title that needs its own flags goes through a template. `GET /api/v1/emulators/catalog` lists the
platforms and emulators. A plugin that moves saves asks once with `saves: true` on
`POST /api/v1/plugin-access/requests`.

## Network

| Host | A plugin with `network: true` reaches | A server on the host computer |
|---|---|---|
| Linux | The internet and the LAN | Only a port the operator allowed, at `127.0.0.1:<port>`. The computer's own LAN address leads back into the plugin's sandbox, not to the computer. |
| macOS | The internet and the LAN | Only a port the operator allowed, at `127.0.0.1:<port>`. macOS doesn't stop every way to `localhost`; see [Security](/docs/security#plugins-run-code-on-your-host). |
| Windows | The internet and the LAN | None: a port request answers `refused:unsupported`. |

To use a server on the host computer, ask for its TCP port with `ports: [8080]` on
`POST /api/v1/plugin-access/requests`. The answer for each port is `granted`, `pending`, `denied`
or `refused:<rule>`, under the path `127.0.0.1:8080`, which is where the plugin connects once the
operator allows it. The host restarts the plugin on a yes. It refuses its own ports (47980 to 48010
and the management port) and a plugin without `network`.

`@punktfunk/plugin-kit` wraps this as `reachServer(url)`: given the address of a server the person
configured, it answers the address to dial, wherever that server runs, or `undefined` while the
operator hasn't allowed the port yet.

## Folders you can't know in advance

A package can't know where someone keeps their ROMs or a second Steam library.

| Who knows the folder | Use |
|---|---|
| The launcher's own data, read at run time | `wants: (cfg) => [...]` on `defineLibraryPlugin` |
| A plugin without `defineLibraryPlugin` | `requestAccess(paths, reason)` from `@punktfunk/plugin-kit` |
| The operator: a save folder, a config directory | A `handedPath()` field in `game` or `config` |

### `wants`

Before each scan, the kit asks the host for every folder the plugin can't reach, then scans what
it can reach now. Return `{ path, files: true }` for a folder that holds a game tree when its own
files are all you read. For a library folder whose game folders each hold the one file you read,
return the pattern `{ path: "D:\\Games\\*", files: true }` beside the game folders themselves: one
yes covers them all, and a host older than 0.46 refuses the pattern and asks per folder.

### A request waits for the operator

A request only creates a pending row. The operator allows it on the library source in the
console, or with `punktfunk-host plugins grant`, and a grant restarts the plugin. Don't tell users
to widen the runner unit or change permissions by hand.

### `handedPath()`

The console grants each folder the operator adds in a `handedPath()` field when the form saves,
read-only unless the field is `handedPath({ write: true })`. A folder the plugin fills in itself is
never granted that way. On Windows a plugin's own write request is always refused: write access
comes only from the operator, and never inside Program Files or ProgramData.
