---
title: Configuration
description: Host settings in the web console, the host.env file that pins them, and the environment variables for everything else.
---

Every host setting is on the web console's **Host** page. `host.env` can pin any of them, and it
holds the environment-only variables below. The host detects the compositor, input backend and
encoder on its own, so you will rarely need most of these variables.

## host.env

| | Linux | Windows | macOS |
|---|---|---|---|
| File | `~/.config/punktfunk/host.env` | `%ProgramData%\punktfunk\host.env` | `~/.config/punktfunk/host.env` |
| Apply an edit | `systemctl --user restart punktfunk-host` | `punktfunk-host service restart` (elevated) | **Restart Punktfunk Host** in the menu bar |

Write one `KEY=value` per line. A `#` starts a comment, and keys are case-sensitive. The host reads
the file when it starts, so an edit does nothing until you restart the host. The console's
**Restart Punktfunk** does that too. A console setting set here shows as locked in the console
until you remove the line.

A console setting that is on or off takes `on` or `off` (also `1`/`0`, `true`/`false`,
`yes`/`no`). The host ignores any other value and logs a warning. An environment-only on/off
variable is off at `0`, `false`, `off` or `no` (any case) and on at any other value, unless its row
says otherwise, so `PUNKTFUNK_NO_MIC_INSTALL=0` still installs the virtual microphone.

Resolution and bitrate aren't host settings — the client picks them. See [Bitrate](#bitrate).

## Settings in the web console

Each row is on **Host**. **Show advanced** shows the rest, and searching for a `host.env` name
finds its row. A `host.env` line or a command-line flag wins and locks the row: remove it and
restart to hand the setting back to the console. **Restart Punktfunk** applies the rows marked
*after a restart*.

| Setting | `host.env` | Values | Default | Applies |
|---|---|---|---|---|
| GameStream | `PUNKTFUNK_GAMESTREAM` | `on` · `off` | `off` | after a restart |
| Browser streaming | `PUNKTFUNK_WEBTRANSPORT` | `on` · `off` | `off` | after a restart |
| New Automatic bitrate | `PUNKTFUNK_HOST_ABR` | `on` · `off` | `on` | next session |
| Shared clipboard | `PUNKTFUNK_CLIPBOARD` | `off` · `text` · `files` | `off` | next session |
| Host name | `PUNKTFUNK_HOST_NAME` | text, up to 63 characters | — | after a restart |
| GameStream encryption | `PUNKTFUNK_GAMESTREAM_ENCRYPT` | `supported` · `video` · `off` · `required` | `supported` | after a restart |
| Moonlight adaptive bitrate | `PUNKTFUNK_GAMESTREAM_ADAPT` | `on` · `off` | `on` | after a restart |
| ChaCha20 cipher | `PUNKTFUNK_CHACHA20` | `on` · `off` | `on` | next session |
| Browser origins | `PUNKTFUNK_WEBTRANSPORT_ORIGINS` | comma list | — | after a restart |
| Encoder (Linux, Windows) | `PUNKTFUNK_ENCODER` | `auto` · `nvenc` · `vaapi` · `vulkan` · `pyrowave` · `software` | `auto` | next session |
| 10-bit and HDR | `PUNKTFUNK_10BIT` | `on` · `off` | `on` | next session |
| Allow 10-bit SDR | `PUNKTFUNK_10BIT_SDR_WIDEN` | `on` · `off` | `off` | next session |
| Full color 4:4:4 | `PUNKTFUNK_444` | `on` · `off` | `on` | next session |
| Game frame limit (Linux) | `PUNKTFUNK_MAX_FPS` | 0–240 fps | `0` | next session |
| Display refresh multiple (Linux, Windows) | `PUNKTFUNK_VDISPLAY_HZ_MULT` | 0–4 × | `0` | next session |
| Extra resolutions (Windows) | `PUNKTFUNK_VDISPLAY_RESOLUTIONS` | comma list | `3840x2160`, `3440x1440`, `2560x1600`, `2560x1440`, `2560x1080`, `1920x1200`, `1920x1080`, `1680x1050`, `1600x900`, `1440x900`, `1366x768`, `1280x800`, `1280x720` | next session |
| Cursor capture (Linux) | `PUNKTFUNK_PORTAL_CURSOR_MODE` | `auto` · `embedded` · `metadata` · `hidden` | `auto` | next session |
| Vulkan encoding (Linux) | `PUNKTFUNK_VULKAN_ENCODE` | `on` · `off` | `on` | next session |
| Direct capture (Linux) | `PUNKTFUNK_DIRECT_CAPTURE` | `on` · `off` | `on` | next session |
| On-demand capture (Linux) | `PUNKTFUNK_LAZY_CAPTURE` | `on` · `off` | `on` | next session |
| KWin capture pacing (Linux) | `PUNKTFUNK_KWIN_PACED` | `on` · `off` | `off` | next session |
| PyroWave quality | `PUNKTFUNK_PYROWAVE_BPP` | 0.25–4 bits/pixel | `1.6` | next session |
| PyroWave bitrate cap | `PUNKTFUNK_PYROWAVE_MAX_MBPS` | 0–10000 Mbps | `0` | next session |
| Pause Instant Replay (Windows) | `PUNKTFUNK_INSTANT_REPLAY_PAUSE` | `auto` · `on` · `off` | `auto` | at once |
| Where audio plays (Linux, Windows) | `PUNKTFUNK_AUDIO_OUTPUT_MODE` | `client_only` · `host_and_client` · `follow_default` | `client_only` | next session |
| Audio quality | `PUNKTFUNK_AUDIO_QUALITY` | `low` · `standard` · `high` | `high` | next session |
| Lossless audio | `PUNKTFUNK_AUDIO_HIRES` | `on` · `off` | `on` | next session |
| Voice chat (Linux, Windows) | `PUNKTFUNK_AUDIO_VOICE_CHAT` | `stream` · `host` | `stream` | next session |
| Voice chat apps (Linux, Windows) | `PUNKTFUNK_AUDIO_VOICE_APPS` | comma list | — | next session |
| Controller speaker (Linux, Windows) | `PUNKTFUNK_PAD_AUDIO` | `on` · `off` | `on` | next session |
| Audio redundancy | `PUNKTFUNK_AUDIO_REDUNDANCY` | `auto` · `on` · `off` | `auto` | next session |
| Default controller (Linux, Windows) | `PUNKTFUNK_GAMEPAD` | `auto` · `xbox360` · `xboxone` · `xboxelite` · `dualsense` · `dualsenseedge` · `dualshock4` · `steamdeck` · `steamcontroller` · `steamcontroller2` · `steamcontroller2puck` · `switchpro` · `joyconpair` · `switch2pro` · `switch2gamecube` · `8bitdoultimate2` · `8bitdopro2` · `8bitdopro3` · `horipadsteam` | `auto` | next session |
| Pen input | `PUNKTFUNK_PEN` | `on` · `off` | `on` | next session |
| Steam USB gadget (Linux) | `PUNKTFUNK_STEAM_GADGET` | `auto` · `on` · `off` | `auto` | next session |
| DualSense over USB/IP (Linux) | `PUNKTFUNK_DUALSENSE_USBIP` | `on` · `off` | `off` | next session |
| Game Mode HDR (Linux) | `PUNKTFUNK_GAMESCOPE_HDR` | `on` · `off` | `on` | next session |
| Force managed mode (Linux) | `PUNKTFUNK_GAMESCOPE_MANAGED` | `on` · `off` | `off` | next session |
| Adaptive sync (Linux) | `PUNKTFUNK_GAMESCOPE_VRR` | `on` · `off` | `on` | next session |
| SDR brightness (Linux) | `PUNKTFUNK_GAMESCOPE_SDR_NITS` | 1–10000 nits | `203` | next session |
| Extra refresh rates (Linux) | `PUNKTFUNK_GAMESCOPE_REFRESH_RATES` | comma list | — | next session |
| Startup splash (Linux) | `PUNKTFUNK_GAMESCOPE_SPLASH` | `on` · `off` | `on` | next session |
| Per-session isolation (Linux) | `PUNKTFUNK_GAMESCOPE_ISOLATE` | `on` · `off` | `on` | next session |
| Grab the cursor (Linux) | `PUNKTFUNK_GAMESCOPE_GRAB_CURSOR` | `on` · `off` | `off` | next session |
| Use Punktfunk's gamescope (Linux) | `PUNKTFUNK_GAMESCOPE_BIND` | `auto` · `on` · `off` | `auto` | next session |
| Follow mode switches (Linux) | `PUNKTFUNK_SESSION_WATCH` | `auto` · `on` · `off` | `auto` | next session |
| Local discovery | `PUNKTFUNK_MDNS` | `on` · `off` | `on` | after a restart |
| IPv6 | `PUNKTFUNK_IPV6` | `on` · `off` | `off` | after a restart |
| Disconnect timeout | `PUNKTFUNK_IDLE_TIMEOUT_MS` | 1000–120000 ms | `8000` | after a restart |
| Seat limit (Linux, Windows) | `PUNKTFUNK_SEAT_LIMIT` | 1–8 seats | `6` | after a restart |
| Seats kept warm (Linux, Windows) | `PUNKTFUNK_STEAM_PREWARM` | 0–8 seats | `1` | after a restart |
| Stop an idle seat after (Linux, Windows) | `PUNKTFUNK_SEAT_IDLE_STOP_MIN` | 0–1440 min | `240` | after a restart |
| End a seat's stream when its game exits (Linux, Windows) | `PUNKTFUNK_SEAT_END_ON_GAME_EXIT` | `on` · `off` | `on` | next session |
| Highest mode per seat (Linux, Windows) | `PUNKTFUNK_SEAT_MAX_MODE` | text, up to 24 characters | — | next session |
| Seats update your games (Linux) | `PUNKTFUNK_SEAT_LIBRARY_WRITABLE` | `on` · `off` | `on` | next session |
| Players keep their controllers (Windows) | `PUNKTFUNK_SEAT_BACKGROUND_INPUT` | `on` · `off` | `on` | at once |
| Check for updates | `PUNKTFUNK_UPDATE_CHECK` | `on` · `off` | `on` | at once |
| Console updates | `PUNKTFUNK_UPDATE_APPLY` | `on` · `off` | `on` | at once |
| Tray autostart (Linux, Windows) | `PUNKTFUNK_TRAY_AUTOSTART` | `on` · `off` | `on` | at once |

