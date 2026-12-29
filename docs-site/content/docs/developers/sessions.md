---
title: How a session works
description: What crosses the network in a punktfunk/2 session — pairing, the handshake, which traffic rides which carrier, and recovery from packet loss.
---

Learn what a client and a host say to each other, from the first pairing to a lost packet, so you
can change the protocol or debug a session. This page covers `punktfunk/2`, Punktfunk's own
protocol, which lives in `crates/core/punktfunk-core`. Moonlight's protocol, GameStream, is separate
code in the host.

## Trust comes first

Each side has a long-lived self-signed certificate, and its SHA-256 fingerprint is its identity.
There is no account, certificate authority or cloud. Pairing binds two fingerprints together
once:

```mermaid Pairing with a PIN
sequenceDiagram
  participant U as You
  participant C as Client
  participant H as Host
  H-->>U: shows a PIN
  U->>C: types the PIN
  C->>H: PairRequest
  H-->>C: PairChallenge
  C->>H: PairProof
  H-->>C: PairResult
```

The exchange is SPAKE2 with both fingerprints as its identities. The two sides agree only when
they share the PIN and saw the same two certificates, so someone in the middle gets one guess
and nothing to crack offline.

Afterwards each side keeps the other's fingerprint. Every later connection is TLS with both
certificates, and each side accepts only the fingerprint it kept. The code calls a kept fingerprint
a **pin**. A browser has no client certificate: it pairs a device key instead and signs a challenge
from the host once per session.

Each side has two certificates, and they do different jobs:

- The **ML-DSA-87** certificate authenticates, with a post-quantum signature. The client offers no
  other one, and the host refuses a client that offers only P-256.
- The **P-256** certificate gives a host its name. Apps key a saved host by that fingerprint, and
  the network advert carries both, as `fp` and `pq`. A name proves nothing, so an app that shows a
  fingerprint to compare shows the ML-DSA-87 one.

