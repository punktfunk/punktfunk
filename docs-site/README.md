# punktfunk-docs

The Punktfunk documentation site: [Fumadocs](https://fumadocs.dev) on
[TanStack Start](https://tanstack.com/start) (Vite + Nitro/bun preset).

Content lives in [`content/docs/`](content/docs) as `.md`/`.mdx`. This site is the source of truth
for user-facing guides and the developer guide; design rationale lives in the internal
punktfunk-planning repo, and READMEs and the marketing site link here instead of restating
anything — see "Where facts live" in [CONTRIBUTING.md](../CONTRIBUTING.md). How to write a page:
[docs/writing.md §4c](../docs/writing.md#4c-docs-pages).

The sidebar has three tabs, one folder each with `"root": true` in its `meta.json`: `(guide)`,
`(reference)` and `developers`. A folder in parentheses is a **group**: it shapes the sidebar but
adds no URL segment, so `(guide)/(install)/ubuntu.mdx` serves `/docs/ubuntu`. Move a page between
groups freely; move it out of a group and its URL changes, so add the old slug to `moved` in
`src/routes/docs/$.tsx`.

A page's `title` and `description` are also its search result and its line in `/llms.txt`, the index
for AI assistants. Both `/llms.txt` and `/sitemap.xml` are built from the pages.

## API reference

`/api` renders the host's **management REST API** as an interactive
[Scalar](https://github.com/scalar/scalar) reference (linked from the top nav, the docs
sidebar, and the landing page). It reads [`public/openapi.json`](public/openapi.json) — a
**snapshot** of the repo's generated spec. Refresh it after a management-API change:

```sh
# from the repo root — regenerate the spec, then copy the snapshot in:
cargo run -p punktfunk-host -- openapi > api/openapi.json
cp api/openapi.json docs-site/public/openapi.json
```

CI keeps the pair honest: the `docs-drift` job fails unless the snapshot is a byte-for-byte copy
of `api/openapi.json`, and the `rust` job regenerates the spec and diffs it against the committed
one — so a management-API change can't publish stale API docs any more, it fails CI until you run
the two commands above.

## Install commands and ports

`src/data/platforms.json` is a byte-identical snapshot of
[`packaging/platforms.json`](../packaging/platforms.json) — the single source for install commands, repo
URLs, port facts and the Sunshine/Apollo/Vibeshine conflict facts. The `<Install platform="…" />`
and `<Ports />` MDX components (`src/components/platforms.tsx`) render from it, so no page restates
a command or a port. It's a snapshot for the same reason as `openapi.json` (the Docker build context
is this directory alone), and the same `docs-drift` job fails unless it matches:

```sh
cp packaging/platforms.json docs-site/src/data/platforms.json   # from the repo root, after editing the canonical file
```

## Diagrams

A `mermaid` fence becomes an inline SVG at build time (`source.config.ts`, rendered by
`beautiful-mermaid`), so a page ships no diagram library and the picture follows light and dark.
The fence's info string is the caption and the accessible name; a fence without one, or one that
does not parse, fails the build.

````md
```mermaid A frame, from the host's GPU to the client's screen
graph LR
  CAP[Capture] --> ENC[Encode] --> TX[Send]
```
````

Flowcharts (`graph LR` / `graph TD`, with `subgraph`) and `sequenceDiagram` lay out well. Keep a
graph to one direction and about 780 px: five short boxes across, or go top-down. A wider one
scrolls. A sequence label longer than the gap between two participants is clipped.

## Screenshots

A picture is a markdown image alone in its paragraph. Its text is the caption under it:

```md
![The console's Devices page: a Steam Deck waits for approval](/img/console-devices.png)
```

The build (`remarkShot` in `source.config.ts`) reads the PNG's size, and pairs `name.png` with
`name.dark.png` when that file exists, so the picture follows the site's theme. A capture holds
two pixels for each CSS pixel, and the page shows it at that size at most. A missing file or a
missing caption fails the build.

Console pictures are not taken by hand. Each one is a story in
[`web/src/stories/Docs.stories.tsx`](../web/src/stories/Docs.stories.tsx), shot in light and dark
from the built Storybook:

```sh
cd web && bun run screenshots:docs   # writes docs-site/public/img/console-*.png
```

For a new picture, add a story there, run the command and name the light file on the page. A scene
shows what the page beside it talks about and nothing else: the reader's own screen at that step.
Rerun the command when the console's look changes.

`client-hosts.png` is the iPhone app's own `02-hosts` scene, from the Simulator, scaled to two
pixels for each CSS pixel:

```sh
SCENES=02-hosts OUT=/tmp/shots clients/apple/tools/screenshots.sh ios   # from the repo root
magick /tmp/shots/iphone-6.9-02-hosts.png -resize 880x -alpha off -strip docs-site/public/img/client-hosts.png
```

## Develop

```sh
bun install
bun run dev        # http://localhost:3001  (docs at /docs)
```

CI gates every change on `bun run build` followed by `bun run lint` (the TypeScript typecheck), in
that order — the build emits the `.source` typegen the typecheck imports. Run both before you push.

## Build & serve

```sh
bun run build
bun run start      # serves .output/ via Bun
```

## Layout

```
source.config.ts          Fumadocs MDX collection (content/docs)
content/docs/             the docs content (.md/.mdx) + meta.json nav
src/
  routes/
    __root.tsx            RootProvider + html shell
    index.tsx            landing page
    docs/$.tsx           catch-all docs renderer (Fumadocs DocsLayout)
    api/index.tsx        Scalar API reference (reads public/openapi.json)
    api/search.ts        Orama search endpoint
    llms[.txt].ts        every page with its description, for AI assistants
    sitemap[.xml].ts     every page's address, for search engines
  lib/source.ts          Fumadocs loader over the generated collection
  lib/layout.shared.tsx  shared nav chrome
  components/mdx.tsx      MDX component map
  styles/app.css          Tailwind 4 + Fumadocs preset
```
