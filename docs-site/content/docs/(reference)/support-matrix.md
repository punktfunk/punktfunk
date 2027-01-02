---
title: Support matrix
description: What works with your host's desktop, your graphics card and your app, in tables.
---

Look up whether a feature works with your host's desktop, your graphics card and your app. Find your
row in a table and read across.

## Legend

| | Meaning |
|---|---|
| ✅ | Works. |
| ⚠️ | Works with a limit. The numbered note under the table says which. |
| ❌ | Doesn't work, and no setting changes that. |
| ❓ | Depends on your Moonlight app. |
| — | Doesn't apply. |

For codecs, 10-bit and 4:4:4, a ✅ means that Punktfunk supports it. Your graphics card and its
driver have to support it too, and Punktfunk checks that when a stream starts. Some features need
something from the host and from the app:
[Things both ends have to agree on](#things-both-ends-have-to-agree-on).

## Host platforms

A host runs on **Linux**, **Windows** or **macOS**. Phones, tablets, TVs and game consoles can only
receive a stream.

### Display and capture

Each stream gets a virtual display of its own, with the resolution and refresh rate of your device.
See [Monitors and virtual displays](/docs/virtual-displays).

| Host | Own virtual display | Stream a real monitor | With no monitor connected |
|---|---|---|---|
| Windows 11 22H2+ | ✅ ¹ | ✅ ² | ✅ |
| macOS 15+ (Apple silicon) | ✅ | ✅ | ⚠️ ¹⁵ |
| KDE Plasma (KWin) | ✅ | ✅ | ✅ |
| GNOME (Mutter) | ✅ | ✅ | ✅ |
| gamescope (SteamOS · Bazzite) | ✅ ³ | ⚠️ ⁴ | ✅ |
| sway · scroll | ✅ ⁵ | ✅ | ⚠️ ⁶ |
| Hyprland | ✅ | ✅ | ⚠️ ⁶ |
| niri (biri) | ✅ ⁷ | ✅ | ✅ ⁸ |
| Umbriel | ✅ ⁹ | ✅ | ⚠️ ¹⁰ |
| mango | ✅ ¹¹ | ✅ | ⚠️ ¹² |
| Aqueous | ✅ ¹⁷ | ✅ | ⚠️ ¹² |
| Cinnamon (Mint · LMDE) | ❌ ¹³ | ❌ | ❌ |
| COSMIC (Pop!_OS) | ❌ ¹⁶ | ❌ | ❌ |
| River, dwl, others | ❌ ¹⁴ | ❌ | ❌ |

1. Needs Windows 11 22H2 (build 22621) or newer; the installer refuses anything older. Each device
   counts as a monitor of its own. Windows remembers display settings for each one, and HDR games
   adjust to that device's screen.
2. The pointer is part of the picture. Permission prompts and the lock screen aren't shown. See
   [Stream a real monitor](/docs/stream-a-monitor).
3. The host starts gamescope at your device's size, or restarts the computer's own Game Mode at that
   size (SteamOS, Bazzite). It can also join a gamescope that is already running. If that computer
   has a screen connected, the size stays as it is and you see the same picture as on the screen. See
   [gamescope](/docs/gamescope).
4. Only while gamescope shows on a real screen, such as Game Mode on a TV or a handheld.
5. See [Sway](/docs/sway).
6. The desktop asks which screen to share. The host answers that question by itself: it sets one key
   in the config of the desktop's portal and keeps a backup of the file.
7. Needs [biri](/docs/niri#get-biri), a version of niri that can create virtual displays. With
   ordinary niri you can stream only a [real monitor](/docs/stream-a-monitor).
8. This covers a computer whose monitors are all switched off in niri.
9. Needs a graphics card that can encode video. See [Umbriel](/docs/umbriel).
10. Umbriel starts without a monitor. Whether it can stream that way isn't confirmed.
11. Needs a graphics card that can encode video. See [mango](/docs/mango).
12. Not confirmed without a monitor connected.
13. Cinnamon can't create a virtual display. A computer with Mint or LMDE can still stream games,
    each in a gamescope of its own: see
    [Requirements](/docs/requirements#cinnamon-linux-mint-and-lmde).
14. River takes mouse and keyboard input, but the host can't capture its picture.
15. The host is an app that runs while you are logged in. Turn on automatic login for a Mac that
    nobody sits at. See [macOS host](/docs/macos-host).
16. COSMIC can't create a virtual display. Its games can still stream, each in a gamescope of its
    own: see [COSMIC and Pop!_OS](/docs/cosmic).
17. Needs a graphics card that can encode video. See [Aqueous](/docs/aqueous).

### Input, cursor and HDR

| Host | Input backend | Approval dialog | Client-drawn cursor | HDR10 source |
|---|---|---|---|---|
| Windows | virtual HID device ¹¹ | none ¹ | ✅ ² | ✅ ³ |
| macOS | system events ¹⁵ | once ¹⁶ | ✅ ¹⁷ | ✅ ¹⁸ |
| KDE Plasma (KWin) | KWin fake input | none ⁴ | ✅ | ❌ ⁵ |
| GNOME (Mutter) | libei, direct to Mutter | none | ✅ ⁶ | ⚠️ ⁷ |
| gamescope | libei (gamescope's own) | none | ⚠️ ⁸ | ⚠️ ⁹ |
| sway · scroll | wlroots virtual pointer + keyboard | none | ❌ ¹⁰ | ⚠️ ¹⁴ |
| Hyprland | wlroots virtual pointer + keyboard | none | ❌ ¹⁰ | ✅ ¹³ |
| niri (biri) | wlroots virtual pointer + keyboard | none | ❌ ¹² | ❌ ⁵ |
| Umbriel | wlroots virtual pointer + keyboard | none | ❌ ¹² | ❌ ⁵ |
| mango | wlroots virtual pointer + keyboard | none | ❌ ¹² | ❌ ⁵ |
| Aqueous | wlroots virtual pointer + keyboard | none | ❌ ¹² | ❌ ⁵ |

1. The host has to run in the Windows session of the person who is signed in. The installed service
   does that. A host you start over SSH can't: see [Windows host](/docs/windows-host).
2. The display driver has to report the pointer to the host. If it can't, the pointer is part of the
   picture.
3. The host turns on HDR for the stream's display, so it also works from an SDR desktop. Your
   graphics card has to encode 10-bit, and the app has to ask for HDR: see [HDR](/docs/hdr).
4. KDE Plasma lets the installed host capture and control the desktop, so nobody has to click
   **Allow** on the computer.
5. Virtual displays on these desktops are 8-bit, so they can't be HDR.
6. Always on. GNOME doesn't reliably draw the pointer into a virtual display, so the host sends it
   separately.
7. Virtual displays are SDR. Streaming a real HDR monitor on GNOME 50 or newer is HDR in Moonlight
   only: see [HDR](/docs/hdr).
8. Needs Punktfunk's own build of gamescope, `punktfunk-gamescope` (patch 2 or newer), in a session
   this host started or manages. Otherwise the pointer is part of the picture.
9. Needs `punktfunk-gamescope` in a session this host started or manages. A gamescope that was already
   running streams in SDR. See [HDR on gamescope](/docs/gamescope#hdr-on-gamescope).
10. These desktops don't hand out the pointer separately, so it is always part of the picture.
11. Mouse and keyboard look like USB devices to Windows, so games that refuse simulated input take
    them. Text, touch and pen are simulated. So are mouse and keyboard on a seat, and the pointer
    away from the main monitor.
12. The host doesn't send the pointer separately here, so it is always part of the picture.
13. Needs Punktfunk's capture plugin for Hyprland. A virtual display is then HDR when the app asks for
    it, and a monitor in HDR mode streams HDR. See
    [HDR on Hyprland](/docs/hyprland#hdr-on-hyprland).
14. Virtual displays are 8-bit. A real monitor in HDR mode streams HDR if the desktop reports the
    monitor's colors.
15. Keyboard, mouse, stylus and touch arrive as system events, and a stylus works as a drawing tablet.
    On touch, a tap clicks, moving a finger scrolls, a long press right-clicks, and two fingers zoom
    and rotate. Games that read input through Apple's GameController don't see these events:
    [Input](/docs/input) has a virtual mouse and keyboard for them.
16. macOS asks you to allow screen recording, system audio, and control of keyboard and mouse. The
    host's setup window takes you through it. See [macOS host](/docs/macos-host).
17. As long as macOS hands out the pointer's image. Otherwise the pointer is part of the picture.
18. A virtual display is HDR when the app asks for it, and a monitor in HDR mode streams HDR. See
    [HDR](/docs/hdr).

### The oldest versions that work [#version-floors-worth-knowing]

| You need at least | Because |
|---|---|
| **Windows 11 22H2** (build 22621) | The display driver needs it. The installer refuses anything older. |
| **macOS 15** on Apple silicon | The host app doesn't start on older systems or on Intel Macs. |
| **KDE Plasma 6.5.6** | Only for KWin started without a monitor (`kwin_wayland --virtual`). An ordinary Plasma session has no such limit. |
| **KDE Plasma 6.6** | Only for more than 60 Hz on a virtual display. |
| **sway 1.8** | Older versions can't remove the virtual display when the stream ends. |
| **biri** from 2026-09-04 | Older builds can crash niri when a virtual display is removed. See [niri](/docs/niri#get-biri). |
| **Umbriel** from 2026-09-28 | Older builds can't create virtual displays. See [Umbriel](/docs/umbriel#install). |
| **mango 0.17.1** | The host refuses older versions, because they don't name the displays they create. |
| **Aqueous 1.8.0** | Older versions can't create virtual displays. See [Aqueous](/docs/aqueous). |
| **gamescope 3.16.22** | With an older version and PipeWire 1.6 or newer, the stream shows no picture when gamescope runs without a screen. |
| **gamescope 3.16.23** | With an older version, you don't see the Steam overlay in the stream. The host warns, and streams. |

Hyprland has no minimum. If you turned on `ecosystem.enforce_permissions` there, allow the host
`screencopy`: see [Hyprland](/docs/hyprland).

## Encoders

| Host GPU | Backend | Codecs ¹ | HDR | 10-bit SDR | 4:4:4 |
|---|---|---|---|---|---|
| Windows · NVIDIA | NVENC | H.264 · HEVC · AV1 | ✅ | ✅ | ⚠️ ² |
| Windows · AMD | AMF | H.264 · HEVC · AV1 | ✅ | ✅ | ❌ ³ |
| Windows · Intel | QSV | H.264 · HEVC · AV1 | ✅ | ✅ | ❌ |
| Windows · other | Media Foundation ⁴ | H.264 · HEVC | ❌ | ❌ | ❌ |
| Windows · none | — ⁵ | — | — | — | — |
| macOS · Apple silicon | VideoToolbox | H.264 · HEVC | ✅ | ❌ | ⚠️ ⁹ |
| Linux · NVIDIA | NVENC | H.264 · HEVC · AV1 | ✅ | ✅ | ⚠️ ² |
| Linux · AMD, Intel | Vulkan Video ⁶ | HEVC · AV1 | ✅ | ⚠️ ⁶ | ❌ |
| Linux · AMD, Intel | VAAPI | H.264 · HEVC | ✅ | ✅ | ❌ |
| Any GPU | PyroWave ⁷ | wavelet | ✅ | ⚠️ ⁷ | ✅ |
| Linux · none | Software ⁸ | H.264 | ❌ | ❌ | ❌ |

1. Only what your graphics card and its driver can do. AV1 needs an NVIDIA RTX 40 series (Ada), AMD
   RX 7000 series (RDNA3), Intel Arc or newer.
2. HEVC only, where the card supports 4:4:4. It can be combined with HDR.
3. AMD's encoder can't produce 4:4:4.
4. For a graphics card that isn't from NVIDIA, AMD or Intel but can encode video, such as a
   Qualcomm Adreno. The host also uses it when a card's own encoder doesn't open. Windows on ARM64
   always uses it.
5. Windows has no software encoder. A computer whose graphics card can't encode video can't stream.
6. HEVC and AV1 where the card and driver offer them, 10-bit SDR included. Everything else goes to
   VAAPI. On Intel, Vulkan Video does AV1 only, unless VAAPI has no HEVC. To use VAAPI for
   everything, turn off **Vulkan encoding** under **Host** → **Video**
   ([Configuration](/docs/configuration#settings-in-the-web-console)).
7. [PyroWave](/docs/pyrowave) runs when you choose it in the app. It also runs when a Linux host's
   **Encoder** is set to PyroWave and the app's codec is on **Automatic**. At around 8K it sends
   4:2:0. 10-bit SDR works on Linux, and on Windows 11 24H2 or newer. A Mac host and Windows on
   ARM64 don't have PyroWave.
8. Only when you set **Encoder** to **Software** in the web console. The host never picks it by itself.
9. HEVC only. It can be combined with HDR where the Mac encodes 10-bit 4:4:4. 10-bit SDR is 4:2:0.

**To get 4:4:4**, stream HEVC from an NVIDIA or Mac host, or choose PyroWave. Turn on **Full chroma
(4:4:4)** in the app: Linux, Windows and Apple devices have it, and it is off by default
([Client settings](/docs/client-settings#video)). In Moonlight, 4:4:4 works only with
[PyroWave from a Moonlight fork](/docs/pyrowave#from-a-moonlight-client).

### How the host picks a backend

You don't have to choose an encoder. The host decides like this:

| Host | What decides |
|---|---|
| Linux | The graphics card. NVIDIA with NVIDIA's own driver uses NVENC. Every other card uses Vulkan Video for HEVC and AV1 (on Intel for AV1 only), and VAAPI for the rest. With the open-source nouveau driver, an NVIDIA card counts as one of the others. |
| Windows | The maker of the graphics card: NVIDIA uses NVENC, AMD uses AMF, Intel uses QSV. If the maker is unknown, the host takes another card in the computer that it knows, and Media Foundation if there is none. |
| macOS | Always VideoToolbox. Every Mac with Apple silicon has it. |

With more than one graphics card, the one you pick in the web console counts. On Windows, the host
ignores an **Encoder** setting that doesn't fit that card, and the web console says so.

**The codec** is the one you choose in the app, if the host can encode it. On **Automatic**, the host
takes HEVC, then AV1, then H.264.

### How the picture reaches the encoder [#zero-copy-capture-to-encode]

The picture normally stays in the graphics card's memory from the screen to the encoder. Copying it
through main memory would cost time and processor load.

- **Windows:** the display driver encodes on the graphics card. The host only sends the result.
- **macOS:** the captured picture goes straight to VideoToolbox. HDR adds one step on the graphics
  chip.
- **Linux:** VAAPI, NVENC and PyroWave read the captured picture directly. If that keeps failing, the
  host copies the picture through main memory for that stream.

### What is in the build you installed

| Build | Encoders in it |
|---|---|
| Windows installer, x64 | NVENC, AMF, QSV, Media Foundation, PyroWave |
| Windows installer, ARM64 | Media Foundation |
| macOS app | VideoToolbox |
| Linux packages (Arch, RPM, deb, Nix) | NVENC, Vulkan Video, VAAPI, PyroWave, software |
| Your own `cargo build` on Linux | VAAPI, PyroWave, software. NVENC and Vulkan Video need the features `nvenc` and `vulkan-encode`: see [Build from source](/docs/developers/build-from-source). |

## Client decode

Which video formats each app can show, and what decodes them. The apps use your device's own decoder.
Only Linux and Windows can also decode in software. No app or host contains FFmpeg.

| App | What decodes | Codecs | 10-bit / HDR | 4:4:4 |
|---|---|---|---|---|
| Linux desktop | Vulkan Video → VAAPI → V4L2 → software ¹ | H.264, HEVC, AV1, PyroWave ² | ✅ ³ | ⚠️ ⁴ |
| Windows desktop (x64, ARM64) | Vulkan Video or D3D11VA → software ¹ | H.264, HEVC, AV1, PyroWave ² | ✅ ³ | ⚠️ ⁴ |
| Steam Deck (Decky) | The Linux app ⁵ | H.264, HEVC, AV1, PyroWave ² | ✅ | ⚠️ ⁴ |
| macOS · iOS · tvOS · visionOS | VideoToolbox; Metal for PyroWave | H.264, HEVC, AV1, PyroWave ⁶ | ⚠️ ⁷ | ⚠️ ⁸ |
| Android · Android TV | MediaCodec; Vulkan for PyroWave ⁹ | H.264, HEVC, AV1, PyroWave ¹⁰ | ⚠️ ⁷ | ❌ |
| [LG TV](/docs/lg-tv), webOS 5 and newer | The TV's decoder, up to 4K at 120 Hz | H.264, HEVC, AV1 | ⚠️ ⁷ | ❌ |
| LG TV, webOS 3.5 to 4.x | The TV's decoder | H.264 | ❌ | ❌ |
| [Samsung TV](/docs/samsung-tv) | The TV's decoder, up to 1080p at 60 Hz | H.264, HEVC | ❌ | ❌ |
| [PlayStation 5](/docs/ps5) | The console's decoder and graphics chip, up to 4K at 120 Hz ¹² | H.264, HEVC, PyroWave | ⚠️ ⁷ | ❌ |
| [Nintendo Switch](/docs/nintendo-switch) | The console's decoder and graphics chip, up to 1080p at 60 Hz ¹² | H.264, HEVC, PyroWave | ❌ | ❌ |
| [Kodi](/docs/kodi) on CoreELEC | The box's Amlogic decoder, up to 1080p at 60 Hz | H.264, HEVC | ❌ | ❌ |
| [Browser](/docs/browser-client) | The browser's decoder | H.264, HEVC, AV1 ¹⁴ | ⚠️ ¹⁴ | ❌ |
| [Moonlight](/docs/moonlight) | Your Moonlight app's | What it and the host agree on | ⚠️ ¹¹ | ⚠️ ¹³ |

1. **Linux** tries Vulkan Video, then VAAPI (not on NVIDIA), then V4L2, which is the hardware decoder
   of [ARM devices](/docs/linux-arm), then software. **Windows** starts with Vulkan Video on NVIDIA
   and AMD, and with D3D11VA on everything else. If a decoder keeps failing, the app moves on to the
   next one, during a stream too. To choose one yourself, use **Video decoder** in the
   [client settings](/docs/client-settings#video) or
   [`PUNKTFUNK_DECODER`](/docs/configuration#client-side-native-clients). On a Windows PC with a
   Snapdragon X, the app uses Direct3D 11 for everything.
2. HEVC, AV1 and 10-bit need a graphics card that decodes them. Software covers H.264, and AV1 in
   8-bit if the card's decoder fails. If every HEVC decoder fails, the app reconnects with another
   codec. PyroWave needs a graphics card that can run it. On Linux with Intel graphics, also install
   `intel-media-driver`: some Mesa versions leave HEVC out of Vulkan Video, and without that driver
   the stream is then H.264 without HDR.
3. On by default. Linux shows HDR where the desktop offers it and converts the picture to SDR
   elsewhere. Windows asks for HDR only when the monitor is in HDR mode. For 10-bit SDR, the host has
   to [allow it](/docs/hdr#10-bit-sdr).
4. Turn on **Full chroma (4:4:4)** in the app. With HEVC it needs a graphics card that decodes 4:4:4,
   in practice one from NVIDIA. With PyroWave any card works. The **Detailed**
   [stats overlay](/docs/stats) shows `4:4:4→4:2:0` when the host sent 4:2:0 instead.
5. The plugin starts the Linux app, so everything about decoding is the same.
6. AV1 needs an M3 or newer Mac, or an iPhone with an A17 Pro or newer. PyroWave needs an A13 or newer
   chip, and you choose it yourself.
7. Only on a screen that shows HDR. Apple Vision Pro always asks for HDR.
8. Turn on **Full chroma (4:4:4)** in the app. The device has to decode 4:4:4, and with HEVC the host
   has to be an NVIDIA PC or a Mac.
9. The app always uses a hardware decoder, and prefers a low-latency one.
10. HEVC and AV1 need a decoder that can handle the size and refresh rate of your stream, and 10-bit
    if you ask for it. PyroWave needs a 64-bit device with Vulkan 1.3, and you choose it yourself.
11. When the host can send HDR. See [Moonlight](/docs/moonlight).
12. The decoder does H.264 and HEVC, and the graphics chip PyroWave. On a PS5, H.264 goes up to 4K at
    60 Hz. A handheld Switch shows 720p at 60 Hz.
13. PyroWave only, from a Moonlight fork that asks for it. See
    [PyroWave](/docs/pyrowave#from-a-moonlight-client).
14. HEVC and AV1 where the browser decodes them with the graphics card. HDR needs a browser with
    WebGPU and a screen that shows HDR.

## Clients and features

Linux, Windows, the Decky plugin and the `punktfunk` command stream with the same program. Mac,
iPhone, iPad, Apple TV and Apple Vision Pro share one app, and so do Android and Android TV.

### Before you connect

| App | Presets | `punktfunk://` links | Game library | Speed test | Wake-on-LAN | Updates itself |
|---|---|---|---|---|---|---|
| Linux desktop | ✅ | ✅ | ✅ ¹ | ✅ | ✅ | ⚠️ ² |
| Windows desktop | ✅ | ✅ | ✅ ¹ | ✅ | ✅ | ✅ ² |
| macOS | ✅ | ✅ | ✅ ¹ | ✅ | ✅ | ❌ ³ |
| iPhone · iPad | ✅ | ✅ | ✅ ¹ | ✅ | ✅ | ❌ ³ |
| Apple TV | ✅ ⁴ | ✅ | ✅ ¹ | ✅ | ✅ | ❌ ³ |
| Android · Android TV | ✅ | ✅ | ✅ ¹ | ✅ | ✅ | ❌ ³ |
| Decky (Steam Deck) | ⚠️ ⁵ | ❌ | ✅ ⁶ | ❌ | ✅ | ✅ ⁷ |
| LG TV | ✅ | ❌ | ✅ ¹ | ✅ | ✅ | ❌ ³ |
| Samsung TV ¹⁰ | ❌ | ❌ | ✅ ¹ | ❌ | ❌ | ❌ ³ |
| PlayStation 5 | ✅ | ❌ | ✅ ¹ | ✅ | ✅ | ❌ ³ |
| Nintendo Switch | ✅ | ❌ | ✅ ¹ | ✅ | ✅ | ❌ ³ |
| Browser | ❌ | ❌ ¹¹ | ✅ ¹ | ❌ | ✅ ¹¹ | ❌ ³ |
| `punktfunk` command | ✅ | ✅ ⁸ | ✅ | ✅ | ✅ | ❌ |
| Moonlight | ❌ | ❌ | ✅ ⁹ | ❓ | ❓ | ❓ |

1. For every host you have paired. See [Game library](/docs/game-library).
2. The app installs an update when you choose **Update now**. Some ways of installing the app don't
   allow that. You then get the command to run, or the download page:
   [Update the app](/docs/update-client#update-from-the-app).
3. You get new versions where you got the app: [Update the app](/docs/update-client#on-your-device).
4. You make them in the app's **Settings** on the Apple TV. Presets don't sync between devices.
5. The plugin uses the presets you pinned as cards in the Linux app on the same Steam Deck. You make
   and change them there.
6. In Steam's **Play from** menu, and in the app's controller interface.
7. The plugin updates itself. It also updates the app, if the way you installed the app allows it.
8. The command opens a link you give it. To open links with a click, use one of the apps.
9. Your games show up as apps in Moonlight. What else works depends on your Moonlight app.
10. The Samsung TV app doesn't find hosts by itself. You type the host's address.
11. **Copy link** in the browser copies a web address that opens the page on that host. The computer
    the page runs on finds the hosts, and wakes them.

### Input while you stream

| App | Controllers | Rumble | Gyro · touchpad · adaptive triggers | Pen | Touch modes | Mouse modes |
|---|---|---|---|---|---|---|
| Linux · Windows desktop | ✅ ¹ | ✅ | ✅ ² | ❌ ³ | ⚠️ ⁴ | ⚠️ ⁵ |
| macOS | ✅ ¹ | ✅ | ✅ ² | ❌ | ⚠️ ¹⁶ | ⚠️ ⁵ |
| iPhone · iPad | ✅ ¹ | ✅ | ✅ ² | ✅ ⁶ | ✅ | ⚠️ ⁷ |
| Apple TV | ✅ ¹ | ✅ | ✅ ² | ❌ | ❌ | ⚠️ ⁸ |
| Android · Android TV | ✅ ¹ | ⚠️ ⁹ | ⚠️ ¹⁰ | ✅ ¹¹ | ✅ ¹² | ✅ |
| LG TV | ✅ | ⚠️ ¹⁷ | ⚠️ ¹⁷ | ❌ | ❌ | ✅ |
| PlayStation 5 | ✅ ¹⁸ | ✅ | ✅ | ❌ | ❌ | ⚠️ ¹⁹ |
| Nintendo Switch | ✅ ¹⁸ | ✅ | ⚠️ ²⁰ | ❌ | ⚠️ ²⁰ | ⚠️ ¹⁹ |
| Browser · Samsung TV | ✅ | ⚠️ ²¹ | ❌ | ❌ | ⚠️ ²¹ | ⚠️ ²¹ |
| Moonlight | ✅ | ✅ | ⚠️ ¹³ | ⚠️ ¹⁴ | ⚠️ ¹⁵ | — |

1. Several at once. What each one arrives as on the host: [Controller types](/docs/controller-types).
   A 2015 Steam Controller reaches a Linux or Windows host as itself.
2. The touchpad and motion of a DualSense or DualShock 4 reach the host. Adaptive triggers and the
   light bar work on a DualSense. Other controllers with a gyro send their motion too, but the game
   gets it only if the host's virtual controller has a gyro. An Xbox type has none. Set
   **Controller type** to **DualSense** then: see
   [Client settings](/docs/client-settings#controllers).
3. The Linux and Windows apps send no pen input.
4. On a touchscreen.
5. On a host in Steam's Game Mode or another gamescope, the mouse is always captured. See
   [Mouse modes](/docs/input#mouse-modes).
6. On an iPad with an Apple Pencil. What each Pencil can do is on
   [Pen and stylus](/docs/input#pen-and-stylus).
7. An iPad captures the mouse only while the stream is fullscreen. **Capture pointer for games** turns
   that off. An iPhone never captures it.
8. The Siri Remote works like a touchpad.
9. If Android can reach the controller's motors. A setting also plays player 1's rumble on the phone
   itself, and the iPhone has the same one.
10. Motion and the touchpad work over USB and Bluetooth; motion over Bluetooth needs Android 12 or
    newer. Adaptive triggers need a DualSense connected by USB. Over Bluetooth they work on Android 12
    to 14, 16 QPR2, and 17 or newer.
11. A stylus with its eraser, both side buttons and hover.
12. Not on Android TV.
13. If your Moonlight app supports them. See
    [From Moonlight](/docs/controller-types#from-moonlight).
14. If your Moonlight app sends them.
15. The host ignores how hard and how wide you press.
16. Touch passthrough only, on a Mac with a touchscreen or through an iPad in Sidecar. See
    [Touch modes](/docs/input#touch-modes).
17. What a controller can do depends on the TV's webOS version, and on cable or Bluetooth:
    [LG TV](/docs/lg-tv#dualsense).
18. One controller for each person who is signed in on a PS5, and up to four on a Switch.
19. **Controller mouse** in [quick actions](/docs/shortcuts#the-quick-action-dial) moves the pointer
    with the controller. A USB mouse or keyboard doesn't work.
20. Gyro only: Joy-Cons and the Pro Controller have no touchpad and no adaptive triggers. The
    touchscreen works while you hold the Switch in your hands.
21. Rumble works where the browser can drive the controller's motors. On a touchscreen, the host gets
    every finger as a real touch. The Samsung TV app has no choice of mouse mode.

Keyboard chords are in [Shortcuts and quick actions](/docs/shortcuts).

### Picture and sound while you stream

| App | HDR | 4:4:4 | Surround 5.1 / 7.1 | Microphone | Clipboard | Stats overlay |
|---|---|---|---|---|---|---|
| Linux desktop | ✅ ¹ | ⚠️ ² | ✅ ³ | ✅ | ⚠️ ⁴ | ✅ |
| Windows desktop | ✅ ¹ | ⚠️ ² | ✅ ³ | ✅ | ⚠️ ⁵ | ✅ |
| macOS | ⚠️ ⁶ | ⚠️ ⁷ | ✅ ³ | ✅ | ✅ ⁸ | ✅ |
| iPhone · iPad | ⚠️ ⁶ | ⚠️ ⁷ | ✅ ³ | ✅ | ✅ ⁸ | ✅ |
| Apple TV | ⚠️ ⁶ | ⚠️ ⁷ | ✅ ³ | ❌ ⁹ | ❌ ⁹ | ✅ |
| Android · Android TV | ⚠️ ⁶ | ❌ | ✅ ³ | ✅ | ⚠️ ¹⁰ | ✅ |
| LG TV, webOS 5 and newer | ⚠️ ⁶ | ❌ | ✅ ³ | ⚠️ ¹⁴ | ❌ | ✅ |
| LG TV, webOS 3.5 to 4.x | ❌ | ❌ | ❌ | ⚠️ ¹⁴ | ❌ | ✅ |
| Samsung TV | ❌ | ❌ | ⚠️ ¹⁵ | ❌ | ❌ | ✅ |
| PlayStation 5 | ⚠️ ⁶ | ❌ | ✅ ³ | ❌ | ❌ | ✅ |
| Nintendo Switch | ❌ | ❌ | ❌ | ❌ | ❌ | ✅ |
| Browser | ⚠️ ¹⁵ | ❌ | ⚠️ ¹⁵ | ⚠️ ¹⁵ | ❌ | ✅ |
| Moonlight | ⚠️ ¹¹ | ⚠️ ¹³ | ✅ ³ | ❌ | ❌ | ❓ ¹² |

1. On by default. On Windows, the monitor has to be in HDR mode.
2. Turn on **Full chroma (4:4:4)** in the app. With PyroWave, any graphics card works. With HEVC, your
   device needs a card that decodes 4:4:4 and the host has to be an NVIDIA PC or a Mac. The
   [stats overlay](/docs/stats) shows what you got.
3. Set **Audio channels** in the app. The stream is stereo, 5.1 or 7.1.
4. Text and PNG images, and to the host also HTML, RTF, JPEG and GIF. The app leaves out anything over
   4 MiB that you copy on the host.
5. Text and PNG images. The app leaves out anything over 4 MiB that you copy on the host.
6. On a screen that shows HDR.
7. Turn on **Full chroma (4:4:4)** in the app. The device has to decode 4:4:4. HEVC also needs an
   NVIDIA or Mac host; PyroWave works from any host that offers it.
8. Text, RTF, HTML and images.
9. tvOS gives apps no microphone and no clipboard.
10. Text only.
11. The host decides. See [Moonlight](/docs/moonlight).
12. Moonlight has an overlay of its own.
13. PyroWave only, from a Moonlight fork that asks for it. See
    [PyroWave](/docs/pyrowave#from-a-moonlight-client).
14. The microphone of a DualSense connected by cable, with
    [**Controller microphone**](/docs/client-settings#controllers) on. The app has no other
    microphone.
15. If the browser and the device can do it. What each one needs is on
    [Browser client](/docs/browser-client#4-stream).

Windows, Linux, Mac and iPad send files to the host when you drop them on the stream, and phones
when you pick them. Copied files paste between a Mac or a Linux device and a Linux host. A Mac
takes files that you drag out of a Linux host's desktop. See
[Shared clipboard](/docs/clipboard#send-files-to-the-host).

### Things both ends have to agree on

These need something from the host and from the app. If one doesn't work, check both:

- **Shared clipboard.** It is off on the host until you turn it on there. The app has a switch of its
  own for each host. See [Shared clipboard](/docs/clipboard).
- **Pen input.** A Linux host takes a pen only if it may use `/dev/uinput`, and not in Game Mode or a
  session with no monitor. Elsewhere the pen works like a finger.
- **Text from an on-screen keyboard.** How the host types it depends on its desktop:

  | Host | What it can type |
  |---|---|
  | Windows, macOS, gamescope, sway, scroll, Hyprland, niri, Umbriel, mango, Aqueous, GNOME 50.1 and newer | Any text |
  | KDE Plasma 6.5 and newer | Every character of the host's keyboard layout. On Plasma 6.8 with an input method running, any text |
  | Older GNOME, older KDE Plasma | Characters where a US keyboard has them. With another layout on the host, some come out wrong |

- **A pointer your device draws itself.** It follows your mouse without delay. It needs **Mouse input**
  set to **Desktop (absolute)**, and a host that sends the pointer separately
  ([table](#input-cursor-and-hdr)).
- **10-bit, HDR and 4:4:4.** See [HDR](/docs/hdr).

## How finished each part is

| Part | Where it stands |
|---|---|
| **Protocol and core library** (`punktfunk-core`) | Stable. Which versions work together is under [Mixing versions](#mixing-versions). |
| **Linux host** | The most used host. What it can do depends on the desktop: see the tables above. |
| **Windows host** | An installer with its own display driver ([About the signatures](/docs/windows-host#about-the-signatures)). NVIDIA cards are used the most; there is less experience with AMD and Intel. |
| **macOS host** | A signed app for Apple silicon. See [macOS host](/docs/macos-host). |
| **Moonlight support** | Works, and is off until you turn on **GameStream**. It pairs over plain HTTP, so use it only on a network you trust ([Security](/docs/security#gamestream--moonlight-compatibility-is-the-weak-crypto-path)). It has no presets, links, clipboard or microphone. |
| **Linux and Windows apps** | Released, for x64 and ARM64. |
| **iPhone, iPad, Apple TV, Vision Pro and Mac app** | Released on the App Store, with a beta on TestFlight. |
| **Android app** | Released on Google Play and in the Amazon Appstore, and as an APK. |
| **Steam Deck plugin** | Released. You install it from a URL; it isn't in the Decky store. |
| **[LG TV](/docs/lg-tv) app** | Released, through the Homebrew Channel. |
| **[Nintendo Switch](/docs/nintendo-switch) app** | Released, for a console that runs homebrew. |
| **[PlayStation 5](/docs/ps5) app** | An early release, for a console that runs homebrew. |
| **[Kodi](/docs/kodi) add-on** | Released, from Punktfunk's own Kodi repository, for TV boxes on CoreELEC. |
| **[Samsung TV](/docs/samsung-tv) app**, **[Browser client](/docs/browser-client)** | Previews. |
| **Web console** | Released with the host. It has no speed test and no bitrate setting: those are in the apps. |
| **Plugins** | Plugins for launchers, emulators and USB devices, installed from the web console. See [Plugins](/docs/plugins). |

## Mixing versions

Before you update a host to 1.0.0, [move each device to the new key](/docs/pairing#move-a-device-to-the-new-key). After that, update the host first, then the apps. Devices that moved stay paired. If only one of the two knows a
feature, the stream runs without it.

| What | Current | What works together |
|---|---|---|
| Stream protocol | `punktfunk/2` | Every host and app from 0.44 on, within the limits of the device key. To an app from 0.44 on, an older host looks offline: update it. With PyroWave, an app older than 0.45 drops more pictures when the network loses packets. |
| Device key | ML-DSA-87 | A host from 1.0.0 on takes apps from 0.49 on, once the device [has the new key](/docs/pairing#move-a-device-to-the-new-key). An app from 1.0.0 on needs a host from 0.49 on, and one from 1.0.0 on for **Request access**. A browser can use a P-384 key too. |
| Core library, for developers | `PUNKTFUNK_ABI_VERSION` in the header | An app and the library it ships with. Compare the two at start: [Embedding](/docs/developers/embedding#lifecycle). |
| Windows display driver | Protocol 11 | The host works with a driver from protocol 9 on. With one below 11, refresh rates are whole numbers. The installer updates host and driver together. |
| Windows controller drivers | Protocol 3 | The host and the driver have to be the same. The installer updates both together. |

## Where it has been run

Punktfunk is developed and tested on these:

- **Linux hosts** with NVIDIA and AMD cards, on KDE Plasma, GNOME, gamescope, sway, Hyprland and niri
  (biri).
- **Windows hosts** with NVIDIA, AMD and Intel cards.
- **Apps** on macOS, Linux, Windows and Android, and Moonlight.
- **HDR on gamescope** on Bazzite and SteamOS.

## What is not verified

These should work, but haven't been confirmed on real hardware. If one of them fails for you,
[report it](/docs/report-an-issue).

- **scroll** as a host. Punktfunk treats it like sway.
- **niri (biri)** on AMD and Intel cards.
- **gamescope without a monitor** on NVIDIA's own driver.
- **Touch** from a Windows touchscreen.
- **The stream's resolution after a theme switch on Omarchy.** Switching the theme during a stream
  may reset it.

What is planned next is on the [Roadmap](/docs/roadmap).
