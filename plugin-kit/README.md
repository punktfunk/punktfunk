# @punktfunk/plugin-kit

The framework Punktfunk host plugins are built on. It owns what every plugin shares: lifecycle and
shutdown, config and state files, the library sync loop, the console page, the CLI and logging.
Your plugin is its domain logic. Built on [`@punktfunk/host`](../sdk) and
[Effect](https://effect.website).

## Install

The package is on the unom npm registry. Point the `@punktfunk` scope at it once, in `.npmrc`:

```ini
@punktfunk:registry=https://git.unom.io/api/packages/unom/npm/
```

```sh
bun add @punktfunk/plugin-kit @punktfunk/host effect
```

`effect` and `@punktfunk/host` are peer dependencies; `react` is an optional one for
`@punktfunk/plugin-kit/react`. Declare the SDK yourself: when an older plugin's kit owns the
host's plugins folder, bun places no SDK for yours, and it fails to start.

## Usage

A library source is a scan function; `defineLibraryPlugin` adds the rest:

```ts
import { Effect, Schema } from "effect";
import { defineLibraryPlugin } from "@punktfunk/plugin-kit/library";

export const plugin = defineLibraryPlugin({
  name: "hello",
  configSchema: Schema.Struct({}),
  detect: () => Effect.succeed(true),
  scan: () => Effect.succeed([{ external_id: "1", title: "Hello World" }]),
});

export default plugin.def; // what the runner loads; `plugin.cli()` is the CLI entry
```

An Art & Metadata source fills art and details for games other plugins list. It is its matching
and fetching; `defineMetadataPlugin` reads the library, caches what it found, pushes the result and
serves the console's Choose dialog:

```ts
import { defineMetadataPlugin } from "@punktfunk/plugin-kit/metadata";

export const plugin = defineMetadataPlugin({
  name: "covers",
  configSchema: Schema.Struct({}),
  matching: "search", // "exact" if you only match by entry ids
  offers: { art: ["portrait"] },
  match: (entry) => Effect.succeed({ key: entry.title, label: entry.title }),
  fetch: (match) => Effect.succeed({ art: { portrait: `https://example.com/${match.key}.png` } }),
});
```

Any other plugin uses `definePluginKit({ name, layer, main })`, and `serveUi(...)` for a page in the
web console, a settings form (`config`) or a tab on each library entry's page (`game`, with
`handedPath()` for folders the operator types in).

| Import | Holds |
|---|---|
| `@punktfunk/plugin-kit` | `definePluginKit`, config and cache stores, the sync engine, `serveUi`, `requestAccess`, `folderFor`, the CLI scaffold |
| `@punktfunk/plugin-kit/library` | `defineLibraryPlugin`, parsers for VDF, SQLite and the Windows registry, the parity check |
| `@punktfunk/plugin-kit/metadata` | `defineMetadataPlugin`, the rules for which entries a source looks up |
| `@punktfunk/plugin-kit/wire` | The library wire schemas: `ProviderEntry`, `LaunchSpec` and its launch kinds |
| `@punktfunk/plugin-kit/react` | Browser helpers for a plugin's console page |
| `@punktfunk/plugin-kit/theme.css` | The console's colours for a plugin's page |

## Folders

On a Windows host a plugin can't open a network share, even one the operator granted: the host
opens it as the person signed in on the computer, and marks that outcome `network: true`.
`folderFor(outcome)` gives one `FolderFs` for either kind, so a plugin has one code path. Off
Windows, and for every local folder, it is `node:fs` and never calls the host.

```ts
import { Effect } from "effect";
import { folderFor, FolderUnreachable, requestAccess } from "@punktfunk/plugin-kit";

const scan = (root: string) =>
  Effect.gen(function* () {
    const [outcome] = yield* requestAccess([{ path: root, write: true }], "ROM folders");
    if (outcome?.outcome !== "granted") return undefined;
    const folder = yield* folderFor(outcome);
    return yield* folder.tree(root, 8);
  });
```

Every call is an `Effect` that fails with `FolderUnreachable` (`reason`: `signed_out` or
`offline`; keep the last listing), `FolderMissing`, `FolderDenied`, `FolderConflict` (an appended
file changed size) or `FolderFailed`. `createReadStream` and `createWriteStream` return Node
streams; on a network folder they move 8 MiB at a time, and `{ append: true }` resumes a `.part`
file. Write `x.part` and rename it: nothing makes a write atomic for you.

## Docs

[Writing plugins](https://docs.punktfunk.unom.io/docs/developers/writing-plugins) covers the
manifest, the sandbox, a complete minimal plugin, testing on a host and publishing.
[`punktfunk-plugin-steam`](https://git.unom.io/unom/punktfunk-plugin-steam) and
[`punktfunk-plugin-rom-manager`](https://git.unom.io/unom/punktfunk-plugin-rom-manager) are real
plugins to copy.

## Development

```sh
bun install
bun run check
bun run typecheck
bun test
```

Tag `plugin-kit-vX.Y.Z` (matching `package.json`) to publish.
