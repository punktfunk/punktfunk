---
title: Writing plugins
description: Build a host plugin with @punktfunk/plugin-kit — how a plugin runs, a minimal library source, testing it with and without a host, and publishing it.
---

Take a plugin from an empty folder to a package anyone can install from the console. Most plugins
are library sources, like [`punktfunk-plugin-steam`](https://git.unom.io/unom/punktfunk-plugin-steam);
[`punktfunk-plugin-rom-manager`](https://git.unom.io/unom/punktfunk-plugin-rom-manager) also has
its own console page.

| A plugin can | How |
|---|---|
| List games from a launcher or folder in every client's library | [A minimal library plugin](#a-minimal-library-plugin) |
| Fill in covers and details for games other plugins list | [A source of art and details](/docs/developers/writing-plugins/recipes#a-source-of-art-and-details) |
| Add a page to the console, or a tab to each game's page | [Recipes](/docs/developers/writing-plugins/recipes) |
| Do work before a game starts | [Hold a launch](/docs/developers/writing-plugins/recipes#hold-a-launch) |
| Download titles on demand | [Install a title](/docs/developers/writing-plugins/recipes#install-a-title) |
| React to host events | `definePlugin` from `@punktfunk/host` |

## How a plugin runs

A plugin is an npm package. The host's plugin runner, `punktfunk-scripting`, starts it in a
sandbox of its own and restarts it when it crashes. The plugin talks to the host's management API
with a token of its own, and the host never runs code the plugin hands it: it builds every command
from the plugin's [manifest](/docs/developers/writing-plugins/manifest).

```mermaid A plugin's place on the host
graph LR
  RUN[Runner] --> P[Your plugin in a sandbox] -->|own token| API[Host API] --> LIB[Game library]
```

The runner starts every package listed in `<config>/plugins/package.json` whose name is
`@<scope>/plugin-*` or `punktfunk-plugin-*`. `<config>` is `~/.config/punktfunk` on Linux and
macOS, and `%ProgramData%\punktfunk` on Windows.

- It imports the package's `module` entry, or `main` without one. The default export must be a
  plugin definition.
- A crash restarts the plugin after a delay that grows from 1 s to 60 s. A clean return ends it.
- On stop, the runner interrupts the plugin's Effect fiber, so scoped finalizers run.
- The plugin's token reaches the [plugin allowlist](/docs/developers/management-api) only: its own
  library titles and registration, but not hooks, pairing, the plugin store or a `command` launch.
- Lines it logs with `Effect.log` show on the console's **Troubleshooting** page under
  `plugin:<id>`.

| | Linux | macOS | Windows |
|---|---|---|---|
| Isolation | One bubblewrap sandbox per plugin, with its own PID namespace | One Seatbelt (`sandbox-exec`) profile per plugin | One AppContainer per plugin, `punktfunk.plugin.<id>`, under the runner's `NT AUTHORITY\LocalService` account |
| Files | `/usr`, its own code, its state dir, the manifest's paths and the operator's grants | The system's read-only folders, its own code, its state dir, the manifest's paths and the operator's grants | Program Files, its own code, its state dir, the manifest's paths and the operator's grants; user profiles are closed |
| Network | None unless the manifest sets `network`; of this computer, only the ports the operator allowed | None unless the manifest sets `network`; of this computer, only the allowed ports, though macOS doesn't block every way to `localhost` | None unless the manifest sets `network`; never this computer's loopback |
| Host API | A socket the runner forwards; `connect()` finds it | A socket the runner forwards; `connect()` finds it | A named pipe per plugin; `connect()` finds it |

## A minimal library plugin

`@punktfunk/plugin-kit/library` supplies everything except the scan: the sync loop, file watching,
the console settings form and the CLI.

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

Declare `@punktfunk/host` yourself, beside the kit: the kit only names it as a peer.

### What happens with it

```mermaid From a scan to a running game
graph LR
  SCAN[Your scan] -->|entries| HOST[Host library] -->|player picks a title| CMD[Host builds the command]
```

- `detect` says whether the launcher is on this machine, and `scan` returns its games. The kit
  syncs every 15 minutes, and a few seconds after a folder in `watchDirs` changes.
- The host lists each title as `hello:<external_id>`.
- The plugin never starts a game. The host builds the command itself, from the `exec` template
  in the manifest and the values the entry supplies.
- Other `launch` kinds cover the common launchers; the table is on `LaunchSpec` in
  [`plugin-kit/src/wire.ts`](https://git.unom.io/unom/punktfunk/src/branch/main/plugin-kit/src/wire.ts).
- If a title's launch hands off to another program and exits, add `detect: { install_dir }` to
  its entry, so the host can still tell when the game quits.

## Test it

Without a host, from your plugin's folder:

```sh
bun src/cli.ts detect           # present / absent
bun src/cli.ts scan --preview   # the entries a sync would send, as JSON
```

On a Linux host, pack the plugin and install the tarball like any plugin. `plugins add` restarts
the runner:

```sh
bun run build && bun pm pack --destination /tmp/pf-dev
punktfunk-host plugins add /tmp/pf-dev/you-plugin-hello-0.1.0.tgz --allow-public-registry
journalctl --user -u punktfunk-scripting -f
punktfunk-host plugins remove @you/plugin-hello   # when you're done
```

Any package outside the `@punktfunk` scope needs `--allow-public-registry`.

Before a release, check that your title ids didn't change: a changed id breaks pins and art caches
on every client. On a host with the previous version installed,
`bun src/cli.ts parity --snapshot before.json` records what the host lists for your source. Then
`bun src/cli.ts parity --compare before.json` diffs your working copy's scan against it and exits
non-zero on any change.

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
4. To run your own catalog, serve an `index.json` in the same format over HTTPS and sign it with
   the index repo's `bun run keygen` and `bun run sign`. An ed25519 signature goes at `<url>.sig`,
   an ML-DSA-65 one (`--alg mldsa65`) at `<url>.mldsa65.sig`. Operators add the catalog under
   **Plugins** → **Sources** with your public key. Its plugins install without the **Verified**
   badge, and a source without a key shows as **Unsigned**.
