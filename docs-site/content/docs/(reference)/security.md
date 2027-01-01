---
title: Security & safe use
description: What is safe on a host from the start, what you should never do, and how each protection works.
---

Whoever streams from your host controls that computer. They see its screen, and they type, click and
play as if they sat at it. So decide who gets in, and keep the host away from the open internet. The
rest of this page explains each protection for readers who want the details.

## Safe from the start

You don't have to set any of this up:

- **Nobody gets in without you.** A new device needs a PIN that your host shows, or your approval in
  the web console.
- **The web console asks for a password.** It also refuses visitors from the internet.
- **The stream is encrypted** between the Punktfunk app and your host.
- **Extras are off.** Moonlight support, browser streaming and the shared clipboard do nothing until
  you turn them on.
- **A friend you invite can use a controller, but not your mouse or keyboard.** Their access ends
  with the invite. Both change only if you choose something else.

## Never do this

- **Never forward the host's ports on your router.** A forwarded port is open to the whole internet.
  To play from outside your home, use [a VPN](/docs/away-from-home). To let a friend in, send
  [an invite](/docs/friends-over-the-internet).
- **Never approve a device you don't expect.** Its name proves nothing, because anybody can name a
  device. Compare the code it shows with the code in the console.
- **Never give out the console password so that somebody can play.** It gives control of the whole
  host. Give them [an access level](/docs/access-levels) instead.
- **Never start the host with `--open` on a network you share with strangers**, such as in a dorm.
  Anybody there could then stream from your computer.
