---
title: Writing plugins
description: Build a plugin for the host, from an empty folder to a package others can install. Start with a complete library source in four small files.
---

A plugin adds something to a host: games from a launcher, covers, a page in the web console, or an
action when a game starts. It is a small TypeScript package, and
[four files](#a-minimal-library-plugin) are enough for one that works.

Most plugins are **library sources**: they find games and list them. The Steam library is one, and
[its code](https://git.unom.io/unom/punktfunk-plugin-steam) is a good second thing to read. The
[ROM Manager](https://git.unom.io/unom/punktfunk-plugin-rom-manager) also has a page of its own in
the console.

| A plugin can | How |
|---|---|
| List games from a launcher or folder in every client's library | [A minimal library plugin](#a-minimal-library-plugin) |
| Fill in covers and details for games other plugins list | [A source of art and details](/docs/developers/writing-plugins/recipes#a-source-of-art-and-details) |
| Add a page to the console, or a tab to each game's page | [Recipes](/docs/developers/writing-plugins/recipes) |
| List each account's games to the profiles that play as it | [Tell accounts apart](/docs/developers/writing-plugins/recipes#tell-accounts-apart) |
| Do work before a game starts | [Hold a launch](/docs/developers/writing-plugins/recipes#hold-a-launch) |
| Download titles on demand | [Install a title](/docs/developers/writing-plugins/recipes#install-a-title) |
| React to host events | [`definePlugin`](/docs/developers/management-api#typescript-sdk) from `@punktfunk/host` |

## How a plugin runs

A plugin never runs inside the host. A second program, the **plugin runner**
(`punktfunk-scripting`), starts each plugin in a sandbox of its own and restarts it when it crashes.
From there the plugin talks to the host's [management API](/docs/developers/management-api) with a
token of its own.

A plugin also never starts a game. It names a title, and the host builds the command from the
**manifest**, a block in the plugin's `package.json` that says what it may read and run.

```mermaid A plugin's place on the host
graph LR
  RUN[Runner] --> P[Your plugin in a sandbox] -->|own token| API[Host API] --> LIB[Game library]
```

Installed plugins are listed in `<config>/plugins/package.json`. `<config>` is
`~/.config/punktfunk` on Linux and macOS, and `%ProgramData%\punktfunk` on Windows. The runner starts
each one whose name is `@<scope>/plugin-*` or `punktfunk-plugin-*`:

- **Start:** it imports the package's `module` entry, or `main` without one. The default export must
  be a plugin definition.
- **Crash:** it starts the plugin again, after 1 second at first and up to 60 seconds later on. A
  plugin that returns without an error has ended, and isn't started again until the runner is.
- **Stop:** the plugin gets a few seconds to clean up. What it opened with an Effect scope is closed.
- **Logs:** what the plugin writes with `Effect.log` shows on the console's **Troubleshooting** page
  under `plugin:<id>`.

The token opens only [part of the API](/docs/developers/management-api#credentials): the plugin's own
titles and its registration, but not hooks, pairing, the plugin store or a title that runs a shell
command.

### What the sandbox lets in

On every platform a plugin sees its own code, a state folder it can write to, the paths in its
manifest, and the folders the operator allowed. It has no network unless the manifest sets `network`.
The rest depends on the platform:

| | Linux | macOS | Windows |
|---|---|---|---|
| Sandbox | bubblewrap, with its own process list | Seatbelt (`sandbox-exec`) | An AppContainer, `punktfunk.plugin.<id>`, under the `LocalService` account |
| System files it reads | `/usr` | The system's read-only folders | Program Files. User folders are closed |
| Servers on this computer | Only ports the operator allowed | Only allowed ports, though macOS doesn't block every way to `localhost` | None |
| Way to the host | A socket | A socket | A named pipe |

`connect()` from `@punktfunk/host`, and everything in the plugin kit, finds the way to the host by
itself.

## A minimal library plugin

This plugin lists the games of a made-up launcher, `hello`, that keeps them in one JSON file. You
write two functions: one that says whether the launcher is there, and one that returns its games.
`@punktfunk/plugin-kit/library` supplies the rest: the regular sync, watching for changes, the
settings form in the console, and a command line to test with.

You need [Bun](https://bun.sh). The kit is built on [Effect](https://effect.website), a library for
programs that wait on things and can fail. For a first plugin it is enough to wrap your code in
`Effect.sync(() => …)`, or in `Effect.promise(() => …)` when it is `async`.

1. In an empty folder, point the `@punktfunk` scope at unom's registry in `.npmrc`:

   ```ini title=".npmrc"
   @punktfunk:registry=https://git.unom.io/api/packages/unom/npm/
   ```

2. Add the four files below.
3. Run `bun install`.

```json title="package.json"
{
  "name": "@you/plugin-hello",
  "version": "0.1.0",
  "type": "module",
  "module": "./dist/index.js",
  "bin": { "punktfunk-plugin-hello": "./dist/cli.js" },
  "files": ["dist"],
  "scripts": {
    "build": "bun build src/index.ts src/cli.ts --target=bun --outdir dist --external effect --external '@punktfunk/*'",
    "test": "bun test"
  },
  "dependencies": {
    "@punktfunk/host": "^0.6.0",
    "@punktfunk/plugin-kit": "^0.18.0",
    "effect": "4.0.1"
  },
  "punktfunk": {
    "schema": 1,
    "id": "hello",
    "reads": ["~/.local/share/hello"],
    "exec": {
      "play": { "exe": "hello-launcher", "args": ["{game}"], "params": { "game": "id" } }
    }
  }
}
```

```ts title="src/plugin.ts"
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { Effect, Schema } from "effect";
import { defineLibraryPlugin } from "@punktfunk/plugin-kit/library";

const dir = () => path.join(os.homedir(), ".local/share/hello");
const db = () => path.join(dir(), "games.json");

export const plugin = defineLibraryPlugin({
  name: "hello",
  configSchema: Schema.Struct({}),
  detect: () => Effect.sync(() => fs.existsSync(db())),
  scan: () =>
    Effect.sync(() => {
      const games: { id: string; title: string }[] = JSON.parse(fs.readFileSync(db(), "utf8"));
      return games.map((g) => ({
        external_id: g.id,
        title: g.title,
        launch: { kind: "exec", value: "play", args: [{ name: "game", value: g.id }] },
      }));
    }),
  watchDirs: () => [dir()],
});
```

```ts title="src/index.ts"
import { plugin } from "./plugin.js";
export default plugin.def;
```

```ts title="src/cli.ts"
#!/usr/bin/env bun
import { plugin } from "./plugin.js";
await plugin.cli();
```

Keep `@punktfunk/host` in your own `dependencies`, beside the kit. The kit names it only as a peer
dependency, which means that your package has to bring it.

### What happens with it

```mermaid From a scan to a running game
graph LR
  SCAN[Your scan] -->|entries| HOST[Host library] -->|player picks a title| CMD[Host builds the command]
```

1. The kit calls `detect`, and then `scan` if the launcher is there. It does so every 15 minutes, and
   soon after a folder in `watchDirs` changes.
2. The host lists each title under the id `hello:<external_id>`, and every client shows it.
3. When someone starts the title, the host takes the `play` template from the manifest, puts the
   entry's `id` in place of `{game}`, and runs `hello-launcher`.

Two things you may need next:

- **A launcher the host already knows.** Steam, Heroic, Lutris, Epic and others have a `launch` kind
  of their own, so you need no template. The full list is on `LaunchSpec` in
  [`plugin-kit/src/wire.ts`](https://git.unom.io/unom/punktfunk/src/branch/main/plugin-kit/src/wire.ts).
- **A program that starts the game and then exits.** Add `detect: { install_dir }` to the entry, so
  the host can still tell when the game quits.

## Test it

You don't need a host for the first test. Give the plugin a game to find, and run it in its folder:

```sh
mkdir -p ~/.local/share/hello
echo '[{"id": "demo", "title": "Demo Game"}]' > ~/.local/share/hello/games.json

bun src/cli.ts detect           # present / absent
bun src/cli.ts scan --preview   # the entries a sync would send, as JSON
```

Then try it on a Linux host that has the [plugin runner](/docs/plugins#the-plugin-runner-isnt-installed).
Pack the plugin and install the file. `plugins add` restarts the runner:

```sh
bun run build && bun pm pack --destination /tmp/pf-dev
punktfunk-host plugins add /tmp/pf-dev/you-plugin-hello-0.1.0.tgz --allow-public-registry
journalctl --user -u punktfunk-scripting -f
punktfunk-host plugins remove @you/plugin-hello   # when you're done
```

Any package outside the `@punktfunk` scope needs `--allow-public-registry`.

### Keep your title ids

Clients remember a title by its id, so a title whose id changes loses its pins and its saved art.
Before you release a new version, compare the ids on a host that has the previous version installed:

```sh
bun src/cli.ts parity --snapshot before.json   # what the host lists for your source now
bun src/cli.ts parity --compare before.json    # compares your new scan with it
```

The second command exits with an error when anything changed.

## Publish

1. Publish under a scoped name, `@<scope>/plugin-<id>`, to an HTTPS npm registry. The
   first-party repos publish from CI on a `v*` tag with `bun publish`.
2. From the public npm registry, operators can install it by name:
   `punktfunk-host plugins add @<scope>/plugin-<id> --allow-public-registry`. The console shows
   it as **Installed via CLI**.
3. To appear under **Browse** as **Verified**, open a pull request against
   [`punktfunk-plugin-index`](https://git.unom.io/unom/punktfunk-plugin-index): add an entry to
   `v1/index.json` that pins the exact `version` and the registry's `integrity` hash, then run
   `bun run validate`. unom reviews that tarball, and each new version is a new pull request.

### Run your own catalog

A catalog is an `index.json` in the same format, served over HTTPS. Operators add its address under
**Plugins** → **Sources**, and its plugins install without the **Verified** badge.

Sign it, so that a host takes only a list that comes from you. The index repo has the tools:

1. Make a key with `bun run keygen`, or `bun run keygen --alg mldsa65` for a post-quantum one. Give
   operators the public key to enter with the address.
2. After each change, run `bun run sign --key <file>` and publish the signature beside the list, at
   `<url>.sig` or, for an ML-DSA-65 key, `<url>.mldsa65.sig`.

A source without a key shows as **Unsigned**.
