---
title: How It Works
description: The ideas behind Punktfunk — a virtual display per client, how frames reach the wire, the two protocols, and pairing.
---

What happens between your host and your device, in the words the rest of these docs use.

## A virtual display, sized to your device

When a client connects, the host creates a **virtual display** at the client's resolution and
refresh rate, streams it, and removes it when the client leaves. Apps and games treat it as a real
monitor, but no physical screen or dummy plug is involved. Two clients get two displays, each at its
own mode.

| Host | How the display is made |
|---|---|
| **GNOME** | A virtual monitor from Mutter's screen-cast API |
| **KDE Plasma** | A virtual output from KWin |
| **gamescope** (SteamOS, Bazzite) | A gamescope session at the client's mode |
| **[Hyprland](/docs/hyprland)** | A headless output added with `hyprctl` |
| **[niri](/docs/niri)** | A virtual output created over niri's IPC; needs the biri fork |
| **[Umbriel](/docs/umbriel)** | A virtual output created over Umbriel's IPC |
| **[mango](/docs/mango)** | A headless output created over mango's IPC |
| **[sway, scroll](/docs/sway)** | A headless output added over the compositor's IPC |
| **Windows** | Punktfunk's own display driver, which also shows the secure desktop (UAC, lock screen) |
| **macOS** | A virtual display created through macOS, or a mirror of the main display where macOS can't make one |

You can stream one of your real monitors instead — see
[Stream a real monitor](/docs/stream-a-monitor).

## From screen to wire

Captured frames stay on the GPU all the way into the encoder. A Mac host encodes with
VideoToolbox. On Linux and Windows, the GPU decides:

| GPU | Linux | Windows |
|---|---|---|
| **NVIDIA** | NVENC | NVENC |
| **AMD** | Vulkan Video for HEVC and AV1, VAAPI for H.264 | AMF |
| **Intel** | Vulkan Video for AV1, VAAPI for H.264 and HEVC | QSV |
| **Other** | VAAPI | Media Foundation |

Linux also has a software H.264 encoder, used only if you set `PUNKTFUNK_ENCODER=software`.

Client and host then agree on a codec: the one the client asks for if the host can encode it,
otherwise **HEVC**, then **AV1**, then **H.264**. **[PyroWave](/docs/pyrowave)**, a codec for
wired networks, runs only when you pick it. **[HDR](/docs/hdr)** works where the host's capture,
its encoder and your client all support it. The full breakdown is in the
[Support matrix](/docs/support-matrix).

## Two protocols

- **punktfunk/2** — Punktfunk's own protocol: control, video and audio over one encrypted QUIC
  port, with forward error correction on the video. The [Punktfunk apps](/docs/clients) use it.
  It is always on. The [browser client](/docs/browser-client) speaks it over WebTransport once
  **Browser streaming** is on under **Host** → **Streaming**.
- **GameStream** — the protocol [Moonlight](/docs/moonlight) speaks, so any Moonlight client
  connects. It is off until you turn on **GameStream** under **Host** → **Streaming**. It pairs
  over plain HTTP, so use it only on a
  [trusted network](/docs/security#gamestream--moonlight-compatibility-is-the-weak-crypto-path).

Both run in one host process.

## Pairing and trust

The first time a device connects, you pair it: approve it in the web console, or type the PIN the
host shows. After that it reconnects on its own, on a pinned identity, with no account. See
[Pairing & Trust](/docs/pairing).

## Finding hosts

Hosts announce themselves on your local network, so the native clients and Moonlight list them
without an IP address.

## A friend outside your network

A home router lets a packet in from the internet only if something behind it has just sent one the
other way. So a friend's device can't simply call your host. But if both ends send to each other at
the same moment, each router takes the other end's packet for an answer and lets it through. For
that, each end only needs the other's public address, and that is all the **invite server** tells
them.

```mermaid A friend joins: the server introduces the two, then they connect directly
sequenceDiagram
  participant H as Your host
  participant S as Invite server
  participant D as Friend's device
  H->>S: invite is open
  S-->>H: your public address
  D->>S: asks to join
  S->>H: passes it on
  Note over H: you approve
  H->>S: yes, and where I am
  S->>D: passes it on
  H->>D: opens your router
  D->>H: opens their router
  D->>H: connects, then streams
```

1. While an invite is open, the host sends the server a small packet every 20 seconds. The server
   answers with the public address the host sends from.
2. The friend's device asks to join through the server, and says where it is. The host shows it in
   the console and waits for you.
3. Once you approve, the host's answer carries its own address, and both ends send to each other for
   a few seconds. That opens both routers.
4. The device connects to the host over that opening and checks the host's certificate against the
   invite link. From here on it is a stream like any other, and the server has no part in it.

What the two ends tell each other through the server is encrypted with a key from the invite link,
which the server never gets. The opening lasts as long as the connection, so each later connect
goes through the same steps; your approval is only needed once while the device's access lasts.

On a host with [seats](/docs/profiles#what-a-seat-can-do), a friend who picks a seat's profile is
sent on to that seat's host, which answers on a port of its own. Before the host sends them there,
the seat's host asks the server for its public address and sends to the friend's device, so the
routers open for that port too. The device then connects to the seat from the same port it reached
the host from.

This works over IPv4 through ordinary home routers. A router or carrier that picks a new port for
every destination breaks step 3, and there is no relay to fall back on. How to invite someone:
[Friends over the internet](/docs/friends-over-the-internet).

## Several devices at once

A host streams to several clients at the same time, each on its own display at its own mode. See
[Multiple devices](/docs/configuration#multiple-devices-at-once).
