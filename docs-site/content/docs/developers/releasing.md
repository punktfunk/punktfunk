---
title: Releasing
description: For maintainers — how canary and stable builds ship, the steps to cut a stable release, and how the release notes are written.
---

Every push to `main` that touches a platform ships a canary build of it, and a tag ships a stable
release of all of them. This page shows both ways, then the steps a maintainer takes to cut a stable
release. To move a host or a client to another channel, see [Release channels](/docs/channels).

```mermaid Two ways a build ships: a push makes a canary, a tag makes a release
graph TD
  PUSH[Push to main] --> CANARY[Canary build of each touched platform]
  CANARY --> CCH[Canary channels]
  TAG[Tag vX.Y.Z] --> STABLE[Stable build of every platform]
  STABLE --> REL[Stable channels and one Gitea release]
  REL --> ANN[The announce workflow]
  ANN --> FEED[Update manifest, stable branch, Discord]
```

## Canary and stable

| | Canary | Stable |
|---|---|---|
| Built by | A push to `main` that touches a platform's paths | A `vX.Y.Z` tag, every platform |
| Version | One minor ahead of the latest stable tag, plus a per-channel build suffix | The tag |
| Published to | Each platform's canary channel | Each stable channel, plus one [Gitea release](https://git.unom.io/unom/punktfunk/releases) with every artifact |
| Google Play | Open testing (`beta`) and closed testing (`alpha`) | Production at 100% |
| Amazon Appstore | Not published | Submitted for review |
| Meta Horizon Store | `alpha` | `beta`; you move it to production in the Developer Dashboard |
| Apple | TestFlight | TestFlight; the App Store after you submit it |
| Update manifest | Canary manifest, after each Windows host canary | Stable manifest, published by `announce` |

The **update manifest** is the signed file, one per channel, that hosts and apps read to learn about
a newer version. It names:

- the Windows host's installers
- the Mac host's disk image (`macos_host_arm64`)
- the Windows client's installers (`windows_client`, `windows_client_arm64`), with the client's own
  version
- on stable, `notes`: the lead of the release notes, cut out by `scripts/ci/release-lead.py`, which
  the apps show in their update dialog

On canary, the Mac host and the Windows client build in workflows of their own. The manifest names the
newest published build of each, with that build's version. A file the release doesn't have is left out.

**Versions** come from the git tags. `scripts/ci/pf-version.sh` and its PowerShell twin
`pf-version.ps1` derive every one, so nobody bumps a number to move canary: cutting `v0.40.0` moves
the next canary to `0.41.0`. Where a store needs a numeric version (MSIX, the App Store), a `-rc` or
`+meta` suffix is dropped. The Linux and Mac builds get the version as `PUNKTFUNK_BUILD_VERSION`,
which `--version` reports; the Windows packer stamps it into the finished binary.

## Cut a stable release

