---
title: Architecture
description: How a frame reaches the screen and an input event comes back, what runs on a host, and the rules every change keeps.
---

Follow a frame from the host's GPU to a client's screen and an input event back, see which
processes do the work, and learn the rules a change must keep. If you have never streamed with
Punktfunk, read [How it works](/docs/how-it-works) first.

Two pages go deeper. [How a session works](/docs/developers/sessions) covers what crosses the
network, and the [Code map](/docs/developers/code-map) says which directory holds what.

## A frame, host to glass

By default every session gets its own virtual display at the client's resolution and refresh
rate. The host can also [stream one of its real monitors](/docs/stream-a-monitor) instead. With a
hardware encoder a frame stays on the GPU from capture to encode. From capture to the network,
native threads handle it, never an async runtime.

```mermaid The host half: a virtual display to packets
graph LR
  VD[Virtual display<br/>pf-vdisplay] --> CAP[Capture<br/>pf-capture] --> ENC[Encode<br/>pf-encode] --> TX[Send<br/>punktfunk-core]
```

```mermaid The client half: packets to a picture
graph LR
  RX[Receive<br/>punktfunk-core] --> DEC[Decode<br/>pf-client-video] --> PRES[Present<br/>pf-presenter]
```

| Stage | What happens | Crates |
|---|---|---|
| Virtual display | The client's hello names `WxH@Hz`. The host creates an output at that mode and removes it when the client leaves, unless the operator [keeps it](/docs/virtual-displays#keep-alive). | `pf-vdisplay` |
| Capture | The frame arrives as a GPU buffer, not as pixels in memory. | `pf-capture`, `pf-zerocopy` |
| Encode | One encoder backend turns the picture into an access unit, which is one encoded frame. | `pf-encode`, `pf-encode-win`, `pf-encode-core` |
| Send | The access unit is split into packets, given error correction, encrypted and paced onto UDP. | `punktfunk-core` |
| Receive | Packets are decrypted, reordered and repaired back into the access unit. | `punktfunk-core`, `pf-client-core` |
| Decode | The client tries the platform's hardware decoders in order, then a CPU decoder. The code calls this order the ladder. | `pf-client-video`, `pf-vkdecode`, `pf-vaapi`, `pf-v4l2dec`, `pf-dxvadec`, `pf-bitstream` |
| Present | The picture is drawn in step with the display's refresh, with the overlay on top. | `pf-presenter`, `pf-console-ui` |

Audio rides the same session: desktop audio goes to the client as Opus, or as uncompressed PCM
when the client asks for lossless audio, and the client's microphone comes back.

### The same pipeline on each host

| | Linux | Windows | macOS |
|---|---|---|---|
| Virtual display | The compositor's own: KWin, Mutter, Hyprland, niri, Umbriel, mango, Aqueous, wlroots, gamescope | The `pf-vdisplay` IddCx driver | `CGVirtualDisplay` where macOS has it, else a mirror of the main display |
| Capture | dmabufs over `ext-image-copy-capture-v1`, else PipeWire | The driver pushes frames; Windows Graphics Capture for a mirrored or shared screen | ScreenCaptureKit |
| Encode | NVENC, Vulkan Video, VAAPI, PyroWave, software openh264 | NVENC, AMF, QSV, Media Foundation, PyroWave, inside the driver's process (the capture worker's for a mirrored screen) | VideoToolbox |
| Input | A uinput mouse, plus libei, KWin fake input, or the wlroots virtual pointer and keyboard; controllers over uinput, uhid or USB/IP | A UMDF HID mouse and keyboard, `SendInput` for text; UMDF controllers | CoreGraphics events; controllers as `IOHIDUserDevice` |
| Audio | A PipeWire sink the host owns | WASAPI loopback | A Core Audio process tap |

Four traits keep these platform differences out of the session code. To support another
compositor, capture source, encoder or input method, you implement one of them:

| Trait | Crate |
|---|---|
| `VirtualDisplay` | `pf-vdisplay` |
| `Capturer` | `pf-capture` |
| `Encoder` | `pf-encode-core` |
| `InputInjector` | `pf-inject` |

On Windows the virtual display driver does the encoding, inside WUDFHost, the process Windows runs
user-mode drivers in. It hands access units to the host through shared memory.
`crates/host/pf-driver-proto` defines that contract. The host refuses a driver older than
`MIN_DRIVER_PROTOCOL_VERSION` or newer than itself, so one installer ships both.

### The same pipeline on each client

| Client | Decode | Present |
|---|---|---|
| Linux, Windows | Vulkan Video, VAAPI, V4L2 or D3D11VA, then CPU openh264 or rav1d. PyroWave decodes in Vulkan compute. | An SDL3 window with a Vulkan swapchain, and a Skia overlay |
| Apple | VideoToolbox. PyroWave decodes in Metal compute. | Metal |
| Android | `AMediaCodec`. PyroWave decodes in Vulkan compute. | A `SurfaceView` |