The table shows the values a Linux host takes. A Mac host always encodes with VideoToolbox,
whatever **Encoder** says. On Windows, **Encoder** takes `auto` · `nvenc` · `amf` · `qsv` ·
`mf`, and **Default controller** takes `auto` · `xbox360` · `xboxone` · `xboxelite` · `dualsense` ·
`dualsenseedge` · `dualshock4` · `steamdeck` · `steamcontroller` · `steamcontroller2` · `switchpro` ·
`joyconpair` · `8bitdoultimate2` · `8bitdopro2` · `8bitdopro3` · `horipadsteam`. Older names still work:
`PUNKTFUNK_GS_ENCRYPT`, `PUNKTFUNK_GS_ADAPT`, `PUNKTFUNK_HOST_AUDIO=1` (**Where audio plays** =
`host_and_client`) and `PUNKTFUNK_KEEP_DEFAULT=1` (= `follow_default`).

### What some settings do

| Setting | What to know |
|---|---|
| **GameStream encryption** | **Offer** offers video, audio and control encryption and lets Moonlight choose; **Video only** encrypts video; `off` offers none; **Require** refuses a client that can't encrypt. |
| **ChaCha20 cipher** | Used only by clients that have no AES hardware and ask for it, such as older ARM TVs. The rest stay on AES-GCM. Both are full strength. |
| **Seat limit** | The most seats the host holds. On Windows a higher limit leaves fewer displays for devices that stream your own desktop: [How many seats](/docs/profiles#how-many-seats). |
| **Encoder** | `software` is Linux-only, and `auto` never picks it. How `auto` chooses: [Support matrix](/docs/support-matrix#how-the-host-picks-a-backend). |
| **Full color 4:4:4** | Allows 4:4:4 on this host; each client asks for it with its own **Full chroma (4:4:4)** setting. Punktfunk apps only: Moonlight stays 4:2:0, except [PyroWave from a Moonlight fork](/docs/pyrowave#from-a-moonlight-client). |
| **Game frame limit** | gamescope only. Games also see the display as that many Hz; the stream still runs at the client's rate. |
| **Display refresh multiple** | Runs the virtual display at a multiple of the stream rate, so a frame that just misses the desktop's next paint still shows. The stream stays at its own rate. `0` lets the host pick: 2× on Windows for streams up to 500 Hz, otherwise off. `1` turns it off. A game with V-Sync on renders at the display's rate unless something caps it. |
| **Cursor capture** | A troubleshooting knob: which cursor mode the host asks the screen-cast portal for. `auto` settles on one the portal offers. |
| **Vulkan encoding** | AMD: HEVC and AV1 through Vulkan Video. Intel: AV1 only, since its HEVC encodes in half the time through VAAPI. Off uses VAAPI, which has no AV1. |
| **Direct capture** | wlroots, Hyprland and niri: capture the output directly instead of through the screen cast, on GPU sessions. If that fails, the host falls back to the screen cast. Umbriel and mango have no screen cast, so they can't stream with this off. |
| **On-demand capture** | GNOME 49+: the virtual monitor paints once per streamed frame instead of on a timer. |
| **KWin capture pacing** | KWin: keep KWin's own recording throttle. |
| **PyroWave quality** | The most bits per pixel a [PyroWave](/docs/pyrowave) session uses when the client sends no quality of its own; a client's **PyroWave quality** takes its place. With the client's bitrate on **Automatic** the session adapts between 0.5 and this value; a fixed client bitrate runs at it. |
| **PyroWave bitrate cap** | A ceiling on every [PyroWave](/docs/pyrowave) session's bitrate, Automatic or not, whatever the link carries. |
| **Pause Instant Replay** | Windows, NVIDIA. Instant Replay shares the encoder with the stream. `auto` pauses it once a stream falls behind while another app encodes; `on` pauses it for every stream. Both turn it back on after the last stream. [Stutter while Instant Replay is on](/docs/troubleshooting-stream#stutter-while-nvidia-instant-replay-is-on-windows). |
| **Where audio plays** | **Device only**: the host goes quiet while streaming. **Device and host**: the host's speakers play too. **Host's own output**: the host leaves its audio devices alone and captures what plays there — a client asks for this per session with **Play audio on**. |
| **Audio quality** | In stereo, `high` is 256 kbps Opus, `standard` 128 kbps and `low` 96 kbps, for tight links. |
| **Lossless audio** | Sends uncompressed audio (1.4–8.5 Mbps in stereo) to a client that asks, when it fits in a quarter of the video bitrate. The desktop clients read the same variable to ask for it — see [Client-side](#client-side-native-clients). |
| **Voice chat** | **On the host** keeps voice-chat apps on the host's output, so friends who stream in don't hear themselves. Recognised: Discord, Vesktop, WebCord, ArmCord, Legcord, TeamSpeak, Mumble; **Voice chat apps** adds name fragments such as `firefox`. See [Friends over the internet](/docs/friends-over-the-internet#voice-chat-while-they-play). |
| **Audio redundancy** | `auto` sends audio twice only to clients that support it, and only while the link loses packets. |
| **Seats kept warm** | How many seats start with the host, so the people who play most recently skip the wait. Only profiles played in the last 14 days count. An idle seat stops after **Stop an idle seat after**, 240 minutes by default. |
| **Disconnect timeout** | How long a client can go silent before the host counts it as gone. A [kept display](/docs/virtual-displays#keep-alive) starts its wait from then. A client that quits on purpose counts as gone at once. |

## Session anchors

Leave these unset. As a `systemctl --user` service, the host follows the active session (Game Mode
or Desktop) and sets them again on every connect.

| Variable | Set it only when |
|---|---|
| `XDG_RUNTIME_DIR` | The host runs outside a user service (ssh, cron): `/run/user/<uid>`, with the uid from `id -u`. A wrong uid breaks audio, capture and connections. |
| `DBUS_SESSION_BUS_ADDRESS` | Same case: `unix:path=/run/user/<uid>/bus`. |
| `WAYLAND_DISPLAY`, `XDG_CURRENT_DESKTOP` | The [headless KDE appliance](/docs/kde#headless-session), whose `host.env.kde` sets them. |

## Core

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_COMPOSITOR` | `kwin` · `mutter` · `gamescope` · `wlroots` · `hyprland` · `niri` · `umbriel` · `mango` (also `kde`, `plasma`, `gnome`, `sway`, `wlr`, `river`, `hypr`, `biri`, `mangowm`, `mangowc`) | Pins the virtual-display backend and turns session following off, so a Game Mode ↔ Desktop switch ends the stream. For single-purpose appliances only. |
| `PUNKTFUNK_INPUT_BACKEND` | `libei` · `kwin` · `gamescope` · `wlr` · `wlr-layout` (Umbriel) | Pins input injection. Detected with the compositor; an unknown value is ignored. |
| `PUNKTFUNK_VIDEO_SOURCE` | `virtual` (default) · `portal` | Moonlight sessions only: `portal` streams an existing monitor, which the GNOME 50+ HDR mirror needs — see [HDR](/docs/hdr#linux--gnome). |
| `PUNKTFUNK_CAPTURE_MONITOR` | connector name, e.g. `DP-2`; on Windows the display name, e.g. `\\.\DISPLAY1`; on a Mac the display number | Stream this physical monitor instead of a virtual display, overriding the console. On Linux and macOS, `punktfunk-host list-monitors` lists the names. A name that matches nothing fails the session. See [Stream a real monitor](/docs/stream-a-monitor). |
| `PUNKTFUNK_MONITOR_LINGER_MS` | ms | Keep a client's virtual display this long after it disconnects. Unset, the display is removed at once. [After a device disconnects](/docs/virtual-displays#keep-alive) replaces it. |
| `PUNKTFUNK_ZEROCOPY` | `1` · `0` | Linux: zero-copy capture to encode, on by default with a CPU fallback. `0` forces the CPU path; `1` turns a failed zero-copy setup into an error. |
| `PUNKTFUNK_RENDER_NODE` | path, e.g. `/dev/dri/renderD129` | Linux: the GPU a gamescope the host starts renders on, and its stream encodes on. Unset, that is the GPU the desktop renders on. A stream of a running desktop always encodes where that desktop renders. A GPU picked under **Host → GPUs** wins. |
| `PUNKTFUNK_RENDER_ADAPTER` | name substring, e.g. `4090` | Windows: the GPU to encode on, by adapter name. A GPU picked under **Host → GPUs** wins. |
| `PUNKTFUNK_VAAPI_LOW_POWER` | `0` | Intel on Linux: skip the low-power (VDEnc) encoder. Unset uses it wherever it exists and does bitrate control. |

## gamescope (Linux)

Env-only additions to the **Game Mode** rows above. See [gamescope](/docs/gamescope).

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_GAMESCOPE_SESSION` | `steam` | Own a `gamescope-session-plus` session at the client's mode — for a headless appliance. |
| `PUNKTFUNK_GAMESCOPE_ATTACH` | `1` · `0` | Stream the box's running gamescope at its own mode and never stop it, instead of taking Game Mode over. A change takes a host restart. Outranks `PUNKTFUNK_GAMESCOPE_SESSION`. To stream the screen the box drives, pick it under **Displays** → **Stream this monitor** instead. |
| `PUNKTFUNK_GAMESCOPE_NODE` | `auto` · node id | Attach to a running gamescope's video node at its own mode. Outranks `PUNKTFUNK_GAMESCOPE_SESSION`. |
| `PUNKTFUNK_GAMESCOPE_APP` | command | What a bare gamescope session runs, e.g. `vkcube --wsi xcb`. |
| `PUNKTFUNK_GAMESCOPE_BIN` | path | The gamescope binary for sessions the host starts. Unset: `punktfunk-gamescope` on `PATH`, then `gamescope`. |
| `PUNKTFUNK_GAMESCOPE_WSI_LAYER_DIR` | path | Where the Vulkan layer that gives nested games an HDR10 swapchain lives (default `/usr/lib/punktfunk/vulkan/implicit_layer.d`; the NixOS module sets it). |

## Compositor-specific (Linux)

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_KWIN_VIRTUAL_PRIMARY` | `1` · `0` | `1` makes the streamed output the only desktop, `0` extends it. [Your monitors while streaming](/docs/virtual-displays#topology) replaces it. |
| `PUNKTFUNK_MUTTER_VIRTUAL_PRIMARY` | `1` · `0` | The same. Either name works on any compositor, and the first one set wins. |

## Hooks

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_RECOVER_SESSION_CMD` | command | Linux: runs (at most once a minute) when a client connects while no graphical session is live, such as after a compositor crash — typically `sudo -n systemctl restart gdm` with a matching sudoers rule. |
| `PUNKTFUNK_ON_CONNECT_CMD` | command | Runs when a client connects, on either protocol, with the event JSON on stdin and `PF_EVENT_*` variables. Filters and webhooks: [Events & hooks](/docs/automation). |
| `PUNKTFUNK_ON_DISCONNECT_CMD` | command | The same on disconnect; `PF_EVENT_REASON` is `quit`, `timeout` or `error`. |

## Video

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_FEC_PCT` | `0`–`90` (percent) | Pins error correction and turns adaptive FEC off (normally 5–50 %, starting at 10 %). `0` turns it off. On GameStream it sets the starting percent and the floor instead. Leave it unset. |
| `PUNKTFUNK_OH264_THREADS` | number (default `2`) | Software encoder threads. |
| `PUNKTFUNK_OH264_GOP` | frames (default fps × 600) | Software encoder keyframe interval; `0` lets the encoder decide. |
| `PUNKTFUNK_NVENC_RAW` | `1` · `0` | NVIDIA on Linux: convert the captured buffer straight into NVENC's input, on by default. `0` uses the copy-and-blend path. |
| `PUNKTFUNK_NVENC_DIRECT` | `1` · `0` | NVIDIA on Linux: NVENC encodes a LINEAR captured buffer where it lies, with no copy, on by default. `0` copies it into NVENC's input first. |
| `PUNKTFUNK_NVENC_RM_IMPORT` | `1` · `0` | NVIDIA on Linux: the in-place encode maps a captured buffer through the memory object the NVIDIA driver holds behind it, on by default. `0` maps it through EGL instead. |
| `PUNKTFUNK_VULKAN_DIRECT_PLANES` | `1` · `0` | Vulkan Video on Linux: write the converted picture straight into the encoder where the driver allows, on by default. `0` keeps the extra copy. |

## Gamepads

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_XBOX_BACKEND` | `hid` · `xusb` *(default: automatic)* | **(Windows)** Which virtual Xbox pad the host builds. `hid` is seen by Steam, SDL, DirectInput and Windows.Gaming.Input, and by XInput through Windows' `xinputhid` filter. `xusb` is an Xbox 360 pad for XInput and Windows.Gaming.Input. Unset, the host picks `hid` where `xinputhid` is installed and `xusb` where it is not, such as Windows Server. |
| `PUNKTFUNK_PAD_AUDIO_SLOTS` | `1`–`4` (Windows `1`, Linux `4`) | How many controllers get their own [speaker and haptics](/docs/controller-audio) audio at once. |
| `PUNKTFUNK_PAD_SINK_NAME` | template | Linux, debugging: `node.name` of each pad's mono speaker node; `{pad}` and `{mac}` expand. Each pad gets a real DualSense's three nodes: mono speaker, 4-channel speaker-haptic, and a hidden 4-channel parent. |
| `PUNKTFUNK_PAD_SINK_DESC` | template | Linux, debugging: every pad node's `node.description` (default `Wireless Controller`). |
| `PUNKTFUNK_PAD_SINK_SPLIT_NAME` | node name · `0` | Linux, debugging: the `api.alsa.split.name` GE-Proton opens for haptics (default the hidden parent, `alsa_output.hw_punktfunkpad<N>_0`). `0` drops it, which sends GE-Proton down its Pulse route. |
| `PUNKTFUNK_PAD_SINK_PARENT_CLASS` | media class (default `Audio/Sink/Internal`) | Linux, debugging: the hidden parent's `media.class`, for a session manager that refuses `Internal` nodes. |

## Audio / microphone

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_AUDIO_GAIN` | number (default `1.0`, max `8.0`) | Boosts captured desktop audio on both protocols; a soft limiter rounds off peaks. The only host-side level on Windows, where capture ignores the speaker volume. |
| `PUNKTFUNK_STREAM_SINK` | unset · `stream` · `0` | Linux: where desktop audio is captured. Unset, the host creates **Punktfunk Stream Speaker**, makes it the default while streaming and records it. `stream` uses a capture stream in its place; `0` records your current default output. |
| `PUNKTFUNK_MIC_DEVICE` | name substring | Windows: the device the client's microphone is routed to. |
| `PUNKTFUNK_LOOPBACK_DEVICE` | name substring | Windows: the output device desktop audio is captured from, in place of the host's own pick. With **Where audio plays** on **Host's own output**, the host captures the default output instead. |
| `PUNKTFUNK_MIC_LEGACY_BUFFER` | `1` | Fixed microphone buffering instead of the adaptive one. If the mic only sounds right with this set, [report it](/docs/report-an-issue). |
| `PUNKTFUNK_NO_MIC_INSTALL` | `1` | Windows: don't install the virtual microphone. |
| `PUNKTFUNK_NO_AUDIO_MINT` | `1` | Windows: don't create the host's own audio endpoints from Steam's streaming-audio driver; pick devices by name instead. |

## Windows host

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_EXCLUSIVE_REASSERT_MS` | ms (default `2000`), `0` off | While a stream has your monitors turned off ([Your monitors while streaming](/docs/virtual-displays#topology)), how often the host checks that they stay off. It turns one off again if Windows or a driver turns it back on. |
| `PUNKTFUNK_STANDBY_SINK_KEEP` | any value but `0`/`off` | Keep a connected but inactive external display (a TV on standby, a capture card) powered while streaming; by default the host turns it off, because Windows keeps drawing for it. Also keeps enabled the monitors **Disable monitor devices (PnP)** would disable. |
| `PUNKTFUNK_NO_ISOLATE` | `1` | Extend the desktop onto the virtual display instead of making it the only one. [Your monitors while streaming](/docs/virtual-displays#topology) replaces it. |
| `PUNKTFUNK_HOST_CMD` | `serve` | The command the service runs; every install writes `serve`. With no line the service runs `serve --gamestream`, which `punktfunk-host service install` rewrites to `serve` with **GameStream** kept on. |
| `PUNKTFUNK_WEB_CONSOLE` | `off` | Don't run the web console alongside the service. |
| `PUNKTFUNK_AMF_FULL_RANGE` | `on` · `off` | AMD: whether this GPU's encoder writes full-range colour. Unset, the host tests the GPU once at the first stream; Radeon RX 9000 cards write limited range whatever they are asked, so their 8-bit streams are sent and labelled limited range. `off` sends limited range on any AMD GPU; `on` skips the test. Leave it unset. |

### Virtual display driver switches

The virtual display's driver reads three switches of its own. They are A/B switches for a bug
report, not tuning knobs: set one to compare two runs, then clear it. The driver reads them from
the machine environment, not from `host.env`. Set one from an elevated prompt with
`setx /M PFVD_NO_RT_GPU 1`; clear it with `setx /M PFVD_NO_RT_GPU ""`. Setting one takes effect
as the table says. Clearing one that was already set when Windows started needs a restart of
Windows: the driver's host process keeps the environment it was started with.

| Variable | Values | What it does |
|---|---|---|
| `PFVD_NO_RT_GPU` | any value | Turns off the driver's real-time GPU priority, which keeps a game that saturates the GPU from starving the frames on their way to the encoder. Unset, the raise is on. After an adapter restart. |
| `PFVD_DEBUG_LOG` | any value | Writes the driver's log, `pfvd-driver.log`, to `C:\Windows\ServiceProfiles\LocalService\AppData\Local\Temp`. Unset, a release driver writes no log file. After an adapter restart. |
| `PFVD_POOL_BYPASS` | `0` · any other value | Whether the encoder reads the display's frame in place or from a copy. `0` copies every frame; any other value reads in place on every encoder that can. Unset, the NVIDIA, AMD and Intel encoders read in place and the Media Foundation encoder copies. When the next stream starts. |

Restarting the adapter restarts one device, not the PC. With no stream running, open **Device
Manager**, expand **Display adapters**, disable **Punktfunk Virtual Display**, then enable it again.

## Network & discovery

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_NATIVE_PORT` | port (default `9777`) | The native QUIC port, as `serve --native-port`. Clients learn it from discovery. A value that isn't a port stops the host at startup. |
| `PUNKTFUNK_DSCP` | `1` · `0` | QoS marking on media packets, host to client and client to host. Default: on toward a private-network peer, off toward internet addresses. `1` always, `0` never. |
| `PUNKTFUNK_JUMBO` | `0` · `1` | Jumbo frames follow the network adapters — see below. `0` turns them off, `1` forces 9000. |
| `PUNKTFUNK_WIRE_MTU` | on-wire MTU, e.g. `9000` or `1400` | Pins the packet size for every session. Above 1500: jumbo frames at that size. Below 1500: smaller packets from the start, for a VPN or tunnel. Use the MTU your network adapter reports (`9000` for a Windows "9014 Bytes" jumbo packet), not a `ping -l` size. |

Jumbo frames turn on by themselves when the host's and the client's network adapters are both set
above MTU 1500. Set every switch on the path to match. The host tests the path and switches
mid-session once the client confirms; a PyroWave stream switches on the next connect. A path that
can't carry them stays at standard size. Native protocol only.

## Auth, API & paths

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_MGMT_TOKEN` | token | Normally unset: the host writes its own management token to `~/.config/punktfunk/mgmt-token`. A value set here is saved to that file and removed from the host's environment. A Mac host doesn't read this line from `host.env`. |
| `PUNKTFUNK_PLUGIN_TOKEN` | token | The plugin runner's narrower token, handled the same way (`~/.config/punktfunk/plugin-token`). |
| `PUNKTFUNK_UI_PASSWORD_HASH` | argon2id hash | What a console sign-in is checked against; the console writes it to `~/.config/punktfunk/web-password`. See [Forgot your Password?](/docs/forgot-password). |
| `PUNKTFUNK_UI_PASSWORD` | password | A console password in clear text; the next sign-in replaces it with the hash. This is how you reset it. |
| `PUNKTFUNK_MGMT_BIND` | `IP:PORT` (default `0.0.0.0:47990`) | Where the management API listens; `--mgmt-bind` overrides it. `127.0.0.1:47990` keeps it off the LAN (paired clients then can't browse your library); another port lets it share the machine with Sunshine or Apollo. The console, plugin runner and tray follow the port through the `mgmt-endpoint` file. See [another streaming host is installed](/docs/troubleshooting-connect#another-streaming-host-sunshine-apollo--is-installed). |
| `PUNKTFUNK_UI_BIND` | address (default `0.0.0.0`) | Where the web console listens: `0.0.0.0` for your network, `127.0.0.1` for this machine, or one address such as a VPN interface. It never answers the internet. The Linux and Windows installers ask, a Mac host writes `0.0.0.0` on first start, and on NixOS use `services.punktfunk.web.bind`. |
| `PUNKTFUNK_UI_PLUGIN_PORT` | port (default console port + 1) | The separate origin plugin pages load from. If the console log says it couldn't open, point it at a free port. |
| `PUNKTFUNK_UI_SIGNIN_LOG` | `0` | Turns off the console's sign-in log. Without it the console writes a line for each sign-in and each wrong password, with the address it came from. |
| `PUNKTFUNK_CONFIG_DIR` | path | The config directory (default `~/.config/punktfunk`, `%ProgramData%\punktfunk` on Windows): pairing state, certificates, `apps.json`. The desktop clients read the same name for their own files — see [Client-side](#client-side-native-clients). |
| `PUNKTFUNK_PLUGIN_SANDBOX` | `off` | Runs [plugins](/docs/plugins) without their sandboxes, with your account's access. On Linux this is only for a kernel that refuses unprivileged user namespaces, and the plugin runner doesn't read `host.env`: set it with `systemctl --user edit punktfunk-scripting` as `Environment=PUNKTFUNK_PLUGIN_SANDBOX=off`. On Windows and macOS, set it in `host.env` and restart the host. |
| `PUNKTFUNK_PLUGIN_COMPILE` | `off` | Keeps the plugin runner from compiling [plugins](/docs/plugins) ahead of time, so every plugin runs as it did before. A compiled plugin needs less memory. On Linux the runner doesn't read `host.env`: set it with `systemctl --user edit punktfunk-scripting` as `Environment=PUNKTFUNK_PLUGIN_COMPILE=off`. On macOS, set it in `host.env` and restart the host. On Windows the runner doesn't read `host.env` either: set it as a system environment variable and restart the computer. |
| `PUNKTFUNK_LIBRARY_ART_ROOTS` | directories, separated like `PATH` | Where the host may read local game art. Replaces the defaults (your home plus the system icon and Flatpak directories on Linux; `C:\Users` and your Steam and Playnite installs on Windows), so list every root. The host logs `dropped local art the proxy may not serve` when one is missing. |
| `PUNKTFUNK_LIBRARY_ART_CACHE` | path | Where downloaded covers are kept (default under `~/.cache` or `%LOCALAPPDATA%`). `punktfunk-host library art --clear` empties it. |
| `PUNKTFUNK_LIBRARY_ART_CACHE_MB` | MB (default `512`) | Size cap on that cache; the oldest covers go first. |

## Advanced performance tuning

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_FRAME_DRIVEN` | `1` · `0` | Encode when a frame arrives instead of on a fixed tick, on by default. `0` restores the tick, which adds about half a frame of latency. |
| `PUNKTFUNK_GSO` | `1` · `0` | UDP segmentation offload: several packets leave in one send call. On by default on every platform, and a session whose client reports sustained loss drops back to one packet per call for the rest of that session. `1` pins it on and disables that guard. `0` turns it off, which costs send CPU: every packet takes its own call, and past about 1 Gbps the host may not keep up. |
| `PUNKTFUNK_DELIVERY` | `auto` · `wake` · `burst` · `capped` · `smooth` | How each frame's packets leave, over what the client asks, for Moonlight and for every session whose bitrate the host doesn't decide ([Bitrate](#bitrate)). Where the host decides, it paces each frame itself and ignores this. Unset, every frame is paced at the rate the link carries, which the client measures and both ends' ports bound. `wake` sends a small first group and a short gap on every frame; `burst` sends each frame at line rate; `capped` paces at about 0.8 Gbit/s whatever the link says; `smooth` spreads every frame at three times its bitrate, which costs a few milliseconds per frame. |
| `PUNKTFUNK_ACKED_REFS` | `on` · `off` | While the link loses packets, each frame is encoded against one the client confirmed it received, so a lost frame is skipped rather than repaired. Unset, this turns on when the client reports loss and off ten seconds after the last; `on` keeps it on, `off` never uses it. NVENC (H.264 and HEVC), Vulkan Video, VA-API, AMF and QSV. |
| `PUNKTFUNK_SPLIT_ENCODE` | `0` · `1` · `2` · `3` | NVENC split encode for very high pixel rates. Unset splits on its own from about 4K120; `1` forces a split, `2` and `3` force two or three ways, `0` never splits. |
| `PUNKTFUNK_NVENC_CLOCK_BOOST` | `1` | Windows, NVIDIA: keeps the GPU at full clocks while a session is live. A stream alone leaves the card in its idle clocks, where each frame takes two to three times as long to encode. Off by default: it costs about 40 W on a high-end card for as long as someone is connected. |
| `PUNKTFUNK_NVENC_SUBFRAME` | `0` · `1` | NVENC sub-frame readback for lower latency, on where the GPU supports it and the stream has more than one slice. `0` never, `1` on every multi-slice stream. |
| `PUNKTFUNK_NVENC_PRESET` | `1` … `7` or `p1` … `p7` (default `1`) | The NVENC preset. A higher one looks better at the same bitrate but takes longer to encode each frame, which adds latency and can drop frames at 4K or high refresh rates. Leave it at `1` unless the picture looks soft and the GPU has room to spare. |
| `PUNKTFUNK_NVENC_SPLIT_ARBITRATE` | `1` | Lets NVENC change its split decision mid-session as the pixel rate moves. |
| `PUNKTFUNK_GPU_PRIORITY_CLASS` | `realtime` (default) · `high` · `normal` · `off` | Windows: GPU priority of capture and encode under a heavy game; `realtime` preempts the game at some cost to its frame rate. Try `high` if NVENC freezes with HAGS on and VRAM nearly full. The display driver's own raise has its own switch, [`PFVD_NO_RT_GPU`](#virtual-display-driver-switches). |
| `PUNKTFUNK_IDD_ADAPTIVE` | `1` · `0` | Watches whether encoding keeps up with the frame rate, on by default. While it falls behind, the previous [Automatic](#bitrate) stops climbing on every codec but PyroWave, Instant Replay pauses under **Pause Instant Replay** `auto`, and an NVENC, VA-API or Vulkan Video encoder on Linux hands back finished frames about a frame later, unless that only queues them. `0` turns all three off. Either way, both Automatics stay within what the encoder finishes inside one frame. Moonlight sessions don't use it. |
| `PYROWAVE_QUEUE_PRIORITY` | `realtime` (default) · `high` · `off` | [PyroWave](/docs/pyrowave): ask the GPU to run the encode ahead of the game. On Linux an NVIDIA GPU defaults to `high`, because its `realtime` queue slows every submit. On Linux only `punktfunk-encode-worker` may raise it, never the host — see [GPU scheduling priority](/docs/running-as-a-service#gpu-scheduling-priority). `off` if the desktop stutters while streaming. |
| `PUNKTFUNK_ENCODE_WORKER` | path · `off` | Where the host finds `punktfunk-encode-worker` (default beside the host, then `PATH`; the NixOS module sets it). `off` runs PyroWave and the NVIDIA frame convert from the host binary at normal priority. |
| `PUNKTFUNK_SCRIPTING` | path | Where the host finds the `punktfunk-scripting` plugin runner. Set it when `punktfunk-host plugins add` works but the console says the runner isn't installed — the service's `PATH` is shorter than your shell's. |

## Diagnostics

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_PERF` | `1` | Log per-stage timing (capture, encode, send). |
| `RUST_LOG` | `info` · `debug` · `trace` | Log detail. Windows logs go to `%ProgramData%\punktfunk\logs\`. |
| `PUNKTFUNK_VIDEO_DROP` | `1`–`90` (percent) | Drop that share of video packets to test error correction. Testing only. |
| `PUNKTFUNK_PACKET_LOG` | directory | Write a binary file per session with the send or receive time of every video packet. The host and the native clients read it. Testing only: the files grow by up to a few MB per second. |
| `PUNKTFUNK_ABR_RECORD` | `0` | Keep no session records. By default the host writes one per streaming session: when each video frame left and arrived, its size, and every bitrate change. Records hold no address, name or title and stay on the host, at most 200 MB per device and 1 GB in all. [`abr-record`](/docs/host-cli#abr-record) prints one. |

The host also reads debugging variables not listed here; they change between releases.

## Client-side (native clients)

The Linux and Windows clients, the Decky plugin and the `punktfunk` CLI read these, not the host.
The host also reads `PUNKTFUNK_AUDIO_HIRES` and `PUNKTFUNK_CONFIG_DIR`, each for its own purpose.
An on/off variable here is off at `0`, `false`, `off` or `no` (any case) and on at any other value.

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_DECODER` | `native-vulkan` · `native-vaapi` · `native-v4l2` (Linux) · `native-d3d11va` (Windows) · `software` | Pins the decoder; the order it replaces is in the [Support matrix](/docs/support-matrix#client-decode). The older `vulkan`, `vaapi` and `d3d11va` still work. |
| `PUNKTFUNK_VAAPI_DEVICE` | path, e.g. `/dev/dri/renderD129` | Linux: the render node VAAPI decodes on. Unset: the first node where VAAPI starts, the presenting GPU's vendor first. |
| `PUNKTFUNK_V4L2_DEVICE` | path, e.g. `/dev/video0` | Linux: the decoder node V4L2 decodes on. Unset: the first `/dev/video*` node that takes the codec. |
| `PUNKTFUNK_VK_ADAPTER` | name substring | The GPU the client presents on. Unset prefers a discrete GPU. |
| `PUNKTFUNK_PREFER_PYROWAVE` | `1` | Ask for [PyroWave](/docs/pyrowave) where the client's own setting isn't reachable, such as a headless launch. |
| `PUNKTFUNK_PAD_SPEAKER_PATH` · `PUNKTFUNK_PAD_SPEAKER_VOLUME` | byte (default `0x20` / `0x64`) | Which DualSense output [controller audio](/docs/controller-audio) plays to, and how loud. Change them only if the pad's speaker stays silent. |
| `PUNKTFUNK_PAD_AUDIO_PROFILE` | `0` | Linux: don't switch a wired DualSense's sound card to **Pro Audio** while streaming controller audio. Without it the voice coils fold into the speaker pair. |
| `PUNKTFUNK_OSD_SCALE` | multiplier (default `1`) | Scales the in-stream overlay on top of display scaling. The overlay's final scale stays between 0.5× and 4×. |
| `PUNKTFUNK_CONFIG_DIR` | path | Where this client keeps its identity, saved hosts and settings (default `$XDG_CONFIG_HOME/punktfunk`, which is `~/.config/punktfunk` unless that variable is set, and `%APPDATA%\punktfunk` on Windows). Empty is ignored. Moving it moves that identity, so paired hosts need pairing again. The Flatpak keeps its own in `~/.var/app/io.unom.punktfunk/config/punktfunk` and copies an older `~/.config/punktfunk` the first time it starts. The private key is readable only by the account that created it. |
| `PUNKTFUNK_AUDIO_HIRES` | `1` · `48000` · `96000` · `<rate>/<bits>` · `0` | Asks for lossless audio, over the client's audio-format setting: `1` is 96 kHz/24-bit, a bare rate is 24-bit, `48000/16` is the cheapest. `0` or empty forces Opus; anything else is ignored. The host's **Lossless audio** reads the same name as on/off. |
| `PUNKTFUNK_NO_AEC` | `1` | Turn microphone echo cancellation off for this run. |
| `PUNKTFUNK_PRESENT_MODE` | `mailbox` · `fifo` · `immediate` · `fifo_relaxed` | Vulkan present mode. With V-sync on the default is `mailbox`, else `fifo` (AMD's Windows driver has no mailbox); in fullscreen on a driver whose surface offers `FIFO_LATEST_READY`, that mode comes first. With V-sync off `immediate` comes first, which on Wayland asks the compositor to tear. |
| `PUNKTFUNK_PRESENTER` | `arrival` | Show frames the moment they decode, bypassing frame pacing. A diagnostic. |
| `PUNKTFUNK_PRESENT_BACKEND` | `d3d11` · `vulkan` | Windows: how the client draws to the screen. Unset uses Vulkan where the GPU's Vulkan driver can show hardware-decoded video, and Direct3D 11 otherwise. Any other value is ignored. |
| `PUNKTFUNK_VRR_FIFO` | `1` | Follow a variable-refresh screen on a driver too old for the modern mode; costs latency on a fixed-refresh screen. The Detailed [stats overlay](/docs/stats) shows `vrr yes` when it works. |
| `PUNKTFUNK_VRR_PACE` | `0` | Shows each frame as it arrives, instead of holding it a moment for an even spacing — on a variable-refresh screen a moment of jitter, on a fixed one up to a refresh. Try it if *Lowest latency* feels uneven or slow. |
| `PUNKTFUNK_PACE_TAIL` | `0` | Sizes the hold from the typical jitter alone, instead of also covering the latest late arrivals. The default hold keeps a link with a long tail from showing frames late; this is the way back if it holds too long. Only where frames are shown at their due time (a variable-refresh screen, or no on-screen timing): on a fixed screen the client times frames to the refresh and the tail stays out. |
| `PUNKTFUNK_PRESENT_WAIT2` | `1` | Time frames with the newer `VK_KHR_present_wait2` where the driver's on-screen stamps are not in use (Linux turns it on with them). An experiment elsewhere: on AMD's Windows driver it drops frames below the screen's refresh rate. |
| `PUNKTFUNK_PRESENT_TIMING` | `0` or `1` | Read each frame's on-screen time from the driver (`VK_EXT_present_timing`) instead of timing it from the client. On by default on Linux, where Mesa and NVIDIA offer it; `0` turns it off, `1` tries it elsewhere. The presenter's summary line says `glass=timing` when it is in use. |
| `PUNKTFUNK_SURFACE_FEEDBACK` | `0` | Linux: stop asking the compositor for its own on-screen time of each frame (`wp_presentation`), which also drops the window's game content tag. On by default; it is what the stats line's `scanout` / `composited` word reads, and what times frames on a Mesa without `VK_EXT_present_timing`. |
| `PUNKTFUNK_SDR_8BIT` | `1` | Use an 8-bit window buffer for SDR instead of 10-bit. An A/B for compositors that scan out only 8-bit buffers. |
| `PUNKTFUNK_FULLSCREEN_EXCLUSIVE` | `1` | Windows: take the screen with exclusive fullscreen (`VK_EXT_full_screen_exclusive`), so a variable-refresh screen follows the stream where the desktop would otherwise hold the window. An experiment; switching windows flickers. |
| `PUNKTFUNK_PRESENT_DEBUG` | `1` | Windows: log the D3D11VA hand-off window every second. The presenter's own summary line is always logged. |
| `PUNKTFUNK_THREAD_BOOST` | `0` | Leave the video threads (receive, decode, present) at normal priority instead of raising them. An A/B, and the way out if a driver misbehaves under a boosted thread. |
| `PUNKTFUNK_VAAPI_EXPLICIT_SYNC` | `0` | Linux: wait each VAAPI decode on the CPU before handing it to the presenter, instead of passing the GPU's own fence along. Costs one decode time of pipelining per frame; the way out if a driver shows a frame before it is done. |
| `PUNKTFUNK_DIRECT_PRESENT` | `0` | Draw every frame through the intermediate video image and a blit, as before, instead of straight into the swapchain image. An A/B; the direct path saves most of the present cost on an iGPU at 4K. |
| `PUNKTFUNK_NATIVE_SCANOUT` | `1` · `flip` | Linux desktop, Wayland: decoded pictures go to the compositor as the window's own buffer instead of through Vulkan, so it can put them on a display plane. Off by default. After two seconds on screen the client keeps it only where the compositor really scans the picture out (KWin composites it, so Vulkan presents there), and while the stats overlay is up Vulkan draws the frame. VAAPI pictures go as decoded; Vulkan Video and 4:2:0 PyroWave pictures are copied into a buffer the compositor can import first. HDR pictures join only after the compositor has scanned SDR ones out, and a compositor that answers no frame for a second sends the client back to Vulkan; letterboxed pictures stay on Vulkan, and so does every picture where the compositor refuses the buffers (NVIDIA under GNOME). `flip` hands the window between the two paths every three seconds, a bring-up check. |
| `PUNKTFUNK_VKDECODE_ARRANGEMENT` | `distinct` · `sampler` | Vulkan Video. `distinct` decodes into separate reference and output images on a device that also offers the shared arrangement, the way around a driver whose shared path faults at the first decode. `sampler` reads each picture through a sampler Y'CbCr conversion instead of per-plane views, which a device without those views does on its own. An A/B for that route. |
| `PUNKTFUNK_ABR_PROBE_KBPS` | kbps | Upper limit for the startup link measurement of the previous [Automatic](#bitrate). |
| `PUNKTFUNK_ABR_PROBE` | `0` | Skip that measurement; the previous Automatic then opens at the starting rate and climbs. |
| `PUNKTFUNK_ABR_MAX_MBPS` | Mbps | Cap on the previous Automatic's ceiling, for a client whose decoder can't keep up with what the link carries. |

## Bitrate

The client picks **Automatic** or a fixed bitrate; the host has no setting for the rate. In a
Punktfunk app the bitrate is the whole budget: video, error correction and audio all fit inside it.
The apps default to **Automatic**, and their speed test suggests a fixed rate. With Moonlight, set
the bitrate in Moonlight.

There are two Automatics, and a session in a Punktfunk app runs one of them:

| | New Automatic | Previous Automatic |
|---|---|---|
| **Runs when** | The host and the app both have it, and **New Automatic bitrate** is on | The app or the host is older, or the setting is off |
| **Who decides** | The host, from what the app reports about every frame | The app, which asks the host for each rate |
| **Opens at** | What a few packets sent before the first picture show the link carries, or 20 Mbps when they show nothing | 20 Mbps, or what a link measurement before the first picture found |
| **Adapts to** | The link, the host's encoder and the app's decoder, never under three packets a frame (about 2 Mbps at 60 Hz) or, with [PyroWave](/docs/pyrowave#fitting-the-link), 0.5 bits per pixel | The same, never below 2 Mbps |
| **In the [stats overlay](/docs/stats#what-sets-the-bitrate)** | A line that says what sets the bitrate | `Link`, and `bitrate lowered:` after a cut |

With the new one the host also paces a session on a fixed rate, and the overlay says when the
link, the encoder or the decoder can't hold that rate.

## Multiple devices at once

The host runs up to 4 streams at once. A fifth waits until one of them ends, and the limit can't be
changed. Whether a second device gets its own screen is up to
[A second device connects](/docs/virtual-displays#a-second-device-connects).

## Settings documented elsewhere

- **Virtual displays**: what happens after a device disconnects, what your monitors do while
  streaming, and scaling: [Virtual displays](/docs/virtual-displays).
- **Which GPU** on a multi-GPU machine: **Host → GPUs**.
- **Event hooks and webhooks** — `hooks.json`: [Events & hooks](/docs/automation).
- **Per-game stream settings** — `library-overrides.json`:
  [Stream settings for a game](/docs/game-library#stream-settings-for-a-game).
- **Browser streaming** ports: [Browser Client](/docs/browser-client).
- **Encoder prerequisites** — drivers and firmware: [Requirements](/docs/requirements).
- **Client settings** — resolution, bitrate, codec, HDR: [Client settings](/docs/client-settings).