- **Never turn on GameStream, the setting for Moonlight, on such a network either.** It pairs
  [without encryption](#gamestream--moonlight-compatibility-is-the-weak-crypto-path).

A gaming PC is the right computer to host on. The one with your work or your most sensitive data
isn't.

Now and then, open **Devices** in the web console and unpair what you don't recognize. Keep the host
[updated](/docs/updating), because security fixes arrive as updates.
[More you can do](#hardening-checklist) is at the end of the page.

## What a device can do [#what-a-client-can-do]

The mouse, keyboard, controller and pen of a paired device act on your desktop. With
**Full control**, the device can switch windows, open a terminal, read files and change settings:
anything the signed-in account can do. On a Windows host it also sees and answers permission prompts
and the lock screen, so you can unlock a computer that has no monitor. Other remote-access and
game-streaming programs work the same way.

An [access level](/docs/access-levels) limits this. **Controller only** and **View only** take the
mouse and the keyboard away.

## Keep it on a trusted network

Punktfunk isn't built to face the internet directly. It has no login hardened for the public
internet, and nothing that holds back a flood of traffic (DDoS). From outside, use a VPN such as
Tailscale or WireGuard, or the one in your router. The VPN then checks who may reach your network at
all. [Play away from home](/docs/away-from-home) has the steps.

**Windows network profiles.** The installer opens the host's ports on **Private** and **Domain**
networks only. Windows marks a network it doesn't know as **Public**. Devices can't connect there,
and the host logs a warning when it starts. If the installer finds your network set to Public, it
offers to make it Private, or to open the ports on Public networks as well. Choose the second only
for a network you trust.

**Browser client.** The [browser client](/docs/browser-client)'s page is the one part built to face
the internet, over Tailscale or at a domain with a real certificate:

- The page holds no keys of its own. Each host still decides what a browser may do.
- A visitor whose browser isn't paired sees your hosts' names and can ask for access, a few requests
  at a time. They can't wake a host or reach anything else on your network.
- A host admits a request that comes through the page only with a PIN you show for that device.
- With the certificate it makes itself, the page refuses browsers from the internet.

## What an invite exposes

[An invite](/docs/friends-over-the-internet) lets a friend's device reach the host without a VPN or
a forwarded port. While no invite is open and no invited friend is playing, the host contacts no
invite server, and nothing here applies.

- **Asking is all a link allows.** Whoever holds it can ask to join. Every device waits for you to
  approve it, and until you do, it gets nothing from the host and doesn't learn its address.
- **You approve one device.** A device proves who it is with a certificate, a digital ID that it
  made itself. Your friend's screen shows a code made from the device's certificate, and the console
  shows the code of the certificate the request names. The approval admits only a device that proves
  it holds this certificate. Another device can choose the same name, but not the same code.
- **Nobody can pose as your host.** The link carries the fingerprint of the host's certificate, a
  short value that belongs to that certificate alone. The host has to prove that it holds the
  certificate, so neither the invite server nor someone with the link can take its place. The
  certificate uses [ML-DSA-87](#remembered-devices).
- **You set the access once.** Making an invite takes the console password, and approving a device
  through it gives the access you chose there: **Controller only** until the invite ends, unless you
  picked something else.
- **Your router may let strangers reach the port.** While an invite is open, the host exchanges
  packets with the invite server through your router. Many routers then let only that server answer.
  Others let any internet address reach the host's streaming port for that time, as a forwarded port
  would. An unpaired device from the internet still gets nothing. For that reason a host that runs
  with `--open` makes no invites.
- **You and your friend learn each other's internet address.** The host learns the friend's when the
  device asks to join; the friend's device learns yours when you approve it.

### If a link leaks

A stranger with the link can ask to join and shows up under **Open invites** as a device you don't
expect. Its name is whatever the stranger typed, so go by the code: approve only the code your
friend sent you. **Deny** turns that device away for as long as the invite lives. **Close** stops
the link for everybody; then make a new invite. The link also tells its holder the host's name and
the certificate's fingerprint. The chat you send it through can read it like any other message.

A forged link can't change the hosts an app has saved. The app saves nothing until the host has
proven the fingerprint in the link. The join screen shows the name the link gives, not a saved
host's.

A web link opens a page on the Punktfunk website. The invite is the part of the link after the `#`,
which a browser doesn't send, so the website never receives it.

### What the invite server learns

You pick the server: Punktfunk's, or [one you run](/docs/run-an-invite-server).

| The server sees | The server never sees |
|---|---|
| The host's public address and port, while an invite is open or an invited friend is playing | The stream, or any key |
| The friend's public address and port, each time they join | The invite's secret |
| A random invite id, and the random token it's made from, which shows that the host made the invite | Device names and certificate fingerprints: they pass through encrypted with a key from the secret |
| When an invite opened and when a device asked to join | Whether you let the device in |

On a host with seats, the host of the seat a friend plays on also asks the server for its public
address, once per connect. The server answers that packet and keeps nothing of it.

It keeps this in memory only, for 60 seconds after the last message, and writes no address to a
log. An attacker who takes the server over can refuse service and learn which addresses met and
when. They can't read or change a stream, and they can't let anyone into your host.

## What protects you

Punktfunk has no accounts, and no server of ours decides who gets in. A device and a host learn to
trust each other once, when they pair, and check each other at every connection after that.

### Pairing with a PIN

A new device can't stream until it pairs or you approve it in the console. When you pair, the host
shows a 4-digit PIN and you type it on the device. Host and device then prove to each other that
they know the PIN, without sending it. The method is called SPAKE2, and it also ties the PIN to the
identities of these two devices. Any attempt uses up the PIN, so an attacker gets one guess online
and nothing to work on offline. See [Pair a device](/docs/pairing).

### Remembered devices

After pairing, each side stores the fingerprint of the other's certificate. Both prove at every
connection that they hold the right one. If the host's fingerprint changes, the device has to pair
again.

These certificates use ML-DSA-87. This is a signature method designed to hold up against quantum
computers, which could one day break the older ones. A host refuses an app that offers only an older
P-256 certificate, and it refuses a browser with a P-256 key.

A host also has a P-256 certificate. Its fingerprint is only the name under which apps save the host,
and it proves nothing about the connection: somebody on your network can announce that name for a
host of their own. **When you compare fingerprints, use the ML-DSA-87 one.** The host shows it in
these places:

- **Fingerprint** under **Details** on the web console's **Host** page
- the `fp` line of `punktfunk-host ctl status`
- the line `punktfunk host listening` that the host logs when it starts

### Pairing policy: open hosts and trust-on-first-use

`serve --open` turns required pairing off: the host announces `pair=optional` and accepts unpaired
devices. To make pairing required again, start the host without `--open`.

The app of an unpaired device then offers **trust on first use** (TOFU), which means that it accepts
the host it meets the first time and remembers it. The first connect shows the host's fingerprint.
You compare it with [the one the host shows](#remembered-devices), and the app stores it. If you skip
the comparison, nothing catches an impostor on that first connect, while a PIN does. Apps never
connect this way to a host that requires pairing, to one typed in by hand, or to one whose policy is
unknown.

**Request access** proves less than a PIN. Your approval admits the device to the host, but nothing
proves to the device that it reached your host. It trusts the fingerprint it found on the network or
in a link. A host added by its address has no fingerprint to check, so apps offer it the PIN only.

The **device code** closes that gap. The waiting device and the console show the same code only when
the request in your console came straight from that device. If the codes differ, deny the request.
Where a device shows no code, use a PIN to be sure of the host.

### GameStream / Moonlight compatibility is the weak-crypto path

GameStream is the protocol that [Moonlight](/docs/moonlight) uses. It is older, and it doesn't get
the protections above, so somebody on your network could intercept a pairing or read what you type.
Two weaknesses make that possible. Pairing runs over plain HTTP, without encryption. And a client
that doesn't support the newer encryption for its input falls back to an older one that can use the
same one-time number (a GCM nonce) twice, which weakens the encryption. The host logs a warning
whenever GameStream is on.

GameStream is off until you turn it on. The setting is **GameStream** in **Host**, and it applies
after **Restart Punktfunk**. If the setting shows as locked, something outside the console sets it.
Remove it there:

| Set by | Remove it |
|---|---|
| `PUNKTFUNK_GAMESTREAM=1` in `host.env` | Delete the line. |
| `serve --gamestream` in a unit drop-in or `PUNKTFUNK_HOST_CMD` | Drop the flag. See [What the unit starts](/docs/running-as-a-service#what-the-unit-starts). |
| The SteamOS installer's `--gamestream`, on an older install | Update the host; the update moves it into the console setting. |
| NixOS | `services.punktfunk.host.gamestream = false;` — this also closes the GameStream ports. |

If you need Moonlight, pair it on a network you trust, not on one you share with strangers.

### The web console

Whoever signs in to the console controls the host, so it is protected in several ways:

- **Who can reach it.** It answers the host itself, your home network, and Tailscale or NetBird. It
  refuses the internet ([the exact addresses](/docs/ports#who-can-reach-the-console)). Anyone who
  can reach it can try to sign in.
- **Only on the host.** To make it answer on the host computer alone, set
  `PUNKTFUNK_UI_BIND=127.0.0.1` in `host.env`. The Linux and Windows installers ask about this. A
  Mac host opens it to your network.
- **The password.** You choose it in the installer, or the host makes one. After the first sign-in
  the host keeps only a hash of it, a scrambled form that can't be turned back into the password.
  The method, argon2id, is slow on purpose, which makes guessing expensive. Wrong guesses are also
  limited per address. See [Forgot or change your password](/docs/forgot-password).

### Apps and plugins that talk to the host

The apps, the console and plugins use the host's management API, TCP 47990. What each may do there
depends on how it signs in:

| Who | May do |
|---|---|
| A paired device | Read the status and the library, upload logs, and run the host actions its [access level](/docs/access-levels) allows |
| A plugin, from the host computer only | Work with streams, displays and the library, but not pair or remove devices |
| The admin token, from the host computer only | Manage the whole host, pairing and removing devices included |

### The shared clipboard

It is off on the host until you turn it on. After that, each device has a switch of its own for each
host. See [Shared clipboard](/docs/clipboard).

## Which computer to host on [#choosing-which-machine-to-host-on]

If somebody gets in, they get what is on that computer. How far they get also depends on the account
the host runs as, which differs per system.

### The Windows host runs as SYSTEM

Run the Windows host on a gaming PC, not on your work laptop or the computer with your password
vault.

To show permission prompts and the lock screen, and to stream with nobody signed in, the Windows
service runs as **`LocalSystem`**, the most powerful account on the PC. Sunshine and Apollo do the
same. An attacker who takes over the host gets that level. What limits the damage:

- **No kernel drivers.** The drivers for the virtual display, controllers, pointer and touchpad run
  outside the Windows kernel (as UMDF drivers), so a driver bug stays in a restricted service
  account. The audio devices use Steam's signed streaming-audio drivers. Punktfunk ships no
  kernel-mode driver.
- **Private channels.** Picture and controller data pass between the host and its drivers through
  unnamed objects, so no other program on the PC can open them by name.
- **Protected secrets.** Only Administrators and SYSTEM can read the management token, the host's
  private key and the console password.

The web console runs as `LocalSystem` too, so a flaw in it would give an attacker that level. It
already refuses the internet, and `PUNKTFUNK_UI_BIND=127.0.0.1` keeps it on the host computer
([above](#the-web-console)).

None of this stops an attacker who is already an administrator on the PC. Three things about the
picture are also good to know:

- Any program you run can capture the virtual display, as it can a real monitor.
- A window that hides itself from recording tools (`WDA_EXCLUDEFROMCAPTURE`) still appears in the
  stream.
- DRM-protected video shows black.

### Windows seats can change Steam's files

Steam's installer gives every Windows account on the PC full control of Steam's folder. A seat's
account can change Steam's own files there. It can also add a non-Steam game to the PC's Steam,
which the other seats then find in theirs. Give a Windows seat only to someone you would let
install software on the PC.

### The Mac host runs as your user

The Mac host, its web console and its plugin runner run in your own account. Any program in that
account can read the host's management token, pair a device of its own, and then stream and control
your Mac. Run the Mac host in an account whose programs you trust.

macOS also counts the commands the host starts as part of the host: hooks, prep steps and games
started from a command. They share the permissions you gave Punktfunk Host: **Screen recording**,
**System audio** and **Keyboard and mouse**.

### The Linux host runs as your user

The Linux host and its web console run in your own account, not as root. An attacker who takes them
over gets what that account can reach.

### Linux seats share your games

**Reachable without logging in** gives players a [desktop of their own](/docs/linux-seats), called a
seat. The setting changes who runs what:

- The main host and the web console run as the `punktfunk` system user.
- A service that runs as root, `punktfunk-seats`, gives each seat a Linux user and a host of its
  own. It keeps its state in `/var/lib/punktfunk-seats`, which only root can change.

What seats can reach, and what they share:

- **Controllers.** The service builds a seat's controllers from its own tables, and their device
  nodes belong to that seat alone. A seat's input can't type or move a pointer on your desktop.
- **Stopping.** When a seat stops, everything its user runs ends, and its controllers go with it.
- **Games.** Every seat writes the shared games folder, `/var/lib/punktfunk-seats/games`. With
  **Seats update your games** on, the default, every seat also updates and installs into your own
  Steam libraries. So a seat can change game files that you and the other seats run. Turn
  **Seats update your games** off to keep your libraries read-only to seats.
- **Your library.** Every seat gets a read-only copy of your game library, so a game on a seat
  can read it, commands and prep steps of your custom titles included. It can't change it.

#### Hand the owner's role to another account

The account that turned on **Reachable without logging in** is the owner. To make another account
the owner, turn the switch off, then on again from that account. The new owner gets none of the
first account's pairings, profiles or console password.

If the owner's account was deleted, a member of the `punktfunk-update` group can turn the switch on
from their own account. Turning it off then leaves the files in `/var/lib/punktfunk`. This works
only on a computer where every account is local. With a directory service such as LDAP, a missing
account might only mean that the service is down, so the host refuses. Once you know that the
account is gone, delete `/var/lib/punktfunk-seats/owner` as root.

### What the main host can reach [#what-the-boxs-host-can-reach]

With **Reachable without logging in** on, the main host and the console run as `punktfunk`. An
attacker who takes them over reaches what the console password reaches:

- **The owner's account and every profile with a desktop of its own.** The console sets hooks,
  plugins and custom titles there, and they run as that account. A host without **Reachable
  without logging in** runs as the owner's account outright.
- **An existing account, in two cases.** The first is when its person types their password after the
  takeover ([below](#only-its-person-opens-an-existing-linux-account)). The second is while that
  person has [their own console](/docs/own-account) open, because the main console carries that
  sign-in for up to 12 hours.

Turning **Reachable without logging in** off doesn't undo a takeover. The host's identity, paired
devices and console password go back to the owner's account as they are. To start clean,
[remove the host](/docs/uninstall#linux-hosts) with its config directory, install it and pair
again.

On SteamOS the account that installed Punktfunk owns the programs every seat runs, in
`/opt/punktfunk/host`. That account can run code as each seat's user, an existing account
included.

### A profile on an existing account runs as that person

A profile on an existing account plays on that person's own account, on Linux and Windows. So the
console password can't run a command as them:

- The seat runs none of the host's hooks. Its library leaves out custom titles that have a command
  or a prep step written by the host's owner.
- On an existing Linux account, the console manages nothing inside the account. It adds no plugin
  there, and it installs, prepares and removes no emulator. Hooks, custom titles and plugins that
  the person adds in [their own console](/docs/own-account) run as them.
- On an existing Windows account, the seat installs **Verified** plugins only and takes no emulator
  copy named by hand.

### Only its person opens an existing Linux account

[Someone's own account](/docs/own-account) opens with that account's password or a device it
signed in, never with the console password:

| | |
|---|---|
| Who decides | `punktfunk-seats`, as root. It checks the password through the computer's login (PAM), keeps the seat's list of signed-in devices, and starts the session. The host that faces the network only passes the password on. An attacker who takes that host over can read a password typed after the takeover, and with it open the person's session for a device of their own. Without a password they can't: face or finger unlock gives them nothing to reuse. |
| The password | The app sends it only to a host whose certificate it stored at pairing, over the encrypted connection, and the host reads it only from a paired device. It is wiped after the check and never written to disk, a log, a command line or an environment. Nothing on the device stores it. |
| Limits | 5 wrong passwords per device, then 15 minutes. At most 2 wrong passwords per account in 15 minutes reach the login, so a distro that locks an account after 3 failures never does it from a stream. That 15 minutes doubles with every 10 wrong passwords, up to a day, until the right one. |
| Face or finger unlock | A key in the device's secure hardware (Secure Enclave, Android Keystore, Windows Hello) that signs only after a match. `punktfunk-seats` checks its signature over a one-time challenge, good for 2 minutes and bound to this seat, this device and this host. A failed signature never reaches the login. |
| Which devices get on | The seat's host admits only the devices on its list, not every device paired with the host. A device with face or finger unlock is on it only after a fresh match, until 10 minutes after it leaves, so a copy of its pairing can't skip the match. **Sign out** on the profile's card takes a device and its key off. |
| Record | Each unlock writes one line to the journal of `punktfunk-seats`: seat, account, device, how it unlocked, the result and the failures so far. Never the password. |

An existing Windows account is different: Windows needs its password at each sign-in, so the PC
keeps it, encrypted for the system account. Anyone with administrator rights on the PC can recover
it.

## Plugins run code on your host

A [plugin](/docs/plugins) is a program, so install only plugins you trust. Its badge tells you who
looked at it:

| Badge | Meaning |
|---|---|
| **Verified** | From the built-in catalog. unom reviewed this exact package |
| **External source** | From a catalog you added. The host checks the package against that catalog, but nobody at unom reviewed it |
| **Unverified** | Installed by hand from a package name. Nobody reviewed it, and nothing fixes its version |
| **Installed via CLI** | Installed from the command line, so the host doesn't know where it came from |

What limits a plugin:

- **Fixed packages.** Each catalog entry names one version and its hash, a value that changes when
  the package does. The host checks the hash before installing, so it refuses a package that was
  replaced under the same version.
- **Signed sources.** Adding a catalog source trusts every plugin in it. Paste the source's
  `ed25519:`, `mldsa65:` or `slhdsa256s:` key when you add it, and the host refuses any list from
  that source that isn't signed.
- **Declared programs only.** A package declares which programs the host may start for it and the
  shape of their arguments; a library entry only fills in values. Paths outside what the package
  declares or you allowed are refused, and folder grants are read-only unless you allow a write.
  A write the package declares waits for that yes too and shows as a request; one under `/tmp`
  doesn't. A program never runs from a folder the package declares as a write, or from a network
  folder.
- **A credential per plugin.** Each plugin gets a token of its own. It never reaches hooks,
  pairing, device admission, the plugin store or updates, and it can't read the host's log. A
  plugin can ask for a folder, but never grant one. On Windows a plugin holds no token at all. It
  talks to the host over a pipe of its own, and the pipe tells the host which plugin it is.
- **A page of its own.** A plugin's page in the console comes from a web address of its own, so it
  can't read the console or another plugin's page.
- **A sandbox per plugin.** Each plugin runs closed off from the rest of the computer, as the table
  below shows. A host that can't do that runs no plugins and says so on the **Troubleshooting**
  page.

| Host | Sandbox | What a plugin reaches |
|---|---|---|
| Linux | [bubblewrap](https://github.com/containers/bubblewrap), with its own PID namespace, so it can't reach the host process | An empty home and the paths it declared and you allowed. Your `~/.ssh`, browser profile and the host's credentials aren't in it. No network unless its manifest asks; then it gets a network of its own through [passt](https://passt.top), which the runner needs installed. That network reaches the internet and your LAN, but on the host's own loopback only the ports you grant, and no abstract socket. A service that listens on every address is still reachable through another address of the host, such as a Docker bridge's. |
| macOS | A Seatbelt profile | The paths it declared and you allowed, its own state and a temporary folder. No network unless its manifest asks. macOS doesn't keep a plugin away from the Mac's own loopback, though: any plugin, with or without network, can reach a program that listens on `localhost` or on the Mac's network address. Install only plugins you trust, and don't count on `localhost` to keep a plugin out. |
| Windows | An AppContainer under the runner's `NT AUTHORITY\LocalService` account | Only the folders and registry keys its manifest declared and you allowed, and its own state, never another plugin's. No network unless its manifest asks. It reaches the host over a pipe of its own, not the management port. |

## More you can do [#hardening-checklist]

- **Use a strong console password**, and keep it out of shared documents.
- **Limit who reaches the web console.** If you share your network, let only trusted addresses
  through the firewall to its [ports](/docs/ports).
- **Close an invite you no longer need.**
- **Give seats to people you'd trust with your games**, or turn **Seats update your games** off
  ([above](#linux-seats-share-your-games)).
- **Prefer Verified plugins.**
- **On a laptop you take to other networks**, stop the host when you don't need it.

## Reporting a vulnerability

**Email [security@punktfunk.com](mailto:security@punktfunk.com).** Don't open a public issue, pull
request or chat post, because that exposes other users before a fix exists. Include:

- the program and its version, on the host and on the device
- what an attacker gains
- where the attacker has to be: on the same network, on a paired device, with an account on the
  host, or an administrator
- steps to reproduce, or a log

We acknowledge reports within **3 business days**, agree a disclosure date with you, and credit you
when the fix ships unless you'd rather stay anonymous. The full policy is in
[`SECURITY.md`](https://git.unom.io/unom/punktfunk/src/branch/main/SECURITY.md).