1. **Prepare the release on a branch** (`release/vX.Y.Z`). One commit, `chore(release): cut X.Y.Z`,
   carries:
   - the `version` in the root `Cargo.toml`, with the four lockfiles that follow it: the root,
     `packaging/windows/drivers`, `crates/host/pf-seat-keeper` and `fuzz`;
   - both OpenAPI copies, whose `info.version` follows the crate version;
   - `docs/releases/vX.Y.Z.md`, `docs/releases/whatsnew/vX.Y.Z.txt`, the `CHANGELOG.md` card and a
     `<release>` entry in `packaging/flatpak/io.unom.punktfunk.metainfo.xml`
     ([Release notes](#release-notes)).

   ```sh
   cargo metadata --offline --format-version 1 >/dev/null
   for d in packaging/windows/drivers fuzz; do
     cargo metadata --offline --format-version 1 --manifest-path "$d/Cargo.toml" >/dev/null
   done
   cargo update --manifest-path crates/host/pf-seat-keeper/Cargo.toml -p pf-seats -p pf-paths
   cargo run -p punktfunk-host --locked -- openapi > api/openapi.json
   cp api/openapi.json docs-site/public/openapi.json
   ```

   If the lockfile moved a dependency, also run `bash scripts/gen-third-party-notices.sh`. With the
   diff open, check that every user-facing change updated its docs page; if `packaging/platforms.json`
   changed, run `bun run sync-platforms` in the website repo too.
2. **Merge it once `main` is green**, the latest `audit` run included: a release never ships a
   dependency with a known advisory. Before you merge, read what landed on `main` since you drafted
   the notes. A late C ABI or API change belongs on the `CHANGELOG.md` card.
3. **Tag the merge commit** with an annotated tag (a headline, a user paragraph, an embedder
   paragraph) and push it:

   ```sh
   git tag -a vX.Y.Z <merge-commit>
   git push origin vX.Y.Z
   ```

4. **Wait for every platform to go green.** Each workflow builds at `X.Y.Z`, publishes to its
   stable channel and attaches its artifact to the one Gitea release, which takes its body from
   `docs/releases/vX.Y.Z.md`.
5. **Announce.** Dispatch the `announce` workflow from `main`, so it posts the notes with every fix
   you made after the tag. It takes two inputs: `tag`, and `authenticode_sha256`, the hash of the
   certificate that signed the Windows installer. Copy the hash from the Windows host's tag run, step
   **Report stable Authenticode identity** (`AUTHENTICODE LEAF SHA-256 FOR ANNOUNCE`). Then
   `announce`, in this order:
   - publishes the stable update manifest, which is when hosts and the Linux and Windows apps learn
     about the release
   - moves the `stable` branch to the tag; SteamOS hosts build from that branch
   - posts the notes to Discord
   - attaches `punktfunk-X.Y.Z-checks.json` to the release, the result of every check on the release
     commit
6. **Finish the stores.** Google Play production needs nothing from you. For Apple, submit the
   TestFlight build for review in App Store Connect. To release on Play in stages, stop a release or
   go back to an older one, use the Play Console or `android-promote.yml`, which is a dry run unless
   you turn `dry_run` off.

### Special cases

| Case | Do |
|---|---|
| Google still reviews the last release | A new production release would replace it and restart the review. Set the repo variable `PLAY_HOLD_PRODUCTION` to `true` before the tag: the build lands on Play's `internal` track. Once the review is done, run `android-promote.yml` with the tag run's versionCode, `to_track` `production`, `from_track` blank and `notes_tag` the tag, then clear the variable. |
| The first stable release of a year | Add its row to **Support period** on [Security updates](/docs/security-updates#support-period), and the same date to the store line in `clients/apple/store/README.md`. |
| An `-rc` tag | It builds like a stable tag, Android to Play production included, and needs its own `docs/releases/whatsnew/<tag>.txt`. `announce` refuses it unless `allow_prerelease` is set, and never puts it in the update feed. |
| A tag needs fixing after the push | Land the fix on `main`, then move the tag with `git tag -f -a vX.Y.Z <commit>` and `git push -f origin refs/tags/vX.Y.Z`. The new tag runs cancel the old ones. |
| A platform's run is missing | Two merges seconds apart can leave the older commit with no run. Dispatch the workflow on that ref; re-running a pull request's run can't publish. `android.yml` and `windows-host.yml` publish only with `publish=true`, and just build without it. |

## Release notes

Write them in the release commit, before the tag. The steps, for a person or a coding agent, are in
the
[write-release-notes skill](https://git.unom.io/unom/punktfunk/src/branch/main/.agents/skills/write-release-notes/SKILL.md),
which starts from `git log` since the previous tag. Voice and shape:
[docs/writing.md §2](https://git.unom.io/unom/punktfunk/src/branch/main/docs/writing.md#2-changelogs).

| File | Reader | Rule |
|---|---|---|
| `docs/releases/vX.Y.Z.md` | People who stream | Becomes the Gitea release body. Everything before the first `##` is the Discord post and the update dialog's notes: 3–8 highlights. |
| `docs/releases/whatsnew/vX.Y.Z.txt` | Play Store | 500 characters at most. The Android tag build fails without it, or with a copy of another release's file. |
| `CHANGELOG.md` card | Embedders, packagers | Version table, Breaking, Knobs. Links to it use the tag, not `main`. |

Ordinary pull requests don't touch `CHANGELOG.md`. A change the reader must act on carries a
`BREAKING CHANGE:` footer, which the skill turns into **Before you update**. To edit the notes after
the tag, change the file on `main` and dispatch `announce` again (it posts to Discord again), or
patch the release body through the Gitea API. Flow and voice in full:
[docs/releases/README.md](https://git.unom.io/unom/punktfunk/src/branch/main/docs/releases/README.md).
