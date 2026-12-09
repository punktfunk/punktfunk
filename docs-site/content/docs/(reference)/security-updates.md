---
title: Security Updates & Support
description: How long Punktfunk gets security fixes, how they reach each install, where fixed flaws are listed, and who makes it.
---

How long Punktfunk gets security fixes, how they reach you, and who stands behind them.

## Support period

Punktfunk gets security fixes for at least five years after a stable release comes out: through
December of the fifth year after that year.

| Released in | Security fixes until at least |
|---|---|
| 2026 | December 2031 |

A fix goes into the newest release, not into older ones. Every release is a free update for every
install and every store copy, so an install stays covered by staying current. Security fixes are
free, and on the stable channel they ship as patch releases instead of waiting for the next
feature release.

## How fixes reach you

| Install | Update |
|---|---|
| Host | The web console shows a newer release, and on most installs **Update now** installs it: [Updating the Host](/docs/updating). [Turn the check off](/docs/updating#turn-the-check-off) there too. |
| App from the App Store or Google Play | The store updates it. |
| Every other app | [Keeping a client up to date](/docs/install-client#keeping-a-client-up-to-date) |

Every download is signed or ships with a checksum:
[Verifying what you downloaded](https://git.unom.io/unom/punktfunk/src/branch/main/SECURITY.md#verifying-what-you-downloaded).

## Fixed flaws

Each release's notes list its security fixes under **Security**, with what each flaw allowed:
[Releases](https://git.unom.io/unom/punktfunk/releases). A version older than a release has the
flaws that release fixed. Updating to the newest release removes them all.

Where a fix names a severity, the word rates the worst thing its flaw allowed:

| Severity | What the flaw allowed |
|---|---|
| Critical | Someone on your network who never paired could control the computer or watch its screen |
| High | A paired device, a plugin, a host you connected to or another program on the computer could do more than you allowed |
| Medium | Someone could stop a stream or the host, or keep you from pairing |
| Low | Nothing on its own. The fix removes a step an attack would need |

Found one yourself? [Report it privately](/docs/security#reporting-a-vulnerability).

## What Punktfunk is built for

Punktfunk streams a computer's desktop and games to your own devices over a network you trust:
your home network, or a VPN. It isn't built to face the internet directly.
[Security & Safe Use](/docs/security) covers what protects a host, what a paired device can do,
and how to harden it.

## Remove Punktfunk and its data

| What | How |
|---|---|
| A host, with its identity, paired devices and console password | [Uninstalling](/docs/uninstall) |
| An app, and what it leaves behind | [Uninstalling a Client](/docs/uninstall-client) |
| One paired device | **Devices** in the [web console](/docs/web-console) |

## Component list

Each release carries a list of every component built into it, as a CycloneDX file named
`punktfunk-<version>.cdx.json` on the [releases page](https://git.unom.io/unom/punktfunk/releases).

## Who makes Punktfunk

Punktfunk is made by Enrico Bühler, trading as unom, in Rottweil, Germany. The postal address and
contact are in the [imprint](https://punktfunk.unom.io/legal/imprint).
