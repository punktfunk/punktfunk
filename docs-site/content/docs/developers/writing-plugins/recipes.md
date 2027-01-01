---
title: Plugin recipes
description: What a plugin can do beyond listing games, with the code for each. Settings, a console page, a tab on each game, art and details, work before a launch, and downloads.
---

Each recipe here is one thing a plugin can do: the code you write for it, and what the host does for
you. If you haven't built a plugin yet, start with
[the minimal one](/docs/developers/writing-plugins#a-minimal-library-plugin).

| Need | Use |
|---|---|
| Settings | `configSchema`. The console renders a form from it; the file is `<config>/plugin-state/<id>/config.json` |
| Your own state | `pluginStateDir("<id>")`, writable on every platform |
| Data a desktop app drops for the plugin, on Windows | `pluginIngestDir("<id>")`, an inbox any local account may write. Treat its contents as untrusted |
| A console page | `definePluginKit` with `serveUi({ title, icon, staticDir, api })` |
| A tab on each game's page | `serveUi({ title, game })`: [below](#a-tab-on-each-games-page) |
| Art or details for every game | `defineMetadataPlugin`: [below](#a-source-of-art-and-details) |
| Games that belong to one account of the launcher | `defineLibraryPlugin({ accounts })`: [below](#tell-accounts-apart) |
| A tile that opens the launcher itself | `defineLibraryPlugin({ launchers })`: [below](#open-the-launcher-itself) |
| Work before a game starts | `serveUi({ title, holds })`: [below](#hold-a-launch) |
| Titles that download before they play | `serveUi({ title, install })`: [below](#install-a-title) |
| Reacting to events only | `definePlugin({ name, main: async (pf) => … })` from `@punktfunk/host` |

## Where the code goes

A plugin that isn't a library source is built with `definePluginKit`. Its `main` runs for as long as
the plugin does, and `serveUi` is how the host reaches it. This is the whole frame:

```ts title="src/index.ts"
import { Effect, Layer } from "effect";
import { definePluginKit, serveUi } from "@punktfunk/plugin-kit";

export default definePluginKit({
  name: "game-slots",
  layer: Layer.empty,
  main: Effect.gen(function* () {
    yield* serveUi({ title: "Game slots" /* a recipe from this page goes here */ });
    yield* Effect.never;
  }),
});
```

`Effect.never` keeps the plugin running, because a `main` that returns ends it. The snippets below that
start with `yield*` go inside this `main`. A library source takes most of the same options directly on
`defineLibraryPlugin`.

Export what `definePluginKit` or one of the other `define…` functions returns, never an Effect value of
your own. The runner has its own copy of Effect, and the two don't mix.

## A console page

A plugin can bring a whole web page, which shows in the console's navigation. Build it as a static
site, point `staticDir` at it, and serve its data from `api`. The browser keeps the page in a sandbox
of its own: it has no cookies, no `localStorage` and no `indexedDB`, and it can't reach the console or
another plugin's page.

- The page's address carries its credential in the first path segment, so reach your API with
  relative URLs or through `resolvePluginBase()` from `@punktfunk/plugin-kit/react`, never a
  hand-written `/plugin-ui/<id>/`.
- Keep state in your plugin's backend.
- Don't send `fetch` with `credentials: "include"`.

## A tab on each game's page

Something a plugin keeps for each game, like the files it swaps or a switch, belongs on that game's
page in the console. Pass `game` to `serveUi`. The console draws the form from your schema:

```ts
import { Effect, Schema } from "effect";
import { handedPath, serveUi } from "@punktfunk/plugin-kit";

const Section = Schema.Struct({
  enabled: Schema.Boolean.annotate({ title: "Swap this game's files" }),
  paths: Schema.Array(handedPath({ write: true })).annotate({ title: "Folders" }),
});

yield* serveUi({
  title: "Game slots",
  game: {
    schema: Section,
    load: (entryId) => Effect.succeed(store.get(entryId) ?? { enabled: false, paths: [] }),
    save: (entryId, value) => Effect.sync(() => store.set(entryId, value)),
    status: (entryId) => Effect.succeed([{ level: "info", text: "No slot active." }]),
  },
});
```

- `entryId` is the library id, such as `steam:570` or `custom:<id>`. When `load` returns
  `undefined`, that entry gets no tab.
- `save` receives the value decoded against `schema`; a body that doesn't decode never reaches it.
- `status` returns up to eight short lines, shown above the form.
- A plugin with a `game` section and no `staticDir` gets no entry in the console's navigation.

## A source of art and details

An Art & Metadata source fills covers and details for games other plugins list, the way
[`punktfunk-plugin-steamgriddb`](https://git.unom.io/unom/punktfunk-plugin-steamgriddb) covers every
game. Write how to find a game and what to fetch for it; `defineMetadataPlugin` does the rest:

```ts
import { Effect, Schema } from "effect";
import { defineMetadataPlugin } from "@punktfunk/plugin-kit/metadata";

export const plugin = defineMetadataPlugin({
  name: "covers",
  configSchema: Schema.Struct({}),
  matching: "search",
  offers: { art: ["portrait", "hero"], meta: ["developer"] },
  match: (entry, cfg, pin) =>
    Effect.succeed({ key: pin ?? entry.title, label: entry.title }),
  fetch: (match) =>
    Effect.succeed({ art: { portrait: `https://covers.example/${match.key}.png` } }),
});

export default plugin.def;
```

| Topic | Rule |
|---|---|
| Which games | The kit looks up a game only when it lacks something in `offers`, and never a launcher tile. A game that already has the art keeps it unless the operator ticks **Use for every game**. The games that [a seat keeps of its own](/docs/developers/multi-seat-contract/seat-host#a-profiles-own-titles) are among them, marked `own`. |
| Matching | `entry.ids` holds the ids that the plugin which lists the game knows (`steam`, `gog`, `epic`, `libretro`, `sgdb`). `matching: "exact"` says you match only by those; exact sources rank before `"search"` ones by default. |
| Pins | The operator's **Wrong game?** stores a `key` from your `search`, which reaches `match` as `pin`. |
| Art | An `http(s)` URL. The host fetches and keeps it; anything else is dropped. |
| Failures | Fail with `SourceRateLimited` to stop the round and retry later, or `SourceUnauthorized` to stop it and show the reason in the console. Any other failure skips that game until the next round. |
| Choosing by hand | A game's **Media** tab lists `images(match, kind)` from every source for the slot in hand, or the one image `fetch` found. `lookup <id>` on the plugin's CLI prints what it finds for one game. |
| Search covers | A `search` candidate you return without a `thumb` gets one: its first portrait from `images`, or from `fetch`. Send your own `thumb` to save that lookup. |

Add `"network": true` to the manifest. List the plugin in the catalog's `metadata` category so the
console offers it under **Library** → **Sources** → **Art & Metadata**.

## Tell accounts apart

Several people can be signed in to one launcher on the same host. Report the accounts, and name each
title's. The console then offers them on every profile, and a profile that picked some lists only their
titles:

```ts title="src/plugin.ts"
export const plugin = defineLibraryPlugin({
  name: "hello",
  configSchema: Schema.Struct({}),
  detect: () => Effect.succeed(true),
  accounts: () => Effect.succeed([{ id: "1001", name: "Ann" }, { id: "1002", name: "Ben" }]),
  scan: () =>
    Effect.succeed([
      { external_id: "a", title: "Ann's game", accounts: ["1001"] },
      { external_id: "b", title: "Everyone's game" },
      { external_id: "c", title: "Ben put this away", hidden_by: ["1002"] },
    ]),
});
```

- `id` is the launcher's own stable id. The profile stores it, so it must stay the same when the person
  changes their name.
- A title without `accounts` belongs to every account. Leave it off when you can't tell.
- `hidden_by` names the accounts that hide the title in the launcher. A profile that picked no account
  sees no title that any account hides.
- An id you no longer report counts for nothing. When none of a profile's accounts is left, it sees
  every account's titles again.
- On a [seat](/docs/developers/multi-seat-contract), the plugin runs as the seat's own user and finds
  the launcher that this user signed in to. The seat has no choice of accounts. A title that starts the
  same way as one of the box's shows once, as the box's.

The kit reports the accounts before the titles. A host that can't store accounts answers 404, and the
kit then leaves out every title with a `hidden_by`.

## Open the launcher itself

A tile for the launcher, beside its games, is an entry with `role: "launcher"`:

```ts title="src/plugin.ts"
export const plugin = defineLibraryPlugin({
  name: "heroic",
  configSchema: Schema.Struct({}),
  detect: () => Effect.succeed(true),
  scan: () => Effect.succeed([]),
  launchers: () => [
    {
      external_id: "launcher",
      title: "Heroic",
      role: "launcher",
      icon: "heroic",
      launch: { kind: "launcher_ui", value: "heroic" },
      detect: { process_name: "heroic" },
    },
  ],
});
```

A client covers the stream with the tile's card and **Opening Heroic…** while the launcher opens:

- `icon` names the brand mark on the card. Without it the card shows a name.
- `detect.process_name` is the file name of the launcher's own program, without `.exe`. The card then
  stays until that program has a new window, for up to 60 seconds. Without `detect`, or on a desktop
  that doesn't tell the host its windows, the card stays for about 2.5 seconds.

The host doesn't follow a launcher after that: closing it never ends the session.

## Hold a launch

A plugin that must act before a game starts, like swapping its config files, holds the
`game.launching` stage. The host calls the handler before it starts the game and waits for it:

```mermaid A held launch
sequenceDiagram
  participant C as Client
  participant H as Host
  participant P as Plugin
  C->>H: start a game
  H->>P: game.launching
  P-->>H: done or timed out
  H->>H: starts the game
```

```ts
yield* serveUi({
  title: "Game slots",
  holds: {
    "game.launching": (game) => swapIn(game.app, game.fingerprint, game.preset),
  },
  holdTimeoutMs: 60_000,
});
```

- `game` says what starts and for whom: the app id, store and title, the client with its fingerprint,
  the protocol it uses, the profile, and the preset the device connected with.
- The stage fires only when the host starts the game, not when it picks up one that is already
  running.
- `holdTimeoutMs` is 30 seconds unless you set it, and at most 120 seconds. After that the host starts
  the game anyway and logs which plugin took too long. The handler is interrupted.
- A failure is logged and never blocks the launch. A plugin that is restarting misses the stage.
- The handler runs for every launch on the host, so check that `game.app` is one you care about.
- A library source passes `holds` and `holdTimeoutMs` to `defineLibraryPlugin`, and its handler also
  gets the plugin's config: `(game, cfg) => …`.

## Install a title

A plugin can list titles that aren't on the host yet: a ROM on a server, a game in a store. A player
who starts one waits on the launch screen until the files are there, and then the game starts.

You do three things: mark each such title with `install` in its entry, answer the host's install
requests, and report progress. The host does the rest: the speed and the time left, the console's
Downloads list, and the launch screen on every client.

```mermaid Installing a title on first launch
sequenceDiagram
  participant C as Client
  participant H as Host
  participant P as Plugin
  C->>H: start a missing title
  H->>P: start
  P-->>H: progress until the files are in
  H-->>C: launch screen shows progress
  H->>H: starts the game
```

```ts
import { downloadReporter, serveUi } from "@punktfunk/plugin-kit";

const reporter = yield* downloadReporter("my-plugin");
yield* serveUi({
  title: "My library",
  install: {
    start: ({ externalId }) => startDownload(externalId, reporter),
    pause: ({ externalId }) => pauseDownload(externalId),
    cancel: ({ externalId }) => cancelDownload(externalId),
    uninstall: ({ externalId }) => removeFiles(externalId),
  },
});
// In each entry that isn't on the host yet:
//   install: { state: "missing", size_bytes: 26e9, target: "/mnt/games/my-plugin" }
```

| Handler | Rule |
|---|---|
| `start` | Answers once the download is under way, not when it ends. Resumes a paused download from where it stopped. |
| `pause` | Keeps the partial files. |
| `cancel` | Discards them. |
| `uninstall` | Removes what the plugin downloaded and nothing else. Saves stay. |

When a handler can't do what was asked, fail with `InstallRefused({ message })`. The player or the
operator reads that sentence, for example "Not enough space in /mnt/games: it needs 26 GB and 8 GB is
free."

### Report progress

Call `reporter.set({ externalId, state, doneBytes, totalBytes, phase, error })` on every change, as
often as you like. The reporter sends at most once a second, and repeats the last value every
5 seconds while a title is `queued`, `downloading` or `installing`. If the host hears nothing about a
title for 30 seconds, it counts as stalled, and a launch that waits for it gives up.

When a download is finished or files are removed, send the library again, so that the entry's
`install.state` says what is on disk. `target` must be a folder the plugin may write to. The host
shows its free space.

On a host that doesn't know downloads, `reporter.supported()` turns `false`. Fetch the files in a
[launch hold](#hold-a-launch) there.

### From a library source

Pass the four handlers as `install` to `defineLibraryPlugin`. Each gets the config as its second
argument. Report from `downloads: (reporter, config) => …`, which runs beside the sync. You can report
any title the plugin lists, so a download that the launcher itself started can show up too.
