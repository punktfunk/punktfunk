---
title: Security updates & support
description: How long Punktfunk gets security fixes, how they reach each install, where fixed flaws are listed, and who makes it.
---

Each Punktfunk release gets security fixes for at least five years. This page says how they reach you
and who stands behind them.

## Support period

Each stable release gets security fixes for at least five years: through December of the fifth
year after the year it came out.

| Released in | Security fixes until at least |
|---|---|
| 2027 | December 2032 |
| 2026 | December 2031 |

A fix goes into the newest release, not into older ones, so an install stays covered by staying
current. Updates are free, including for an app bought in a store. On the stable channel, a
security fix ships as a patch release instead of waiting for the next feature release.

## How fixes reach you

| Install | Update |
|---|---|
| Host | The web console shows a newer release, and on most installs **Update now** installs it. See [Update the host](/docs/updating), which also shows how to [turn the check off](/docs/updating#turn-the-check-off). |
| App from the App Store, Google Play or the Amazon Appstore | The store updates it. |
| Every other app | [Update the app](/docs/update-client) has the steps for each device. |

Every download is signed or ships with a checksum:
[Verifying what you downloaded](https://git.unom.io/unom/punktfunk/src/branch/main/SECURITY.md#verifying-what-you-downloaded).

## Fixed flaws

Each release's notes list its security fixes under **Security**, with what each flaw allowed:
[Releases](https://git.unom.io/unom/punktfunk/releases). Any version older than a release still
has the flaws that release fixed. Updating to the newest release fixes them all.

A fix's severity names the worst thing its flaw allowed:

| Severity | What the flaw allowed |
|---|---|
| Critical | Someone on your network who never paired could control the computer or watch its screen |
| High | A paired device, a plugin, a host you connected to or another program on the computer could do more than you allowed |
| Medium | Someone could stop a stream or the host, or keep you from pairing |
| Low | Nothing on its own. The fix removes a step an attack would need |

Found one yourself? [Report it privately](/docs/security#reporting-a-vulnerability).

## What Punktfunk is built for

Punktfunk streams a computer's desktop and games to your own devices over a network you trust:
your home network, or [a VPN](/docs/away-from-home). It isn't built to face the internet directly.
[Security & safe use](/docs/security) covers what protects a host, what a paired device can do,
and what never to do.

## Remove Punktfunk and its data

| What | How |
|---|---|
| A host, with its identity, paired devices and console password | [Uninstall](/docs/uninstall) |
| An app, and what it leaves behind | [Uninstall the app](/docs/uninstall-client) |
| One paired device | **Devices** in the [web console](/docs/web-console) |

## Component list

Each release carries a list of every component built into it, as a CycloneDX file named
`punktfunk-<version>.cdx.json` on the [releases page](https://git.unom.io/unom/punktfunk/releases).

## Who makes Punktfunk

Punktfunk is made by Enrico Bühler, trading as unom, in Rottweil, Germany. The postal address and
contact are in the [imprint](https://punktfunk.unom.io/legal/imprint).
