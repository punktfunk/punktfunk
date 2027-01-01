---
title: Multi-seat
description: How one box serves several players at once — a host per seat, the supervisor that starts them, the door on Linux, and where each rule of the seat contract is written.
---

Learn how one box serves several players at once, each on a desktop of their own, before you
read or change the rules behind it. A normal install has one host, and none of this applies to
it. For setup and what players see, read [Seats on Windows](/docs/windows-seats),
[Seats on Linux](/docs/linux-seats) and [someone's own account](/docs/own-account).

## The idea

A *seat* is one more desktop on the same machine. It has its own account in the operating system, its
own login session, and a host of its own, an ordinary `punktfunk-host serve`. A program called the
*supervisor* starts and stops the seats. A box has as many as its seat limit allows, and never more
than eight.

Clients know one address, the one of the box's own host. That host pairs devices. When a player's
profile has a seat, it redirects the player's device to that seat's host.

```mermaid Who starts what
graph TD
  BOX[The box's host] -->|asks for a seat| SUP[Seat supervisor]
  SUP -->|starts| S1[Seat host, one profile]
  SUP -->|starts| S2[Seat host, another profile]
```

```mermaid A player reaches their seat through the box
sequenceDiagram
  participant C as Client
  participant B as Box host
  participant S as Seat host
  C->>B: ClientHello
  B-->>C: Redirect
  C->>S: ClientHello
  S-->>C: ServerHello
  S->>C: video
```

The `Redirect` names the seat host's port and the fingerprint of its certificate. The client already
trusts the box's certificate, so it accepts the seat host with that fingerprint and nobody has to pair
again.

## The words

| Word | Means |
|---|---|
| Box | The machine. Whatever exists only once belongs to it: the identity, the pairings, the power state, and whether seats are on. |
| Box's host | The host that clients find and pair with. On Windows it is also called the *console host*. On Linux it is the *door*. |
| Seat | A desktop of its own on the box, with its own account and host process. A seat serves one profile. |
| Seat host | The `punktfunk-host serve` that runs for one seat. |
| Supervisor | The privileged process that creates, starts and stops seats: the root daemon `punktfunk-seats` on Linux, part of the `PunktfunkHost` service on Windows. |
| Ledger, row | The *ledger* is the file in which the supervisor keeps all seats. A *row* is one seat's record in it. |
| Profile | A player. A profile with a seat plays on that seat. The others share the owner's desktop, or take turns on the PC's own screen. |
| Owner | The person whose box it is. On Linux, the owner's own login runs the box's plugins and has the game library. |
| Operator | Whoever holds the web console's password. The operator changes what belongs to the box and manages every profile. |
| Person | The human that a profile stands for. On the person's own account, the web console's password doesn't let anyone run code as them. |
| Made seat | A seat on an account that the supervisor created for it. |
| Person's row, own account | A seat on an account the box already had, such as a family member's own login. |
| The desk | The machine's own screen, keyboard and controllers. "At the desk" means logged in there. |
| The door | Linux only: the box's host running as a system service, so the box answers while nobody is logged in. |
| The owner's row | Linux only: the seat that the box's owner plays on. That seat also serves the profiles that share the owner's desktop. |
| Contract seat | Any seat but the owner's row. Its host follows the rules on these pages instead of settings of its own. |
| Trust copy | Linux only: a seat's read-only copy of the box's pairings and profiles. |
| Box library | Linux only: root's copy of the owner's game library, which the door and every seat read. |
| Layer | One profile's own choices on top of the box's library, such as hidden titles. |
| Runner | The process that runs plugins, `punktfunk-scripting`. The box has one, and a seat's account can have its own. |
| Pad, virtual pad | A *pad* is a controller. A *virtual pad* is the device that a host creates for a client's controller. |
| Lent pad | A real controller that is attached to the box, by USB or Bluetooth, and given to one seat. While that seat is stopped the pad is *parked*, open to nobody. |

The full glossary is
[`CONTEXT.md`](https://git.unom.io/unom/punktfunk/src/branch/main/CONTEXT.md).

## The two platforms

| | Windows | Linux |
|---|---|---|
| The box's host | The console host. It pairs devices, streams the PC's own screen, and redirects profiles that have a seat. | The door, `serve --door`. It pairs devices and redirects them, and never streams. |
| The supervisor | Part of the `PunktfunkHost` service | The root daemon `punktfunk-seats` |
| A seat is | A Windows account, signed in through a Remote Desktop session that the PC opens to itself | A Linux user, with a logind session and a compositor that has no monitor |
| The owner plays | At the desk, on the console host | On the owner's row |
| Seats are on | Once an operator [turns them on](/docs/developers/multi-seat-contract/windows#turn-seats-on-and-off) | While the daemon runs, behind a door |

## What a seat host shares, and what is its own

A seat host is the same program as any host. The
[environment variables](/docs/developers/multi-seat-contract/supervisor#the-environment-a-seat-host-is-started-with)
that the supervisor starts it with make it a seat host.

| A seat host | |
|---|---|
| Reads from the box, and never writes | The pairings and profiles, the game library, the [Seat defaults](/docs/developers/multi-seat-contract/seat-host#the-seat-defaults), its profile's lock |
| Keeps for itself | Its own certificate and key, its own titles |
| Writes, and the box reads | Its play stats |
| Has to itself | One virtual display, at the resolution and refresh rate of the device that plays there, and its own virtual pads and audio devices |
| Never does | Pair a device, announce itself on the network, put the box to sleep or restart it, start a status icon |

## The contract

The *contract* is the set of rules between the hosts and the supervisor, and the pages below hold it.
Each sentence there is a rule that the code keeps, and comments in the code point to these pages. So
change a page and the code it describes in the same pull request.

| Page | Rules for |
|---|---|
| [The supervisor](/docs/developers/multi-seat-contract/supervisor) | The control channel and its commands, the environment a seat host starts with, the check that a seat can stream |
| [What a seat host does differently](/docs/developers/multi-seat-contract/seat-host) | Its display, the Seat defaults, the box's pairings and library, its own titles, a profile's layer |
| [A profile's lock](/docs/developers/multi-seat-contract/profile-locks) | Locks, PINs and device keys, and what a device that passes may change |
| [Windows seats](/docs/developers/multi-seat-contract/windows) | The service, seat accounts, the connector reservation, turning seats on, the two drivers |
| [Linux seats](/docs/developers/multi-seat-contract/linux) | The daemon, a seat's user, the trust and library copies, games, controllers |
| [The owner's row and the door](/docs/developers/multi-seat-contract/door) | What the door answers itself, how events pass between the hosts, switching the door on and off |
| [A seat on a person's own account](/docs/developers/multi-seat-contract/own-account) | Adopting an account, the person's own session, which devices open the seat |

## Linux and Windows, side by side

When a row has one answer, it holds on both platforms. Every other row is a difference that the
contract pages state.

| What a profile has | Linux | Windows |
|---|---|---|
| Its own layer: hidden titles, sources, game overrides, session settings | Yes | Yes |
| Its lock, PIN and device key | The door checks | The box host checks |
| A device as its person, on `mgmt_routes::PERSON` | The door decides, the owner's host writes | The box host decides and writes |
| Its own titles, with a command and `prep` | On its seat host. The owner's host keeps a copy of their names. | On its seat host. The box's host keeps a copy of their names. |
| [The person's own session](/docs/developers/multi-seat-contract/own-account#the-persons-own-session) in the web console | On every contract seat. The ticket is signed with a secret from a `0600` file. | The same. The ticket comes from the seat host's named pipe. |
| What that session reaches on the seat host | Every `profile-data` and `profile-exec` route, and their plugins' pages | Their hooks, their own titles, the store, their runner, their plugins' pages and folder decisions |
| Hooks on a made seat | The operator and the person | The operator and the person |
| Hooks on a person's own account | The person, in their session | The person, in their session |
| Plugins on a made seat | The seat account's own runner | The seat's own runner, as the seat's account. Its person installs from the built-in source only. |
| Plugins on a person's own account | Their seat's own runner. Only the person switches it and installs into it, in their session. | The same |
| The box's titles on its seat | Steam and emulator titles it can start as its own user | Every title except those from sources that belong to one account |
| Emulators | Installed for the whole box. Settings and saves are the account's. | The box's copies. Saves and firmware go through the box's host, with `?profile=`. |
| A controller attached to the box | The desk's, or [lent](/docs/developers/multi-seat-contract/linux#lent-controllers) to one profile's seat | The desk's, or [lent](/docs/developers/multi-seat-contract/windows#lent-controllers) to one profile's seat |
| A seat on an existing account | Yes. A device opens it with the account's password or an enrolled key. | Yes. The supervisor stores the account's password and signs it in. |

A plugin's page can come from a listener that the plugin opens itself. On a Windows seat no plugin has
one. There the seat host relays the page, and the person's session reaches it that way.