The Linux and Windows apps are thin shells: each starts `punktfunk-session`, which owns the
stream window. The Apple and Android apps link `punktfunk-core` themselves. The browser, TV and
games-console clients live in [their own repositories](/docs/developers#what-gets-built-on-it).

## An input event, glass to host

```mermaid An input event's way to the game
graph LR
  CAP[Capture<br/>client] --> SEND[Send<br/>punktfunk-core] -->|QUIC| INJ[Inject<br/>pf-inject] --> APP[Game or desktop]
```

1. The client captures keyboard, mouse, touch, pen and controllers.
2. `punktfunk-core` sends them over the QUIC connection. Pointer motion and controller state go as
   datagrams, where the newest one wins. Key and mouse-button presses go on the control stream,
   which resends what gets lost.
3. The host hands them to `pf-inject`, which makes them real input for the session's desktop.
4. Rumble, lights and other controller feedback go back to the client on the same connection.

## What runs on a host

```mermaid One host process serves every plane
graph LR
  subgraph Callers
    CLIENT[Native clients]
    MOON[Moonlight]
    CON[Web console]
    RUN[Plugin runner]
    CTL[CLI and status icon]
  end
  subgraph PROC[punktfunk-host serve]
    PF2[punktfunk/2 plane]
    GS[GameStream plane]
    API[Management API]
  end
  CLIENT --> PF2
  MOON --> GS
  CON --> API
  RUN --> API
  CTL --> API
```

| Process | Does |
|---|---|
| `punktfunk-host serve` | Every session, both protocols, the management API, the game library |
| `punktfunk-encode-worker` | Linux: PyroWave encoding, and the GPU import and color conversion that NVENC needs, at raised GPU priority |
| `punktfunk-capture-worker` | Windows: capture and encode of a mirrored or shared screen, as the signed-in user |
| The UMDF drivers | Windows: the virtual display, which also encodes, plus controllers, mouse and touchpad |
| The web console (`web/`) | The admin pages, served on Bun. The console's server holds the admin token and passes `/api/**` on to the host, so the token never reaches the browser |
| The plugin runner (`sdk/`) | Each plugin in a sandbox of its own, on Bun |
| `punktfunk-tray` | The status icon |
| `punktfunk-seats` | Linux: a root daemon that starts one host per seat ([Multi-seat](/docs/developers/multi-seat-contract)) |

## Two protocols

Both run in one `punktfunk-host serve` process.

| | `punktfunk/2` | GameStream |
|---|---|---|
| Clients | The native clients | Moonlight |
| On | Always | `serve --gamestream` or the **GameStream** setting, trusted LAN only |
| Control | QUIC: pairing, mode changes, clock sync, adaptive bitrate, clipboard | HTTPS pairing, RTSP, ENet |
| Video | Raw UDP on the QUIC port | UDP on a port of its own |
| Error correction (FEC) | Leopard Reed–Solomon over GF(2¹⁶), up to 65535 packets a block | Reed–Solomon over GF(2⁸), at most 255 packets a block |
| Discovery | mDNS `_punktfunk._udp` | mDNS `_nvstream._tcp` |
| Code | `punktfunk-core`, `punktfunk-host/src/native*` | `punktfunk-host/src/gamestream` |

`--webtransport`, or the **Browser streaming** setting, adds a third plane, which serves
`punktfunk/2` to the browser client at `/pf2`. Building with
`--no-default-features --features pyrowave` leaves the GameStream code out of the host. Port
numbers are on [Ports](/docs/ports).

## Rules every change keeps

| Rule | What it means |
|---|---|
| One core, linked everywhere | Protocol, FEC and crypto live once, in `punktfunk-core`. Swift and C reach it through the versioned C ABI `punktfunk-ffi`; Kotlin through a JNI crate in `clients/android/native`. |
| No async on the hot path | The per-frame pipeline runs on native threads. `tokio` and `quinn` sit behind the `quic` feature and serve the control plane only. |
| The virtual display runs at the client's mode | The host scales the picture only when the client names a smaller view than its mode. Any other scaling happens in the client's presenter. |
| Host and client never depend on each other | `crates/core` and `crates/codec` serve both sides. `scripts/ci/check-crate-groups.py` fails CI on a `client` crate that pulls in a `host` one, or the reverse. |
| Each version moves alone | The ALPN (`pkf2`) versions the wire, `ABI_VERSION` the C surface, and `PROTOCOL_VERSION` in `pf-driver-proto` the Windows driver. Bump each one only when its own contract changes. |
| Resolve once | A session picks its encoder backend once, at the handshake, and every rebuild inside the session reads that choice. The capture and encode crates read each `PUNKTFUNK_*` switch in one file, once per open. |
| Model and shell | A decision that has needed more than one fix becomes a pure model: an enum state, a `step` from an observation to actions, and a table test whose rows name the fixes they pin. The shell around it samples the OS and carries out the actions. |

The reasoning behind the last two, and behind the capture contract, is in
[`docs/adr/`](https://git.unom.io/unom/punktfunk/src/branch/main/docs/adr).
