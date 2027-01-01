---
title: How it works
description: What the host and the app do while you stream, and what the words in these docs mean.
---

Punktfunk has two parts. The **host** runs on the computer with your games. The **app** runs on the
device you play on. The game runs on the host. The app shows its picture, plays its sound, and sends
what you press back to the host.

```mermaid Picture and sound go to your device, and your input goes back to the host
graph LR
  G[Your game] --> H[Host] -->|picture and sound| A[App on your device]
```

A word you don't know is probably in [Words used here](#words-used-here).

## A virtual display, sized to your device

When a device connects, the host creates a **virtual display** for it: a screen that exists only for
the stream. It has the device's own resolution and refresh rate, so the picture fits. Games and apps
treat it as a real monitor, and you need no dummy plug. When the device leaves, the host removes the
display.

You can stream one of your real monitors instead:
[Stream a real monitor](/docs/stream-a-monitor).

What creates the display depends on the host:

| Host | How the display is made |
|---|---|
| **Windows** | Punktfunk's own display driver. It also shows the lock screen and administrator prompts |
| **macOS** | macOS creates it. Where it can't, the stream shows a mirror of the main display |
| **KDE Plasma** | KWin, the program that draws the Plasma desktop |
| **GNOME** | Mutter, the program that draws the GNOME desktop |
| **Steam's Game Mode** (SteamOS, Bazzite) | [gamescope](/docs/gamescope), in a session at the device's size |
| **[Hyprland](/docs/hyprland)**, **[sway, scroll](/docs/sway)**, **[mango](/docs/mango)**, **[Umbriel](/docs/umbriel)**, **[Aqueous](/docs/aqueous)** | The desktop itself |
| **[niri](/docs/niri)** | The desktop itself. It needs biri, a changed version of niri |

## From the game to your device

The host takes each frame that is drawn on the virtual display and turns it into video. The encoder
on the graphics card does that work, so the processor stays free for the game. A Mac host uses
VideoToolbox. On Linux and Windows, the encoder depends on the graphics card:

| Graphics card | Linux | Windows |
|---|---|---|
| **NVIDIA** | NVENC | NVENC |
| **AMD** | Vulkan Video for HEVC and AV1, VAAPI for H.264 | AMF |
| **Intel** | Vulkan Video for AV1, VAAPI for H.264 and HEVC | QSV |
| **Other** | VAAPI | Media Foundation |

Linux also has an H.264 encoder that runs on the processor. The host uses it only if you set
**Encoder** to `software`.

The host and the app agree on a video format, called the codec. The host uses the codec you chose in
the app if it can encode it. Otherwise it takes **HEVC**, then **AV1**, then **H.264**. Two things
need more than that:

- **[PyroWave](/docs/pyrowave)** is a codec for wired networks. It runs only when you choose it.
- **[HDR](/docs/hdr)** works when the host's desktop, its encoder and your device all support it.

The [Support matrix](/docs/support-matrix) has every combination.

## Pairing and trust

The first time a device connects, you pair it. Either approve the device in the web console, or type
the PIN the host shows. The host and the device then remember each other's key, so the device
connects on its own from then on. You need no account. See [Pair a device](/docs/pairing).

## Finding hosts

A host announces itself on your local network, so the apps and Moonlight can list it on their own. If
yours isn't in the list, [add it by its address](/docs/pairing#add-a-host-by-its-address).

## Several devices at once

