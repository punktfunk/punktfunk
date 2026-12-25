---
title: Security & Safe Use
description: What a streaming host exposes, what protects it, and how to keep it on a network you trust.
---

A streaming host hands control of its machine to every device that streams from it. This page
covers what protects it and how to harden it.

> **The short version**
> - **Keep the host on a network you trust** — your LAN, or a VPN that puts client and host on one
>   network. **Don't port-forward it to the internet.** Let a friend in with
>   [an invite](#what-an-invite-exposes).
> - **Anyone who streams drives the machine.** They see the screen and type, click and play as if
>   they sat at it.
> - **Pairing is the boundary.** Keep it required (the default), use a strong console password, and
>   review paired devices now and then.
> - **Leave GameStream (Moonlight) off** unless you need it. It pairs over plain HTTP.
> - **Host on a gaming or dedicated PC**, not on the machine that holds your most sensitive data.

## What a client can do

A paired client's mouse, keyboard, controller and pen input land in your desktop session. It can
alt-tab, open a terminal, read files or change settings — anything the signed-in session can. On
Windows it also sees and answers the secure desktop (UAC prompts, the lock screen), which is what
lets you unlock a headless box. Every remote-access and game-streaming tool works this way; treat
access to a host like handing someone your unlocked keyboard.

## Keep it on a trusted network

Punktfunk isn't built to face the internet directly: it has no login gateway hardened for the
public internet and no protection against floods of traffic (DDoS). To stream from outside, use a
VPN (WireGuard, Tailscale, NetBird, your router's VPN) that puts the client on the host's network.
The VPN then handles authentication against the internet. To let a friend in, send them
[an invite](/docs/friends-over-the-internet); [what it exposes](#what-an-invite-exposes) is below.

A host doesn't announce itself across a VPN, so add it on the device by its VPN address. A device
pairs with the host, not with one of its addresses. The apps for Linux, Windows, Android and Apple
devices check which host answers at the new address: if the device is already paired with it, the
address joins that host's card with no PIN. The app then uses the host's home address at home and
its VPN address away. A device that is new to the host [pairs with a PIN](/docs/pairing#pair-with-a-pin).

The [browser client](/docs/browser-client)'s page is the one piece built to face the internet,
over Tailscale or at a domain with a real certificate. The page holds no keys of its own: each host
still decides what a browser may do. A visitor whose browser isn't paired can see your hosts' names
and ask for access, but only a few requests at a time. They can't wake a host or reach anything
else on your network, and a host admits a request that comes through the page only with a PIN you
show for that device. With its default self-signed certificate, the page refuses browsers from the
internet.

**Windows network profiles.** The installer opens its firewall ports on **Private** and **Domain**
networks only. On a **Public** network, which is what Windows picks for a network it doesn't know,
clients can't connect, and the host logs a warning at startup. If the installer finds your network
set to Public, it offers to make it Private or to open the firewall for Public networks as well;
take the second only for a network you trust. On a laptop you take to other networks, stop the
service when you don't need it.

## What an invite exposes

[An invite](/docs/friends-over-the-internet) lets a friend's device reach the host without a VPN or
a forwarded port. While no invite is open and no invited friend is playing, the host contacts no
invite server, and nothing here applies.

- **Asking is all a link allows.** Whoever holds it can ask to join. Every device waits for you to
  approve it, and until you do, it gets nothing from the host and doesn't learn its address.
- **You approve one device.** The code in the console is made from the certificate that device says
  it holds, and the friend's screen shows the code of the certificate it has. The approval admits
  only a device that proves this very certificate when it connects. Another device can choose the
  same name, but not the same code.
- **The device reaches your host and no other.** The link carries the fingerprint of the
  host's ML-DSA-87 certificate, and the host has to prove it holds that certificate. Neither the
  invite server nor someone who holds the link can pose as your host.
- **You set the access once.** Making an invite takes the console password, and approving a device
  through it gives the access you chose there: **Controller only** until the invite ends, unless you
  picked something else.
- **Your router may let others knock.** While an invite is open, the host keeps its router open
  toward the invite server. Many routers let only that server's packets back in. Others let any
  internet address reach the host's streaming port for that time, as a forwarded port would. The
  host treats those as it treats every device from the internet: an unpaired one gets nothing. For
  that reason a host that runs with `--open` makes no invites.
- **You and your friend learn each other's internet address.** The host learns the friend's when the
  device asks to join; the friend's device learns yours when you approve it.

### If a link leaks

A stranger with the link can ask to join and shows up under **Open invites** as a device you don't
expect. Its name is whatever the stranger typed, so go by the code: approve only the code your
friend sent you. **Deny** turns that device away for as long as the invite lives. **Close** stops
the link for everybody; then make a new invite. The link also tells its holder the host's name and
that certificate's fingerprint. The chat you send it through can read it like any other message.

A forged link can't reach into the hosts an app has saved. The app changes nothing it has saved until
the host has proven the fingerprint in the link, and the join screen shows the name the link gives,
not a saved host's.

### What the invite server learns

You pick the server: Punktfunk's, or [one you run](/docs/run-an-invite-server).

| The server sees | The server never sees |
|---|---|
| The host's public address and port, while an invite is open or an invited friend is playing | The stream, or any key |
| The friend's public address and port, each time they join | The invite's secret |
| A random invite id | Device names and certificate fingerprints: they pass through encrypted with a key from the secret |
| When an invite opened and when a device asked to join | Whether you let the device in |

On a host with seats, the host of the seat a friend plays on also asks the server for its public
address, once per connect. The server answers that packet and keeps nothing of it.

It keeps this in memory only, for 60 seconds after the last message, and writes no address to a
log. An attacker who takes the server over can refuse service and learn which addresses met and
when. They can't read or change a stream, and they can't let anyone into your host.

## What protects you

There are no accounts, and no server of ours decides who gets in. Trust is set up device to device,
then pinned.

| Layer | What it does |
|---|---|
| **PIN pairing** | A new device can't stream until it pairs or you approve it in the console. The host shows a 4-digit PIN, and the SPAKE2 exchange binds both device identities to it. Any attempt uses up the PIN, so an attacker gets one online guess and nothing to crack offline. See [Pairing & Trust](/docs/pairing). |
| **Pinned identities** | Each side stores the other's certificate fingerprint. Reconnects are mutually authenticated, and a changed host fingerprint forces a new pairing. Each side also holds an ML-DSA-87 certificate; once a client has pinned the host's, both sides authenticate with those ([Sessions](/docs/developers/sessions)). |
| **Management API** | A paired device can read status and the library, upload logs, and run the host actions its [access level](/docs/access-levels) allows. Pairing and removing devices need the admin token, and session control the admin token or a plugin's token. Both tokens work only from the host machine. |
| **Web console** | The admin surface. It answers loopback, private and link-local addresses and a Tailscale or NetBird network, and refuses the internet. Anyone who reaches its [port](/docs/ports) can try to sign in. To keep it on the host machine, set `PUNKTFUNK_UI_BIND=127.0.0.1` in `host.env`. The Linux and Windows installers ask; a Mac host opens it to your network. |
| **Console password** | Generated on first start on Linux, SteamOS and macOS (`~/.config/punktfunk/web-password`); chosen or generated by the Windows installer and readable only by Administrators and SYSTEM. After the first sign-in only an argon2id hash is kept, and wrong guesses are rate-limited per address. See [Forgot your Password?](/docs/forgot-password). |
| **Shared clipboard** | Off on the host until an operator turns it on, and a per-host switch on each client. See [Shared clipboard](/docs/clipboard). |

### Pairing policy: open hosts and trust-on-first-use

`serve --open` turns required pairing off: the host advertises `pair=optional` and accepts unpaired
clients. Clients then offer **trust-on-first-use** (TOFU): the first connect shows the host's
fingerprint, you compare it with the one the host logs at startup, and the client pins it. TOFU
can't catch an impostor on that first connect; PIN pairing can. Clients never connect this way to
a host that requires pairing, to one typed in by hand, or to one whose policy is unknown.

**Request access** proves less than a PIN. Approving a request admits the device to the host, but
nothing proves to the device that it reached your host: it trusts the fingerprint it found on the
network or in a link. A host added by its address has no fingerprint to check, so clients offer
it the PIN only.
The **device code** closes that gap: the waiting device and the console show the same code only
when the request in your console came straight from that device. If the codes differ, deny the
request. Where a device shows no code, a PIN is the way to be sure of the host.

### GameStream / Moonlight compatibility is the weak-crypto path

To serve stock [Moonlight](/docs/moonlight) clients, the host can also speak GameStream. That part
of the host doesn't get the protections above: it pairs over plain HTTP, and a client that doesn't
take the newer control encryption falls back to a legacy scheme that can reuse GCM nonces. An
attacker on your network could intercept a pairing or recover input. The host logs a warning
whenever GameStream is on.

GameStream is off on every install. Turn it on or off with **GameStream** in **Host**,
then **Restart Punktfunk**. If the setting shows as locked, something outside the console sets it.
Remove it there:

| Set by | Remove it |
|---|---|
| `PUNKTFUNK_GAMESTREAM=1` in `host.env` | Delete the line. |
| `serve --gamestream` in a unit drop-in or `PUNKTFUNK_HOST_CMD` | Drop the flag. See [What the unit starts](/docs/running-as-a-service#what-the-unit-starts). |
| The SteamOS installer's `--gamestream`, on an older install | Update the host; the update moves it into the console setting. |
| NixOS | `services.punktfunk.host.gamestream = false;` — this also closes the GameStream ports. |

If you need Moonlight, pair it on a network you trust — not one you share with strangers.

## Choosing which machine to host on

Hardening limits what an attacker can do; the machine you pick limits what they get.

### The Windows host runs as SYSTEM

To capture the secure desktop and stream with nobody signed in, the Windows service runs as
**`LocalSystem`**, as Sunshine and Apollo do. A compromised host, or a device you shouldn't have
paired, gets that level. What limits the damage:

- **User-mode drivers.** The virtual display, both virtual gamepad drivers, the virtual pointer and
  the virtual touchpad are UMDF drivers, so a driver bug stays in a restricted service account.
  The audio endpoints are instances of Steam's signed streaming-audio drivers; Punktfunk ships no
  kernel-mode driver.
- **Sealed channels.** The frame ring and the gamepad and touchpad channels pass between the host
  and its drivers as duplicated handles to unnamed objects, so no other local process can open them
  by name.
- **Locked secrets.** The management token, the host identity key and the console password are
  readable by Administrators and SYSTEM only.

The web console runs as `LocalSystem` too, so a flaw in it would give an attacker that level. It
already refuses the internet, and `PUNKTFUNK_UI_BIND=127.0.0.1` keeps it on the host machine
([above](#what-protects-you)).

None of this stops an attacker who is already an administrator — they own the machine anyway. A
virtual display is also a real monitor: any process in your session can capture it like a physical
one. The host streams the composed desktop, so a window hidden from recording tools
(`WDA_EXCLUDEFROMCAPTURE`) still appears, and DRM-protected video shows black.

Run the Windows host on a gaming or dedicated PC, not on your work laptop or the box with your
password vault.

### Windows seats can change Steam's files

Steam's installer gives every Windows account on the PC full control of Steam's folder. A seat's
account can change Steam's own files there. It can also add a non-Steam game to the PC's Steam,
which the other seats then find in theirs. Give a Windows seat only to someone you would let
install software on the PC.

### The Mac host runs as your user

The Mac host runs in your login session as your own account, and so do its web console and plugin
runner. Any program that runs as your account can read the host's management token, pair a device
of its own, and stream and control your Mac through the host. macOS also counts the commands the
host starts as the host's own: hooks, prep steps and games started from a command. They share the
permissions you gave Punktfunk Host: **Screen recording**, **System audio** and **Keyboard and
mouse**. Run the Mac host in an account whose programs you trust.

### The Linux host runs as your user

The Linux host runs in your desktop session as your own account, not root, and its web console
runs as that account too, so a compromise is scoped to that user.

### Linux seats share your games

**Reachable without logging in** runs the box's host as the `punktfunk` system user, and a root
service, `punktfunk-seats`, gives each profile with a [desktop of its own](/docs/profiles#on-linux)
a Linux user and a host of its own. The service keeps its state in `/var/lib/punktfunk-seats`,
which only root can change.

- **Controllers.** The service builds a seat's controllers from its own tables, and their device
  nodes belong to that seat alone. A seat's input can't type or move a pointer on the box.
- **Stopping.** When a seat stops, everything its user runs ends, and its controllers go with it.
- **The owner.** Only the account that turned on **Reachable without logging in** is hosted as
  the box's owner. To hand that role to another account, turn the switch off, then on again from
  that account. The new owner gets none of the first account's pairings, profiles or console
  password. If the owner's account is deleted, a member of the `punktfunk-update` group can turn
  the switch on from their own account, and turning it off leaves the files in
  `/var/lib/punktfunk`. The box allows that only when all its accounts are local: with a directory
  service such as LDAP, a missing account might just be an outage, so the box refuses. Once you
  know the account is gone, delete `/var/lib/punktfunk-seats/owner` as root.
- **Games.** Every seat writes the shared games folder, `/var/lib/punktfunk-seats/games`. With
  **Seats update your games** on, the default, every seat also updates and installs into your own
  Steam libraries. So a seat can change game files that you and the other seats run. Turn
  **Seats update your games** off to keep your libraries read-only to seats.
- **Your library.** Every seat gets a read-only copy of your game library, so a game on a seat
  can read it, commands and prep steps of your custom titles included. It can't change it.

### What the box's host can reach

With **Reachable without logging in** on, the host and console that face the network run as
`punktfunk`. An attacker who takes them over reaches what the console password reaches:

- **The owner's account and every profile with a desktop of its own.** The console sets hooks,
  plugins and custom titles there, and they run as that account. A host without **Reachable
  without logging in** runs as the owner's account outright.
- **An existing account, in two cases.** First, with its password, if someone types it after the
  takeover ([below](#only-its-person-opens-an-existing-linux-account)). Second, while that person
  has [their own console](/docs/own-account) open, because the box's console carries that sign-in
  for up to 12 hours.

Turning **Reachable without logging in** off doesn't undo a takeover. The box's identity, paired
devices and console password go back to the owner's account as they are. To start clean,
[remove the host](/docs/uninstall#linux-hosts) with its config directory, install it and pair
again.

On SteamOS the account that installed Punktfunk owns the programs every seat runs, in
`/opt/punktfunk/host`. That account can run code as each seat's user, an existing account
included.

### A profile on an existing account runs as that person

A profile on an existing account plays on that person's own account, on Linux and Windows. So the
console password can't run a command as them: its seat runs none of the box's hooks, and a custom
title whose command or prep step the operator wrote is left out of its library. On an existing
Linux account the console manages nothing inside the account: it adds no plugin there, and it
installs, prepares and removes no emulator. Hooks, custom titles and plugins the person adds from
[their own console](/docs/own-account) run as them. On an existing Windows account the seat
installs **Verified** plugins only and takes no emulator copy named by hand.

### Only its person opens an existing Linux account

[Someone's own account](/docs/own-account) opens with that account's password or a device it
signed in, never with the console password:

| | |
|---|---|
| Who decides | `punktfunk-seats`, as root. It checks the password through the machine's login (PAM), keeps the seat's list of signed-in devices, and starts the session. The host that faces the network only passes the password on. An attacker who takes that host over can read a password typed after the takeover, and with it open the person's session for a device of their own. Without a password they can't: face or finger unlock gives them nothing to reuse. |
| The password | The app sends it only to a host whose certificate it pinned at pairing, over the encrypted connection, and the host reads it only from a paired device. It is wiped after the check and never written to disk, a log, a command line or an environment. Nothing on the device stores it. |
| Limits | 5 wrong passwords per device, then 15 minutes. At most 2 wrong passwords per account in 15 minutes reach the login, so a distro that locks an account after 3 failures never does it from a stream. That 15 minutes doubles with every 10 wrong passwords, up to a day, until the right one. |
| Face or finger unlock | A key in the device's secure hardware (Secure Enclave, Android Keystore, Windows Hello) that signs only after a match. `punktfunk-seats` checks its signature over a one-time challenge, good for 2 minutes and bound to this seat, this device and this box. A failed signature never reaches the login. |
| Which devices get on | The seat's host admits only the devices on its list, not every device paired with the box. A device with face or finger unlock is on it only after a fresh match, until 10 minutes after it leaves, so a copy of its pairing can't skip the match. **Sign out** on the profile's card takes a device and its key off. |
| Record | Each unlock writes one line to the journal of `punktfunk-seats`: seat, account, device, how it unlocked, the result and the failures so far. Never the password. |

An existing Windows account is different: Windows needs its password at each sign-in, so the PC
keeps it, encrypted for the system account. Anyone with administrator rights on the PC can recover
it.

## Plugins run code on your host

Installing a [plugin](/docs/plugins) is a trust decision, like installing any program. What limits
it:

- **Pinned catalog entries.** Each entry names one version and its package hash, and the host checks
  the hash before installing. A package republished under the same version is refused.
- **Badges say who reviewed it.** **Verified**: unom reviewed that exact package in the built-in
  catalog. **External source**: from a catalog you added — pinned and hash-checked, curated by
  someone else. **Unverified**: installed by hand from a package spec; nothing pins it.
- **Signed sources.** Adding a catalog source trusts every plugin in it. Paste the source's
  `ed25519:`, `mldsa65:` or `slhdsa256s:` key when you add it, and the host refuses any index from it that isn't signed.
- **Declared programs only.** A package declares which programs the host may start for it and the
  shape of their arguments; a library entry only fills in values. Paths outside what the package
  declares or you allowed are refused, and folder grants are read-only unless you allow a write.
  A write the package declares waits for that yes too and shows as a request; one under `/tmp`
  doesn't. A program never runs from a folder the package declares as a write, or from a network
  folder.
- **A credential per plugin.** Each plugin gets a token of its own. It never reaches hooks,
  pairing, device admission, the plugin store or updates, and it can't read the host's log. A
  plugin can ask for a folder, but never grant one. On Windows the pipe itself is the credential:
  a plugin holds no token at all.
- **A page of its own.** A plugin's page in the console runs sandboxed on an origin of its own, so
  it can't read the console or another plugin's page.
- **A sandbox per plugin.** Each plugin runs in a sandbox of its own, as the table below shows. A
  box that can't build one runs no plugins and says so on the **Troubleshooting** page.

| Host | Sandbox | What a plugin reaches |
|---|---|---|
| Linux | [bubblewrap](https://github.com/containers/bubblewrap), with its own PID namespace, so it can't reach the host process | An empty home and the paths it declared and you allowed. Your `~/.ssh`, browser profile and the host's credentials aren't in it. No network unless its manifest asks; then it gets a network of its own through [passt](https://passt.top), which the runner needs installed. That network reaches the internet and your LAN, but on the host's own loopback only the ports you grant, and no abstract socket. A service that listens on every address is still reachable through another address of the host, such as a Docker bridge's. |
| macOS | A Seatbelt profile | The paths it declared and you allowed, its own state and a temporary folder. No network unless its manifest asks. macOS doesn't keep a plugin away from the Mac's own loopback, though: any plugin, with or without network, can reach a program that listens on `localhost` or on the Mac's network address. Install only plugins you trust, and don't count on `localhost` to keep a plugin out. |
| Windows | An AppContainer under the runner's `NT AUTHORITY\LocalService` account | Only the folders and registry keys its manifest declared and you allowed, and its own state, never another plugin's. No network unless its manifest asks. It reaches the host over a pipe of its own, not the management port. |

## Hardening checklist

- **Keep pairing required** — don't run `serve --open` outside a network you control.
- **Use a strong console password**, and keep it out of shared documents.
- **Firewall the web console's [port](/docs/ports)** to trusted addresses if your LAN is shared.
- **Stay on a trusted network** — LAN or VPN. Never port-forward the host; let friends in with an
  [invite](#what-an-invite-exposes).
- **Close an invite you no longer need**, and approve only a code your friend sent you.
- **Leave GameStream off** unless a Moonlight client needs it ([above](#gamestream--moonlight-compatibility-is-the-weak-crypto-path)).
- **Install plugins you trust**, Verified ones first.
- **Give seats to people you'd trust with your games**, or turn **Seats update your games** off
  ([above](#linux-seats-share-your-games)).
- **Review paired devices** under **Devices** in the web console; remove any you don't recognize.
- **Keep the host updated** — security fixes ship as patch releases.
- **On a portable host**, stop the service on untrusted networks.

## Reporting a vulnerability

**Email [security@punktfunk.com](mailto:security@punktfunk.com).** Don't open a public issue, pull
request or chat post — that exposes other users before a fix exists. Include the component and
version (for example `punktfunk-host 0.39.0` on Windows, and which client), the impact and the
attacker's position (same LAN, paired client, local account, admin), and steps to reproduce or a
log.

We acknowledge reports within **3 business days**, agree a disclosure date with you, and credit you
when the fix ships unless you'd rather stay anonymous. The full policy is in
[`SECURITY.md`](https://git.unom.io/unom/punktfunk/src/branch/main/SECURITY.md).
