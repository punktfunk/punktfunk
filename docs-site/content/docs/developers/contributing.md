---
title: Contributing
description: Get a change merged — talk first, hooks, the local pass, draft pull requests, CI lanes and labels, generated files and the docs rules.
---

Take a change from your clone into `main`: what to agree first, what to run locally, and which CI
lanes a pull request runs at each stage.

```mermaid The way of a change, and what CI runs at each step
graph TD
  IDEA[A feature or design idea] --> TALK[Talk to the maintainer first]
  BUG[A bug, or agreed work] --> WORK[Branch, commit, local pass]
  TALK --> WORK
  WORK --> DRAFT[Draft pull request]
  DRAFT -->|cheap gates| READY[Ready for review]
  READY -->|rust, web, docs lanes| LABEL[A maintainer adds ci labels]
  LABEL -->|platform lanes| MERGE[Merged to main]
```

## Before you write code

| You have | Do this first |
|---|---|
| A new feature or design | Talk it through with the maintainer, on [Discord](https://discord.gg/wzEGg9y45z) or as an idea on [improve unom](https://improve.unom.io/p/punktfunk), before you open an issue or a pull request. The tracker holds bugs and agreed work. |
| A bug | Report it on improve unom, which opens its tracker issue ([Report an issue](/docs/report-an-issue)). |
| A new player-facing setting | Get the maintainer's yes ([docs/settings.md](https://git.unom.io/unom/punktfunk/src/branch/main/docs/settings.md)). |
| A security problem | Email **security@punktfunk.com**. Never open an issue for it. |

## Git hooks

Enable the repo hooks once per clone:

```sh
git config core.hooksPath scripts/git-hooks
```

On commit they format your staged Rust and JavaScript, stage the result, and check the writing rules
(`scripts/ci/check-writing.sh`). If a file has both staged and unstaged edits, the commit stops and
leaves the file alone.

On push they check formatting (rustfmt in the main and driver workspaces, Biome in `web/` and
`plugin-kit/` once you have run `bun install` there), the writing rules, and the repo's rules
for `unsafe` code. Each failure prints the command that fixes it.

## The full local pass

Run [the workspace suite](/docs/developers/testing#the-workspace-suite), then the
[checks for what you touched](/docs/developers/testing#checks-by-area).

The writing check compares your branch with your local `main`. If that is behind, compare with the
remote: `WRITING_BASE=origin/main sh scripts/ci/check-writing.sh`.

## Open a pull request

Pull requests go to [git.unom.io](https://git.unom.io/unom/punktfunk). Sign-up there is closed, so ask
for an account on [Discord](https://discord.gg/wzEGg9y45z) when you have a change to send.

Open the pull request as a draft while you work on it: start its title with `WIP:`. CI is split into
lanes, one per part of the repo, and a lane runs only when your change touches its paths.

| Pull request is | CI runs |
|---|---|
| A draft | The cheap gates: writing style, docs drift and links, the message check, the text census, secret scan, the `bun.nix` check, and the SDK, plugin-kit and Decky checks |
| Ready for review, or labeled `ci:all` | Also `rust`, `rust-arm64`, `web` and `docs-site` |
| Labeled for a platform | Also that [platform lane](#platform-lanes) |
| Merged to `main` | Every `ci.yml` lane; the platform workflows when their own paths change |

- **Marking a pull request ready starts no run by itself.** Push again, or press **Re-run** on the
  latest run in the Actions tab.
- **Adding a label starts the `ci.yml` lanes again, not the platform lanes.** They wait for your next
  push or a re-run.
- **Some checks run on drafts too**, because only their paths decide: the installer smoke test, the
  packaging lint, the setup binary build, the macOS host compile check and the Windows host lint.

### Platform lanes

These are label-only; being ready for review isn't enough. Only someone with write access can add
a label.

| Label | Runs |
|---|---|
| `ci:android` | The Android build; attaches the debug APK to the run as a zip |
| `ci:apple` | The Apple client build and tests |
| `ci:windows-client` | The Windows client |
| `ci:windows-host` | The Windows drivers and the setup test |
| `ci:nix-rust` | The Nix flake |
| `ci:all` | Everything above, plus the ready-for-review lanes |

## Generated files

These are checked in, and CI fails when the committed copy drifts:

| File | Regenerate |
|---|---|
| `include/punktfunk_core.h`, `include/punktfunk_console.h` | `cargo run -p gen-headers` |
| `api/openapi.json` | `cargo run -p punktfunk-host -- openapi > api/openapi.json` |
| `docs-site/public/openapi.json` | `cp api/openapi.json docs-site/public/openapi.json` |
| `sdk/src/gen/punktfunk.ts` | `cd sdk && bun run gen` |
| `docs-site/src/data/platforms.json` | `cp packaging/platforms.json docs-site/src/data/platforms.json` |
| `THIRD-PARTY-NOTICES.txt` (and the clients' copies) | `bash scripts/gen-third-party-notices.sh` |
| `web/bun.nix`, `sdk/bun.nix` | `sh scripts/ci/check-bun-nix.sh --fix` |
| `*.spv` shaders in `pf-zerocopy` and `pf-encode` | `glslangValidator -V <name>.comp -o <name>.spv` |
| Settings table in `configuration.md` | `UPDATE_SETTINGS_DOCS=1 cargo test -p pf-host-config docs_table_is_current` |

A management-API change needs the three OpenAPI rows, and more:
[Changing the API](/docs/developers/management-api#changing-the-api). A `Cargo.lock` change needs
the notices. A new dependency must be permissive; see [Licensing](#licensing).

## Docs

Every user-facing fact has one home, and everything else links to it:

| Surface | Holds | Never holds |
|---|---|---|
| [docs-site](https://docs.punktfunk.unom.io) (`docs-site/content/`) | Every user-facing fact: install, config, features, troubleshooting | Design rationale |
| READMEs | Build notes, traps, and links into the docs | User walkthroughs |
| [punktfunk.unom.io](https://punktfunk.unom.io) (separate repo) | Marketing, downloads, blog | Instructions |

When a change moves a user-facing fact, update the page that owns it in the same pull request. How
to write a page, diagrams included:
[docs/writing.md §4c](https://git.unom.io/unom/punktfunk/src/branch/main/docs/writing.md#4c-docs-pages).

CI checks the textual half:

- `check-docs-drift.sh`: the OpenAPI and `platforms.json` snapshots, the `PUNKTFUNK_*` and
  `PFVD_*` names the docs mention, and the host commands in [Host CLI](/docs/host-cli).
- `check-docs-links.sh`: page links, heading anchors and relative file links.

A new `PUNKTFUNK_*` or `PFVD_*` variable needs a docs mention, or a line in
`scripts/ci/docs-undocumented-env-baseline.txt` in the same commit.

## Writing rules

[docs/writing.md](https://git.unom.io/unom/punktfunk/src/branch/main/docs/writing.md) is the house
style for commits and the pull-request title (§1), the changelog (§2), comments (§3), error messages
(§4) and docs pages (§4c), with a checklist for every pull request (§5).
`scripts/ci/check-writing.sh` enforces the lengths and fails the pull request.

A commit subject is `type(scope): summary`: imperative, at most 72 characters, one change.

## Licensing

Contributions are licensed MIT OR Apache-2.0 (inbound = outbound), copyleft code is never pasted,
and every dependency must be permissive. The terms:
[CONTRIBUTING.md](https://git.unom.io/unom/punktfunk/src/branch/main/CONTRIBUTING.md#licensing-of-contributions-inbound--outbound).