A client can also skip the PIN: it connects with its certificate, and the operator approves it in
the console. What each proves is on [Security](/docs/security#what-protects-you).

## One port, two kinds of packet

A session uses one UDP port. QUIC carries everything that needs ordering or reliability. Video
rides beside it as raw packets on the same socket, so a frame never waits on a stream or enters
an async runtime.

```mermaid How the shared socket tells packets apart
graph TD
  SOCK[UDP socket] --> DEMUX[First byte]
  DEMUX -->|0x00 to 0x0F| MEDIA[Media packet]
  DEMUX -->|0x10| INV[Invite packet]
  DEMUX -->|0x40 to 0xFF| QUIC[QUIC packet]
  MEDIA --> SESSION[Session: open, repair, reassemble]
  QUIC --> CTRL[Streams]
  QUIC --> DG[Datagrams]
```

Invite packets let a [friend outside your network](/docs/how-it-works#a-friend-outside-your-network)
in before there is a connection. They are the exchange with the invite server, and the packets that
open both routers. They use the session's own socket, because a router lets packets in only for the
socket that sent some out.

A browser has no raw UDP. It connects over WebTransport, and its video comes as QUIC datagrams.

## The handshake

The client opens the control stream and the two settle the session in three frames:

```mermaid The handshake on the control stream
sequenceDiagram
  participant C as Client
  participant H as Host
  C->>H: ClientHello
  H-->>C: ServerHello
  C->>H: Ready
  H->>C: video packets
```

| Frame | Says |
|---|---|
| `ClientHello` | What the client is and wants: display mode, the codecs and color formats it decodes, audio layout, controller type, a bitrate, a game to launch |
| `ServerHello` | What the host chose: mode, codec, bit depth and color, error-correction settings, packet size, media cipher, audio format, and what the device may do (its grants) |
| `Ready` | The client's decoder and reassembler exist; send the first frame |

Build the decoder from what the host chose, never from what the client asked for. A capability
is in force only once one side offered it and the other agreed.

A [controller-only session](/docs/developers/session-process#controller-only) opens with `PadHello`
in place of `ClientHello`. It has the same fields, and the host then makes no display and sends no
video.

Both sides then derive the media keys from the TLS exporter of this connection. No key crosses
the wire.

The host can answer a `ClientHello` four other ways:

| Frame | Means |
|---|---|
| `Pending` | The operator is still deciding about this device. It repeats until they do. |
| `Redirect` | Dial this other address instead, pinned to the certificate it names. A host that runs [seats](/docs/developers/multi-seat-contract) sends a player to their seat's host this way. |
| `Rollover` | Only from a host that still admits P-256: it holds the ML-DSA-87 pin the client offered, so dial again with the ML-DSA-87 certificate. |
| `Refused` | Why the close that follows happens, as a code and a sentence the client shows. |

## What travels where

State, such as where the pointer is, goes into datagrams: the newest one wins, and a lost one is
never resent. An event that must not be lost, such as a key press, goes on a stream.

| Traffic | Carrier | When a packet is lost |
|---|---|---|
| Video | Raw UDP, with error correction | Repaired, or [recovered](#when-packets-are-lost) |
| Audio, microphone, controller audio | QUIC datagram | Never resent |
| Pointer motion, controllers, scroll, pen, touch moves | QUIC datagram | The next one replaces it |
| Key and mouse-button presses and releases, typed text | Control stream | Resent |
| Rumble, lights, cursor position, HDR metadata, host timing | QUIC datagram | The next one replaces it |
| The client's receive reports and repair asks | QUIC datagram | Repeated a few times; the host acts once |
| Mode change, bitrate, clock sync, cursor images, clipboard offers, host load | Control stream | Resent |
| Clipboard contents and files | One QUIC stream per transfer | Resent |
| [Management API](/docs/developers/management-api) calls from a paired client | One QUIC stream per request | Resent |

## A frame on the wire

```mermaid From one encoded frame to sealed packets
graph LR
  AU[Access unit] --> BLK[FEC blocks] --> SH[Shards] --> PKT[Sealed packets]
```

1. The encoder emits an access unit: one encoded frame.
2. The core splits it into blocks of packet-sized shards and adds recovery shards, with
   Leopard Reed–Solomon over GF(2¹⁶). A block survives losing as many shards as it has recovery
   shards.
3. Each shard is sealed into a packet with AES-128-GCM, or ChaCha20-Poly1305 for a client
   without hardware AES. The packet number is authenticated, and a sliding window drops replays.
4. The host paces the packets out on one clock, at the rate the link carries.
5. The client opens them, puts them in order, rebuilds missing shards and hands the decoder a
   whole access unit.

## When packets are lost

```mermaid What happens to a lost packet
graph TD
  LOSS[Packets lost] -->|enough shards left| FEC[FEC rebuilds the frame]
  LOSS -->|too many gone| HOLD[Client holds the last good picture]
  HOLD --> ASK[Client asks the host for a repair]
  ASK --> FIX[Host sends a clean picture]
  FIX --> LIFT[Client shows pictures again]
```

1. **Error correction** absorbs short losses. Nothing above the core notices.
2. **A frame that can't be rebuilt** would make every later frame wrong, because each one
   builds on the last. A hardware decoder conceals the gap and returns a gray picture, so the
   client holds the last good picture instead and asks the host for a repair.
3. **The host answers** with a clean picture, and which kind depends on its encoder: a recovery
   anchor (a frame built on an older reference the client still has), an intra-refresh wave that
   sweeps the picture clean over a few frames, or a keyframe.
4. **The client lifts the freeze** only on proof: a keyframe, an anchor that decoded, or the end
   of a wave that began after the loss.
5. **Loss from a link that is too full** lowers the bitrate:
   [the client reports, the host decides](#the-client-reports-the-host-decides).

PyroWave skips steps 2 to 4: every frame is a keyframe, so a loss costs one frame.

## The client reports, the host decides

The client says what it saw of every frame and judges nothing. The host knows when each frame left
and how long it took to encode, so it can tell which stage is the narrowest: the link, the encoder,
the decoder or the mode itself. That stage sets how many bytes a frame may have, and the host adjusts
the encoder and the pace of its packets to it.

```mermaid Who says what about the bitrate
sequenceDiagram
  participant C as Client
  participant H as Host
  H->>C: opening train
  C->>H: report: how it arrived
  H->>C: video frame
  C->>H: report: arrival, decode
  H->>C: next frame, resized
  H-->>C: RateLine
```

| Message | Carrier | Says |
|---|---|---|
| Opening train | Raw UDP | 32 packets before the first frame, and again after a [pause](#while-it-streams), so the host learns the link's speed. The host waits at most 250 ms for their report. |
| Frame report, `DGRAM_FRAME_REPORT` | QUIC datagram, client to host | When a frame's packets arrived, when the frame went into the decoder, when its picture came out. Each datagram repeats the newest three of each. |
| `RateLine` | Control stream, host to client | The rate in force and what sets it, each time either changes. The overlay shows it. |
| `SetBitrate` with `by_user` | Control stream, client to host | The user's own choice: a fixed rate, or 0 for Automatic. |

Both sides must have two feature bits: `FEATURE_FRAME_REPORT` (53) and `FEATURE_HOST_DECIDES` (54).
The host offers the second while **New Automatic bitrate** (`PUNKTFUNK_HOST_ABR`) is on. Otherwise the
controller in the client's core decides: it measures the link, asks for a rate with `SetBitrate`, and
the host answers `BitrateChanged` with the rate in force. That is the previous Automatic of
[Bitrate](/docs/configuration#bitrate).

The host writes a record of every session, whoever decides.
[`abr-record`](/docs/host-cli#abr-record) prints one, and `--replay` runs the host's rule over the
same facts.

## While it streams

| Change | Frames | Result |
|---|---|---|
| A new resolution or refresh rate | `Reconfigure`, `Reconfigured` | The host moves or rebuilds the display and rebuilds the encoder; the first frame in the new mode is a keyframe. A display that can't change keeps its mode, and `Reconfigured` names it. |
| Bitrate | `RateLine`, or `SetBitrate` and `BitrateChanged` | [The host decides](#the-client-reports-the-host-decides), or the client does. |
| The client shows no video, such as with its app in the background | `VideoPause` | The host captures on but encodes and sends no video, for any screen. Sound, input and the session go on. When the client wants video again, it starts with a keyframe, after a new opening train where the host decides the rate, and no sooner than a second after its last start. Both sides must have `FEATURE_VIDEO_PAUSE` (61). |
| Clock sync | `ClockProbe`, `ClockEcho` | The clock offset between the two machines, which the latency figures need. Timestamps run on a per-session clock. |
| The operator changes a device's grants | `AccessUpdate` | The client learns its new grants. The host enforces them either way. |
| The host's load changes | `HostLoad` | The client's statistics overlay shows it |

## The statistics overlay

The core does the measuring and the layout, and the client only draws. About once a second the
client closes a window: it asks the core to sum up what it measured since the last one. The core
keeps the last minute of these windows for the charts.

```mermaid From measurements to the overlay
graph TD
  HOST[Host load sampler] -->|HostLoad| STATS[Stats]
  DEV[Device battery] --> STATS
  STATS --> HIST[History]
  HIST --> PANEL[Panel] --> UI[Client draws it]
```

- A client that shows host load offers `FEATURE_HOST_LOAD`; the core's client does in every
  session. The host then sends `HostLoad` (`cpu_pct`, `gpu_pct`, 0 to 100, each optional) when a
  figure changes, at most once a second. One sampler serves all sessions, and runs only while a
  session listens.
- `Stats::set_battery` hands the core this device's battery, which only the client can read.
- `History` holds the newest 60 windows, one `Sample` each. A `None` figure was not measured.
- `hud::panel` returns a `Chip` (Compact) or a `Grid`: a head, three columns of sections with
  rows and charts, and a foot. `hud::format` returns the figures as text lines.
- `encode_panel` writes the panel for a toolkit outside Rust, one tab-separated record a line.
  `clients/shared/stats-panel-vectors.json` holds the cases every decoder is tested
  against.

## How the wire grows

- A frame is a type, a length and fields; a field is a tag, a length and a value. A reader skips
  a type or a tag it doesn't know, so a message grows by adding a tag. Nothing is positional.
- Every number on the wire is allocated in `quic/v2/registry.rs` and never reused. A test fails
  until a new one is in its table.
- The ALPN, `pkf2`, is the only breaking version. A client that offers only the older `pkf1` can
  still pair, and is refused anything else with a code it shows as "update both".

## Read the code

Paths are under `crates/core/punktfunk-core/src/`.

| Concept | Where |
|---|---|
| Handshake values | `quic/handshake.rs`, `quic/caps.rs`, `quic/v2/hello.rs` |
| Pairing | `quic/pairing.rs`, `quic/pake.rs` |
| Every wire number | `quic/v2/registry.rs` |
| Control stream messages | `quic/control.rs` |
| Datagrams | `quic/datagram.rs`, `input.rs` |
| Packets and error correction | `packet/`, `fec/` |
| Sealing and replay protection | `crypto.rs`, `session/replay.rs` |
| The two data-plane state machines | `session.rs` |
| The shared socket | `transport/shared.rs` |
| Invites | `crates/core/pf-invite`, `crates/host/punktfunk-host/src/invites/` |
| Loss recovery | `client/recovery.rs`, `reanchor.rs` |
| The host's bitrate rule | `abr/frame_rule.rs`, run by `crates/host/punktfunk-host/src/native/abr.rs` |
| The client's bitrate controller | `abr/controller.rs` |
| The statistics overlay | `hud.rs`, `hud/panel.rs`, `hud/history.rs` |
| Host load sampling | `crates/host/punktfunk-host/src/telemetry/host_load.rs` |
| The client worker | `client/pump.rs` |
| A session's phases on the host | `crates/host/punktfunk-host/src/native.rs` |
