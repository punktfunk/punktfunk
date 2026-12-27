---
title: Run an invite server
description: Run the small server that introduces your host to a friend's device, so your invites don't depend on Punktfunk's.
---

With your own invite server, [inviting a friend](/docs/friends-over-the-internet) involves only your
computer, your friend's device and a server you control. You need this only if you don't want to use
Punktfunk's server.

An invite server tells the host and the friend's device each other's public address, and they then
connect directly. It carries no stream and can't let anyone in.
[What the invite server learns](/docs/security#what-the-invite-server-learns) lists what it sees and
what it never sees.

## What it needs

- **A computer with a public IPv4 address of its own**, such as a small rented server. Invites run
  over IPv4.
- **Nothing in front of it.** The server has to see each sender's real address and port, so it
  can't sit behind a router, a proxy or a load balancer.
- **UDP port 9770** open for incoming packets, in the server's firewall and in the provider's.
- **A DNS name** with an A record that points to that address.

It needs no database, no disk space and no configuration file.

## Start the server

1. Get the source from its repository, [invite-server](https://github.com/punktfunk/invite-server),
   and open a terminal in its folder.
2. Build it and start it, as a container or as a program:

   ```sh
   # as a container
   docker build -t punktfunk-invite-server .
   docker run -d --restart unless-stopped --network host --read-only --cap-drop ALL \
       --name punktfunk-invite-server punktfunk-invite-server
   ```

   ```sh
   # as a program, with a Rust toolchain
   cargo build --release --locked
   ./target/release/punktfunk-invite-server
   ```

   Keep `--network host`. A container with a network of its own, or a rootless one, shows the
   server its gateway's address in place of the sender's, and no friend can connect.

| Option | What it does |
|---|---|
| `--port <port>` | Listens on another port. The default is 9770. |
| `--bind <address>` | Listens on one address, given once for IPv4 and once for IPv6. The default is every address. |
| `--no-ipv4`, `--no-ipv6` | Leaves that kind of address out. On a server without IPv6, use `--no-ipv6`. |

The container takes the same options after its image name. If the server has several IPv4
addresses, pass the one your DNS name points to with `--bind`. An answer that leaves from another
address never arrives.

## Use it for your invites

1. In the [web console](/docs/web-console), enter the server's DNS name, with the port after a colon
   if it isn't 9770. The first time, click **Invite a friend** in **Devices**, pick **Set up your
   own server** and enter it under **Server address**. Later, change **Invite server** in **Host** →
   **Network**. A change closes the invites that are open.
2. Make an invite. Its row in **Devices** says **Your friend can open the link** once the server
   has answered. **Couldn't reach your invite server** means the name, the port or a firewall is
   wrong. **Your invite server is too old for this host** means it's time to
   [update the server](#update-the-server).

Your friend's app says that the server isn't Punktfunk's, and names it, before it sends anything.

## Update the server

Hosts, apps and the invite server have to speak the same version of the invite protocol. If a host
or an app says that your server is too old, get the current source from the repository, then build
and start the server again. Open invites carry on: each host registers again within 20 seconds.

## What it logs

The server writes to standard error: the addresses it listens on, errors, and its stop. Every ten
minutes it adds the total numbers of packets received, sent and dropped, if they changed. It never
writes a sender's address or an invite's id.

Everything else is in memory only. After a restart the server knows nothing, and every host with an
open invite registers again within 20 seconds.

## Sample privacy note

If other people's hosts use your server, tell them what it does with their data. Adapt this note to
your server and provider, and have it checked if the law asks that of you.

> **Invite server** — run by [name, contact address], hosted at [provider, country].
>
> When a host has an invite open, and when an invited device joins, this server receives their
> public IP addresses and ports, a random invite id, and data it can't read. It uses these only to
> connect the two. The legal basis is our legitimate interest in providing that connection
> (Art. 6(1)(f) GDPR).
>
> Everything is held in memory. A host's entry is deleted 60 seconds after its last message, a
> joining device's within 60 seconds after its last message, and the per-address rate limit within
> seconds. No address is written to a log. We can't identify you from what we keep, because we keep
> nothing.
>
> [If you block an abusive sender in a firewall: that address is stored for as long as the block.]
> [What your provider records about network traffic, and for how long.]