A host streams to four devices at once. Normally each has a virtual display of its own. A fifth
device waits until one of the streams ends. See
[Multiple devices at once](/docs/configuration#multiple-devices-at-once).

Two devices normally share one desktop. For players who each want a desktop of their own, see
[Several people on one computer](/docs/several-people).

## Two protocols

A protocol is the language the host and the app speak to each other. The host has two:

- **punktfunk/2** is Punktfunk's own, and it is always on. Everything goes over one encrypted
  connection, and the video carries extra data that repairs lost packets. The [Punktfunk
  apps](/docs/clients) use it. The [browser client](/docs/browser-client) uses it too, once you turn
  on **Browser streaming** under **Host** → **Streaming**.
- **GameStream** is the protocol of [Moonlight](/docs/moonlight). It is off until you turn on
  **GameStream** under **Host** → **Streaming**. Devices pair over plain HTTP with it, so use it
  only on a [trusted
  network](/docs/security#gamestream--moonlight-compatibility-is-the-weak-crypto-path).

## Words used here

| Word | What it means |
|---|---|
| **Host** | The computer your games run on, and the Punktfunk program on it. [Install the host](/docs/install) |
| **App**, **client** | The Punktfunk program on the device you play on. "Client" also covers Moonlight and browsers. [What each app does](/docs/clients) |
| **Device** | The phone, tablet, TV, handheld or computer you play on. |
| **Stream**, **session** | The picture, sound and input between the host and one device, from connect to disconnect. |
| **Web console** | The host's page in a browser, on port 47992. You change the host's settings there. [The web console](/docs/web-console) |
| **Controller interface** | The app's full-screen interface for a controller or a TV remote. **Punktfunk Console** in the app menu opens it. |
| **Quick actions** | The wheel of actions you can open over a stream. [Quick actions](/docs/shortcuts#the-quick-action-dial) |
| **Profile** | A person who plays on the host, with a name and a picture. [Profiles](/docs/profiles) |
| **Seat** | A desktop of a player's own on the host, so several people can play at the same time. [Several people on one computer](/docs/several-people) |
| **Preset** | A set of saved app settings, for example one for the TV and one for the train. [Presets](/docs/presets-and-links) |
| **Display preset** | A choice on the console's **Displays** page, such as **Desk PC**, for what happens to the host's monitors. [Monitors and virtual displays](/docs/virtual-displays) |
| **Access level** | What a device may do on the host: Full control, Controller only, View only or Custom. [Access levels](/docs/access-levels) |
| **Invite** | A link that lets a friend's device stream from your host over the internet. [Friends over the internet](/docs/friends-over-the-internet) |
| **Virtual display** | A screen the host creates for a device. [Monitors and virtual displays](/docs/virtual-displays) |
| **Kept screen** | A virtual display that stays for a while after its device disconnects, so the device can come back to it. [After a device disconnects](/docs/virtual-displays#keep-alive) |
| **Status icon** | The Punktfunk icon beside the clock on the host. On a Mac it is in the menu bar. |
| **Game Mode** | Steam's full-screen mode on SteamOS and Bazzite. [Steam Game Mode](/docs/gamescope) |
| **gamescope** | Valve's program that Game Mode runs in. The host can also start it for a single game. [Steam Game Mode](/docs/gamescope) |
| **Compositor** | The program that draws the screen of a Linux desktop, such as KWin for KDE Plasma. |
| **Encoder** | The part of a graphics card that turns frames into video. [Encoders](/docs/support-matrix#encoders) |
| **GameStream** | The protocol of Moonlight apps. [Moonlight](/docs/moonlight) |
| **Headless** | With no monitor connected, and often with nobody logged in. |
| **Canary** | The preview version. It gets changes before a release does. [Release channels](/docs/channels) |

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
4. The device connects to the host through that opening and checks the host's certificate against
   the invite link. From here on it is a stream like any other, and the server has no part in it.

What the two ends tell each other through the server is encrypted with a key from the invite link,
which the server never gets. The routers stay open only as long as the connection, so each later
connect goes through the same steps. You don't have to approve the device again while its access
lasts.

On a host with [seats](/docs/profiles#what-a-seat-can-do), each seat answers on a port of its own.
When a friend picks a seat's profile, the host and the friend's device open the routers for that
port in the same way. Then the device connects to the seat.

This works over IPv4 through ordinary home routers. A router or carrier that picks a new port for
every destination breaks step 3, and no other server can carry the stream in its place. How to
invite someone: [Friends over the internet](/docs/friends-over-the-internet).
