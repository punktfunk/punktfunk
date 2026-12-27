---
title: Manifest and sandbox
description: What a plugin declares in its package.json, what its sandbox can never reach, how the host builds a game's command, and how a plugin asks for more folders and ports.
---

The manifest is a `punktfunk` block in the plugin's `package.json`. It says what the plugin reads,
what it writes and which commands the host may run for it. The
[minimal plugin](/docs/developers/writing-plugins#a-minimal-library-plugin) has a short one. A plugin
without a manifest doesn't start.

Two things are built from it: the plugin's sandbox, and every command the host starts for the plugin.
It ships inside the package, so what a reviewer read is what applies, and a running plugin can't
change it.

Some things a package can't know in advance, such as where someone keeps their ROMs. The plugin asks
for those while it runs, and the operator decides.

```mermaid What the manifest decides
graph LR
  M[Manifest] --> SB[Sandbox]
  M --> EX[Commands the host runs]
  REQ[Plugin asks for more] --> OP[Operator allows] --> SB
```

## Fields

| Field | Meaning |
|---|---|
| `schema` | `1`. Any other value is refused. |
| `id` | The plugin id: `[a-z][a-z0-9-]*`, at most 64 characters. Use the same string as the plugin's `name`. The plugin's token, its state folder and its titles all go by it. |
| `reads` | Folders and files the plugin reads, with everything below them. A missing path is skipped. |
| `files` | Folders of which the plugin reads only the files directly inside. [More below](#a-folder-that-holds-games) |
| `writes` | Folders it also writes. [More below](#folders-it-writes) |
| `network` | `true` to reach the network. |
| `registry` | Windows registry keys it reads, as `HKLM\Software\…` or `HKCU\Software\…`. |
| `exec` | Named command templates that the host may run for this plugin's titles. [More below](#commands-the-host-runs-for-you) |

A path is absolute or starts with `~/`. On Windows it can also start with `%ProgramData%`,
`%ProgramFiles%`, `%ProgramFiles(x86)%` or `%SystemDrive%`, and `~/` means every user profile on the
computer.

### A folder that holds games

A launcher's library folder has a whole game in each folder below it, and the plugin often needs one
small file from each. Use `files` there instead of `reads`. On Windows a `reads` entry changes the
permissions of every file in the tree, which can take minutes. A `files` entry works at once.

One `*` in the path stands for each folder at that place: `%ProgramFiles%/EA Games/*/__Installer` is
the `__Installer` folder of every game, and that of a new game within a minute.

A host older than 0.46 ignores `files`, so also ask for the folder from [`wants`](#wants).

### Folders it writes

On Linux and macOS, a `writes` entry under `/tmp` works at once. Any other entry waits for the
operator: installing the plugin files a request, and the plugin can write there once the operator
allows it. On Windows only the operator can give a plugin write access.

### Registry keys

Name the launcher's own key. The host refuses a key that holds credentials or policy, and any parent
of one. A key under `HKCU` is read in every signed-in account.

## What the sandbox never reaches

No manifest entry and no grant opens these:

| Never | Paths |
|---|---|
| System roots | `/` or a whole drive, the home directory or its parents, `/proc`, `/sys`, `/dev`, `/run` (except `/run/media`), macOS's per-user temp folders under `/var/folders`, and on Windows `C:\Windows` and any whole user profile |
| Keys and the host's own files | `~/.ssh`, `~/.gnupg`, `~/.config/punktfunk` |
| Linux and macOS: a browser profile, keyring or cloud credential, or a parent of one | `~/.mozilla`, `~/.config/google-chrome`, `~/.var/app/org.mozilla.firefox`, `~/.local/share/keyrings`, `~/.aws`, `~/.kube`, `~/Library/Keychains`, `~/Library/Application Support/Firefox` and the like, and so `~/.config`, `~/.local`, `~/.var/app` and `~/Library` whole |
| Windows: the same | A profile's `AppData\Local\Google\Chrome\User Data`, `AppData\Roaming\Microsoft\Protect`, `.aws` and their kind |
| Linux and macOS: `/tmp` itself and what a desktop keeps there | `/tmp/.X11-unix`, `/tmp/tmux-*`, an SSH agent's `/tmp/ssh-*` and the like, and `~/.Xauthority`. A `writes` entry under `/tmp` binds only its own path. |

A plugin also can't write to anything that runs by itself when someone signs in or starts a session,
nor to a folder that contains it. Reading those is fine. Some of them:

| Platform | Never writable |
|---|---|
| Linux | `~/.config/systemd`, `~/.config/autostart`, a compositor's config such as `~/.config/hypr`, `~/.local/bin`, `~/.local/share/applications`, and start-up files such as `~/.bashrc` and `~/.profile` |
| macOS | `~/Library/LaunchAgents`, `~/Library/Preferences`, and the same start-up files |
| Windows | A profile's Start Menu, `AppData\Local\Microsoft\WindowsApps` and the Quick Launch folder |

## Commands the host runs for you

A plugin never starts a game. It lists titles, and the host builds each command from an `exec`
template: a program and its arguments, with a `{param}` where a value goes. The title brings the
values, and no shell is involved.

```json
"exec": {
  "play": {
    "exe": "hello-launcher",
    "args": ["--fullscreen", "{game}"],
    "params": { "game": "id" }
  }
}
```

A title starts this one with
`launch: { kind: "exec", value: "play", args: [{ name: "game", value: "demo" }] }`.

- **`exe`** is a program name that is looked up on `PATH`, or an absolute path. A path has to lie on
  one of this computer's own disks, inside a folder the plugin may read, and outside every `writes`
  entry. It can also be a `{param}` of kind `path`.
- **`cwd`** is the folder to start in. It is optional and follows the same rule.
- **`params`** gives each placeholder a kind, which decides what a value may look like:

| Kind | Accepts |
|---|---|
| `name` | Printable text, up to 128 characters |
| `id` | `[A-Za-z0-9._-]`, up to 128 characters |
| `digits` | ASCII digits, up to 32 |
| `path` | An absolute path inside a folder the plugin reads or writes. A `files` folder doesn't count |
| `args` | Extra arguments, up to 32. The only kind whose value may start with `-`, and the only one a title can give more than once |

When a title's values don't fit, the host leaves that title out of the library.

### Emulator titles

A ROM needs no template, because the host knows the common emulators. The title names one:

```ts
launch: {
  kind: "emulator",
  value: "pcsx2",
  args: [
    { name: "platform", value: "ps2" },
    { name: "file", value: "/mnt/roms/ps2/demo.chd" },
  ],
}
```

- The host starts `file` in its best copy of that emulator, after the emulator's first-run setup and
  with the platform's firmware.
- `file` has to lie inside a folder the plugin may read. `core` is a third, optional argument.
- `GET /api/v1/emulators/catalog` lists the platforms and emulators.
- An emulator title takes no flags of its own. A title that needs some goes through a template.
- To install a missing emulator or RetroArch core, ask with `requestEmulators` or `requestCores` from
  `@punktfunk/plugin-kit`. The operator approves it.
- A plugin that moves saves asks once with `saves: true` on `POST /api/v1/plugin-access/requests`.

## Network

| Host | A plugin with `network: true` reaches | A server on the host computer |
|---|---|---|
| Linux | The internet and the LAN | Only a port the operator allowed, at `127.0.0.1:<port>`. The computer's own LAN address leads back into the plugin's sandbox, not to the computer. |
| macOS | The internet and the LAN | Only a port the operator allowed, at `127.0.0.1:<port>`. macOS doesn't stop every way to `localhost`; see [Security](/docs/security#plugins-run-code-on-your-host). |
| Windows | The internet and the LAN | None: a port request answers `refused:unsupported`. |

Your plugin often doesn't know whether a server it talks to runs on another machine or on the host
itself. `reachServer(url)` from `@punktfunk/plugin-kit` takes care of that. Give it the address the
person typed in, and it returns the address to connect to. If the server runs on the host, it asks the
operator for the port first, and returns `undefined` until they allow it.

Without the kit, send `ports: [8080]` to `POST /api/v1/plugin-access/requests`. Each port comes back
with its address, `127.0.0.1:8080`, and one of `granted`, `pending`, `denied` or `refused:<rule>`. The
host refuses its own ports (47980 to 48010 and the management port), and any port for a plugin without
`network`. When the operator allows a port, the host restarts the plugin.

## Folders you can't know in advance

A package can't know where someone keeps their ROMs or a second Steam library. Who does know decides
how you get at the folder:

| Who knows the folder | Use |
|---|---|
| The launcher, in a file the plugin reads | `wants: (cfg) => [...]` on `defineLibraryPlugin` |
| The launcher, in a plugin without `defineLibraryPlugin` | `requestAccess(paths, reason)` from `@punktfunk/plugin-kit` |
| The operator, such as a folder for saves | A `handedPath()` field in `game` or `config` |

### `wants`

Return every folder you want to read. Before each scan the kit asks the host for the ones the plugin
can't reach, and then scans what it can reach now.

For a library folder with a game in each folder below it, return
`{ path: "D:\\Games\\*", files: true }`: one yes covers the files directly inside every game's folder.
A host older than 0.46 refuses a path with a `*`, so return the game folders themselves beside it.

### A request waits for the operator

Asking changes nothing yet. The operator sees the folder on the library source in the console and
allows it there, or runs `punktfunk-host plugins grant`. The host then restarts the plugin. Don't tell
people to change the runner's service or a folder's permissions by hand.

### `handedPath()`

This is a text field in the plugin's form for a folder. When the operator types one in and saves, that
is the permission: read-only, or also writing with `handedPath({ write: true })`. A folder the plugin
fills in itself gets none.

On Windows a plugin gets a folder it can write to only this way, or with
`punktfunk-host plugins grant <plugin> <dir> --write`. The host refuses every write request that a
plugin makes itself. Program Files and ProgramData stay closed to writing.

### Folders on a network share

On Windows a plugin can't open a network share itself. The host opens it as the person who is signed
in, and marks the answer with `network: true`. Use `folderFor(outcome)` from `@punktfunk/plugin-kit`
on what `requestAccess` returned: it gives you the same functions for a local folder and for a share.
When nobody is signed in or the share doesn't answer, they fail with `FolderUnreachable`. Keep the
last list then, and try again later. The
[kit's README](https://git.unom.io/unom/punktfunk/src/branch/main/plugin-kit#folders) has an example.
