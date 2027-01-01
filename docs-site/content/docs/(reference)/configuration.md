---
title: Configuration
description: Every host setting and what it does, and the host.env file for the options the web console doesn't show.
---

You change the host's settings on the **Host** page of the [web console](/docs/web-console). The
first part of this page lists all of them. The rest is about [`host.env`](#hostenv), a text file for
options the console doesn't show. The host finds the desktop, the encoder and the input method on
its own, so most hosts need nothing in that file.

The resolution and the bitrate aren't host settings. The client chooses them:
[Bitrate](#bitrate). [Words used here](/docs/how-it-works#words-used-here) explains words such as
compositor, gamescope and seat.

## Settings in the web console

Open **Host** in the console. The settings are in groups such as **Streaming**, **Video** and
**Audio**. **Show advanced** adds the settings most people never change. The search field finds a
setting by its name or by its `host.env` name.

The last column of the table says when a change applies. After you change a setting marked *after a
restart*, the page shows a **Restart Punktfunk** button.

A locked setting says what set it: a line in `host.env` or an option of `serve`. To change it in the
console again, remove the line or the option and restart the host.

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
| VR game on the host's screen (Linux) | `PUNKTFUNK_VR_GAME_ON_SCREEN` | `on` · `off` | `off` | at once |
| Mouse speed (Linux) | `PUNKTFUNK_GAMESCOPE_MOUSE_SPEED` | 10–500 % | `100` | at once |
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
| Invite server | `PUNKTFUNK_INVITE_SERVER` | text, up to 260 characters | — | at once |
| Seat limit (Linux, Windows) | `PUNKTFUNK_SEAT_LIMIT` | 1–8 seats | `6` | after a restart |
| Seats kept warm (Linux, Windows) | `PUNKTFUNK_STEAM_PREWARM` | 0–8 seats | `1` | after a restart |
| Stop an idle seat after (Linux, Windows) | `PUNKTFUNK_SEAT_IDLE_STOP_MIN` | 0–1440 min | `240` | after a restart |
| End a seat's stream when its game exits (Linux, Windows) | `PUNKTFUNK_SEAT_END_ON_GAME_EXIT` | `on` · `off` | `on` | next session |
| Highest mode per seat (Linux, Windows) | `PUNKTFUNK_SEAT_MAX_MODE` | text, up to 24 characters | — | next session |
| Allow profile takeover (Linux, Windows) | `PUNKTFUNK_SEAT_TAKEOVER` | `on` · `off` | `on` | next session |
| Seats update your games (Linux) | `PUNKTFUNK_SEAT_LIBRARY_WRITABLE` | `on` · `off` | `on` | next session |
| Players keep their controllers (Windows) | `PUNKTFUNK_SEAT_BACKGROUND_INPUT` | `on` · `off` | `on` | at once |
| Check for updates | `PUNKTFUNK_UPDATE_CHECK` | `on` · `off` | `on` | at once |
| Console updates | `PUNKTFUNK_UPDATE_APPLY` | `on` · `off` | `on` | at once |
| Tray autostart (Linux, Windows) | `PUNKTFUNK_TRAY_AUTOSTART` | `on` · `off` | `on` | at once |

The table shows the values a Linux host takes. A Mac host always encodes with VideoToolbox. On
Windows, two rows differ:

- **Encoder** takes `auto` · `nvenc` · `amf` · `qsv` · `mf`.
- **Default controller** takes `auto` · `xbox360` · `xboxone` · `xboxelite` · `dualsense` ·
  `dualsenseedge` · `dualshock4` · `steamdeck` · `steamcontroller` · `steamcontroller2` ·
  `switchpro` · `joyconpair` · `8bitdoultimate2` · `8bitdopro2` · `8bitdopro3` · `horipadsteam`.

Some settings have an older name that still works in `host.env`: `PUNKTFUNK_GS_ENCRYPT`,
`PUNKTFUNK_GS_ADAPT`, `PUNKTFUNK_HOST_AUDIO=1` (**Where audio plays** is `host_and_client`) and
`PUNKTFUNK_KEEP_DEFAULT=1` (**Where audio plays** is `follow_default`).

### Go back to the defaults

A setting you changed has a reset button beside it, which puts back its default. **Reset all**, next
to **Show advanced**, does that for every setting you changed. The button asks before it resets
anything, and it is only there while a setting differs from its default.

**Reset all** leaves three things as they are:

- the graphics card under **Video**
- the choices for when a game or stream ends, under **Session**
- the settings that `host.env` or an option of `serve` locks

The settings on **Displays** are separate too. To reset one setting from a terminal, run
[`punktfunk-host settings set <id> null`](/docs/host-cli#settings) and restart the host.

### What some settings do

#### Streaming

| Setting | What to know |
|---|---|
| **New Automatic bitrate** | On, the host sets the bitrate from what the app measures. Off, the app asks for the bitrate itself, as before 1.0.0. An older app does that either way. [Bitrate](#bitrate) compares the two. Moonlight has **Moonlight adaptive bitrate** instead. |
| **Host name** | The name devices show for this host. Leave it empty to use the computer's name. |
| **GameStream encryption** | **Offer** lets Moonlight choose whether to encrypt video, audio and input. **Video only** offers encryption for the video alone. **Off** offers none. **Require** refuses a client that can't encrypt. |
| **Moonlight adaptive bitrate** | While Moonlight reports lost packets, the host lowers the bitrate and adds error correction. |
| **ChaCha20 cipher** | A second cipher for devices that have no AES hardware, such as older TVs. Only a client that asks for it gets it. The others use AES-GCM. Both are equally safe. |

#### Video

| Setting | What to know |
|---|---|
| **Encoder** | `auto` picks the best encoder for your graphics card. `software` encodes on the processor. It is Linux-only, and `auto` never picks it. How `auto` chooses: [Support matrix](/docs/support-matrix#how-the-host-picks-a-backend). |
| **Full color 4:4:4** | Allows full color on this host, which makes text sharper. Each client asks for it with its own **Full chroma (4:4:4)** setting. It works in Punktfunk apps only. Moonlight gets 4:2:0, except [PyroWave from a Moonlight fork](/docs/pyrowave#from-a-moonlight-client). |
| **Game frame limit** | Limits how fast a game draws in gamescope sessions. The game sees a display with that refresh rate. The stream still runs at the client's rate. |
| **Display refresh multiple** | Runs the virtual display faster than the stream, so a frame that is slightly late still shows. The stream keeps its own rate. `0` lets the host choose: twice the rate on Windows for streams up to 500 Hz, and off elsewhere. `1` turns it off. A game with V-Sync draws at the display's rate, so it draws more frames than you see unless you limit it. |
| **Extra resolutions** | More sizes that games and Windows can choose for the virtual display, such as `2560x1440`. A size larger than the stream is skipped, and only the first 16 count. |
| **Cursor capture** | How the screen capture picks up the mouse pointer. Leave it on `auto` unless the pointer looks wrong in the stream. |
| **Vulkan encoding** | On, an AMD card encodes HEVC and AV1 through Vulkan Video, and an Intel card encodes AV1 that way. Off, both use VAAPI, which has no AV1. |
| **Direct capture** | On Sway and other wlroots desktops, Hyprland and niri, the host captures the screen directly. Off, or when that fails, it uses the desktop's screen sharing. Umbriel and mango have no screen sharing, and the host doesn't use the one Aqueous has, so none of the three can stream with this off. |
| **On-demand capture** | GNOME 49 and later. The virtual display draws each frame when the stream asks for it, instead of on a timer. |
| **KWin capture pacing** | KDE Plasma. Turn it on if frames drop while the pointer moves. |
| **PyroWave quality** | How many bits each pixel gets in a [PyroWave](/docs/pyrowave) stream. A client that sets its own **PyroWave quality** uses that instead. With the client's bitrate on **Automatic**, the stream uses between 0.5 and this value. With a fixed bitrate it always uses this value. |
| **PyroWave bitrate cap** | The highest bitrate any [PyroWave](/docs/pyrowave) stream can use, on **Automatic** or fixed. `0` means no cap. |
| **Pause Instant Replay** | For NVIDIA cards on Windows. Instant Replay shares the encoder with the stream. `auto` pauses it once a stream falls behind while another app encodes. `on` pauses it for every stream. Both turn it back on after the last stream: [Stutter while Instant Replay is on](/docs/troubleshooting-stream#stutter-while-nvidia-instant-replay-is-on-windows). |

#### Audio

| Setting | What to know |
|---|---|
| **Where audio plays** | **Device only**: the host is quiet while you stream. **Device and host**: the host's speakers play too. **Host's own output**: the host doesn't change its audio devices, and streams what plays on the default one. A client can also ask the host to keep playing, with its own [**Play audio on**](/docs/client-settings#audio) setting. |
| **Audio quality** | In stereo, `high` is 256 kbps, `standard` is 128 kbps and `low` is 96 kbps. Choose a lower one for a slow connection. |
| **Lossless audio** | Sends uncompressed audio to a client that asks for it. In stereo that takes 1.4–8.5 Mbps, and the host does it only when it fits in a quarter of the video bitrate. The desktop apps ask for it with the variable of the same name: [Client-side](#client-side-native-clients). |
| **Voice chat** | **On the host** keeps voice chat out of the stream, so friends who stream from this host don't hear themselves. The host recognizes Discord, Vesktop, WebCord, ArmCord, Legcord, TeamSpeak and Mumble. **Voice chat apps** adds others by a part of their name, such as `firefox`. See [Friends over the internet](/docs/friends-over-the-internet#voice-chat-while-they-play). |
| **Audio redundancy** | Sends all audio twice, so that a lost packet doesn't interrupt the sound. `auto` does it only while packets are being lost, and only for a client that supports it. |

#### Controllers

| Setting | What to know |
|---|---|
| **Steam USB gadget** | Connects a virtual Steam Deck controller as a USB device, so Steam supports all of its controls. `auto` uses it on SteamOS only. |
| **DualSense over USB/IP** | Gives each virtual DualSense its own sound card. Some games need that to use the [controller's speaker](/docs/controller-audio). |

#### Game Mode

These settings apply to [gamescope](/docs/gamescope) sessions on Linux, which include Game Mode.

| Setting | What to know |
|---|---|
| **VR game on the host's screen** | While you stream a VR game, Game Mode also shows the game on the host's TV or monitor. |
| **Adaptive sync** | Shows each frame as soon as the game draws it, instead of waiting for the next refresh. |
| **Per-session isolation** | Gives each session its own input and sound. |
| **Grab the cursor** | Locks the pointer inside the game. Games and menus that need a free pointer can stop working. |
| **Use Punktfunk's gamescope** | Makes Game Mode run Punktfunk's own gamescope, which HDR needs. `auto` does it only when needed. |

#### Network

| Setting | What to know |
|---|---|
| **Disconnect timeout** | How long a client can be silent before the host counts it as gone. A [kept display](/docs/virtual-displays#keep-alive) starts its wait from then. A client that quits on purpose counts as gone at once. |
| **Invite server** | The [invite server](/docs/how-it-works#a-friend-outside-your-network) for [friend invites](/docs/friends-over-the-internet). Write its name, and add its port after a colon if that isn't 9770. Punktfunk's own is `invite.punktfunk.unom.io`, or you can [run your own](/docs/run-an-invite-server). While this is empty, the host contacts no invite server, and **Invite a friend** asks you to choose one. A change ends the open invites. |

#### Seats

| Setting | What to know |
|---|---|
| **Seat limit** | The most seats the host can have. On Windows, a higher limit leaves fewer displays for devices that stream your own desktop: [How many seats](/docs/profiles#how-many-seats). |
| **Seats kept warm** | How many seats start together with the host, so their players don't wait. The host takes the people who played last, and only those who played in the last 14 days. A seat nobody uses stops after the time in **Stop an idle seat after**. |

## host.env

`host.env` is a text file that the host reads when it starts.

| | Linux | Windows | macOS |
|---|---|---|---|
| File | `~/.config/punktfunk/host.env` | `%ProgramData%\punktfunk\host.env` | `~/.config/punktfunk/host.env` |
| Apply an edit | `systemctl --user restart punktfunk-host` | `punktfunk-host service restart` (elevated) | **Restart Punktfunk Host** in the menu bar |

Write one `KEY=value` per line. Write a key in capitals, as the tables show it. A line that starts
with `#` is a comment. An edit has no effect until you restart the host. The console's **Restart
Punktfunk** works too.

You can also write a console setting here. The console then shows that setting as locked until you
remove the line.

How to write on and off:

- **A setting of the console** takes `on` or `off`, and also `1`/`0`, `true`/`false` and `yes`/`no`.
  The host ignores any other value and logs a warning.
- **A variable from the tables below** is off at `0`, `false`, `off` or `no`, in any case, and on at
  any other value, unless its row says otherwise. So `PUNKTFUNK_NO_MIC_INSTALL=0` still installs the
  virtual microphone.

## Session variables (Linux) [#session-anchors]

Leave these unset. The host normally runs as a `systemctl --user` service. It then follows the
session you are in, Game Mode or the desktop, and sets these variables itself on every connect.

| Variable | Set it only when |
|---|---|
| `XDG_RUNTIME_DIR` | The host runs outside a user service, for example from ssh or cron. The value is `/run/user/<uid>`, with the uid that `id -u` prints. A wrong uid breaks audio, capture and connections. |
| `DBUS_SESSION_BUS_ADDRESS` | The same case. The value is `unix:path=/run/user/<uid>/bus`. |
| `WAYLAND_DISPLAY`, `XDG_CURRENT_DESKTOP` | You run the [headless KDE session](/docs/kde#headless-session). Its `host.env.kde` sets them. |

## Core

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_COMPOSITOR` | `kwin` · `mutter` · `gamescope` · `wlroots` · `hyprland` · `niri` · `umbriel` · `mango` · `aqueous` (also `kde`, `plasma`, `gnome`, `sway`, `wlr`, `river`, `hypr`, `biri`, `mangowm`, `mangowc`) | Sets the [compositor](/docs/how-it-works#words-used-here) the host works with, instead of the one it finds. The host then stops following the session you are in, so a switch between Game Mode and the desktop ends the stream. Set it only on a computer that always runs the same session. |
| `PUNKTFUNK_INPUT_BACKEND` | `libei` · `kwin` · `gamescope` · `wlr` · `wlr-layout` (Umbriel) | How the host sends input to the desktop. It counts only together with `PUNKTFUNK_COMPOSITOR`. Without that, the host picks the way that fits the desktop it finds. An unknown value is ignored. |
| `PUNKTFUNK_VIDEO_SOURCE` | `virtual` (default) · `portal` | Moonlight only. `portal` streams a monitor you already have instead of a virtual display. Streaming a GNOME 50+ monitor in HDR needs it: [HDR](/docs/hdr#linux--gnome). |
| `PUNKTFUNK_CAPTURE_MONITOR` | connector name, e.g. `DP-2`; on Windows the display name, e.g. `\\.\DISPLAY1`; on a Mac the display number | Streams this physical monitor instead of a virtual display, whatever the console says. On Linux and macOS, [`punktfunk-host list-monitors`](/docs/host-cli#list-monitors) lists the names. With a name that matches no monitor, a stream doesn't start. See [Stream a real monitor](/docs/stream-a-monitor). |
| `PUNKTFUNK_MONITOR_LINGER_MS` | ms | Keeps a client's virtual display this long after it disconnects. Unset, the display is removed at once. Use [After a device disconnects](/docs/virtual-displays#keep-alive) in the console instead. |
| `PUNKTFUNK_ZEROCOPY` | `1` · `0` | Linux: the encoder reads each captured frame directly from the graphics card's memory. Unset, the host does this where it can and otherwise copies frames through the processor. `0` always copies. `1` ends in an error where it can't. |
| `PUNKTFUNK_RENDER_NODE` | path, e.g. `/dev/dri/renderD129` | Linux: the graphics card for a gamescope that the host starts, for both the game and the encoder. That includes Game Mode when the host restarts it at your device's size. Unset, it is the card the desktop uses. A stream of a running desktop always uses that desktop's card. A card you choose under **Host** → **Video** → **GPUs** takes priority: [Two graphics cards](/docs/requirements#two-graphics-cards). |
| `PUNKTFUNK_RENDER_ADAPTER` | name substring, e.g. `4090` | Windows: the graphics card to encode on, by a part of its name. A card you choose under **Host** → **Video** → **GPUs** takes priority: [Two graphics cards](/docs/requirements#two-graphics-cards). |
| `PUNKTFUNK_VAAPI_LOW_POWER` | `0` | Intel on Linux: don't use the low-power encoder (VDEnc). Unset, the host uses it where it exists and can control the bitrate. |

## gamescope (Linux)

These come on top of the [**Game Mode** settings](#game-mode) in the console. See
[gamescope](/docs/gamescope).

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_GAMESCOPE_SESSION` | `steam` | The host starts a `gamescope-session-plus` session at the client's resolution and refresh rate. For a computer with no monitor that only streams. |
| `PUNKTFUNK_GAMESCOPE_ATTACH` | `1` · `0` | Streams the gamescope that already runs, at its own resolution, and never stops it. Without it, the host takes Game Mode over. Takes priority over `PUNKTFUNK_GAMESCOPE_SESSION`. To stream the screen connected to the host, choose it under **Displays** → **Stream this monitor** instead. |
| `PUNKTFUNK_GAMESCOPE_NODE` | `auto` · node id | Streams one PipeWire video node of a running gamescope, at its own resolution. Takes priority over `PUNKTFUNK_GAMESCOPE_SESSION`. |
| `PUNKTFUNK_GAMESCOPE_APP` | command | What a gamescope session runs when no game is chosen, e.g. `vkcube --wsi xcb`. |
| `PUNKTFUNK_GAMESCOPE_BIN` | path | The gamescope binary for sessions the host starts. Unset: `punktfunk-gamescope` on `PATH`, then `gamescope`. |
| `PUNKTFUNK_GAMESCOPE_WSI_LAYER_DIR` | path | The directory of the Vulkan layer that lets games in gamescope draw in HDR. The default is `/usr/lib/punktfunk/vulkan/implicit_layer.d`, and the NixOS module sets it. |

## Compositor-specific (Linux)

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_KWIN_VIRTUAL_PRIMARY` | `1` · `0` | `1` makes the virtual display the only one, `0` adds it to your monitors. Use [Your monitors while streaming](/docs/virtual-displays#topology) in the console instead. |
| `PUNKTFUNK_MUTTER_VIRTUAL_PRIMARY` | `1` · `0` | The same. Either name works on any compositor. |

## Hooks

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_RECOVER_SESSION_CMD` | command | Linux: runs when a client connects while no desktop is running, for example after the desktop crashed. It runs at most once a minute. A typical command is `sudo -n systemctl restart gdm`, with a sudoers rule that allows it. |
| `PUNKTFUNK_ON_CONNECT_CMD` | command | Runs when a client connects, Moonlight included. The command gets the event as JSON on stdin and as `PF_EVENT_*` variables. Filters and webhooks: [Events & hooks](/docs/automation). |
| `PUNKTFUNK_ON_DISCONNECT_CMD` | command | The same on disconnect; `PF_EVENT_REASON` is `quit`, `timeout` or `error`. |

## Video encoding and error correction

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_FEC_PCT` | `0`–`90` (percent) | A fixed share of error correction. Leave it unset: the host then starts at 10 % and adjusts between 5 and 50 % by the loss it sees. `0` turns error correction off. With Moonlight, this is the lowest and the starting share instead. |
| `PUNKTFUNK_OH264_GOP` | frames (default fps × 600) | How often the software encoder sends a full picture. `0` lets the encoder decide. |
| `PUNKTFUNK_NVENC_RAW` | `1` · `0` | NVIDIA on Linux: converts each captured frame directly into the encoder's input, on by default. `0` adds a copy. |
| `PUNKTFUNK_NVENC_DIRECT` | `1` · `0` | NVIDIA on Linux: encodes a frame in place when its memory layout is linear, on by default. `0` copies it into the encoder's input first. |
| `PUNKTFUNK_NVENC_RM_IMPORT` | `1` · `0` | NVIDIA on Linux: how the encoder opens a frame that it encodes in place. On, the default, uses the driver's own memory object. `0` uses EGL. |
| `PUNKTFUNK_VULKAN_DIRECT_PLANES` | `1` · `0` | Vulkan Video on Linux: writes the converted picture directly into the encoder's input where the driver allows it, on by default. `0` adds a copy. |

## Gamepads

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_XBOX_BACKEND` | `hid` · `xusb` *(default: automatic)* | Windows: which virtual Xbox controller the host creates. Steam, SDL, DirectInput and Windows.Gaming.Input see `hid`, and XInput sees it through Windows' `xinputhid` filter. `xusb` is an Xbox 360 controller that games read through XInput, and that Steam and SDL see too. Unset, the host uses `hid` where `xinputhid` is installed and `xusb` where it isn't, such as on Windows Server. |
| `PUNKTFUNK_PAD_AUDIO_SLOTS` | `1`–`4` (Windows `1`, Linux `4`) | How many controllers get their own [speaker and haptics](/docs/controller-audio) audio at once. |
| `PUNKTFUNK_PAD_SINK_NAME` | template | Linux, debugging: the `node.name` of each controller's mono speaker node. `{pad}` and `{mac}` are filled in. Each controller gets the three nodes of a real DualSense: a mono speaker, a 4-channel node for speaker and haptics, and a hidden 4-channel parent. |
| `PUNKTFUNK_PAD_SINK_DESC` | template | Linux, debugging: the `node.description` of every controller node (default `Wireless Controller`). |
| `PUNKTFUNK_PAD_SINK_SPLIT_NAME` | node name · `0` | Linux, debugging: the `api.alsa.split.name` that GE-Proton opens for haptics. The default is the hidden parent, `alsa_output.hw_punktfunkpad<N>_0`. `0` leaves the name out, and GE-Proton then uses PulseAudio. |
| `PUNKTFUNK_PAD_SINK_PARENT_CLASS` | media class (default `Audio/Sink/Internal`) | Linux, debugging: the `media.class` of the hidden parent, for a session manager that refuses `Internal` nodes. |

## Audio / microphone

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_AUDIO_GAIN` | number (default `1.0`, max `8.0`) | Makes the streamed sound louder, for Moonlight too. A limiter softens the peaks. On Windows, the streaming output starts every session at full volume, and its volume slider only lowers the stream. |
| `PUNKTFUNK_STREAM_SINK` | unset · `stream` · `0` | Linux: where the host captures the desktop's sound. Unset, it creates an output named **Punktfunk Stream Speaker**, makes it the default while you stream and records it. `stream` uses a capture stream instead of that output. `0` records your current default output. |
| `PUNKTFUNK_MIC_DEVICE` | name substring | Windows: the device the client's microphone is routed to. |
| `PUNKTFUNK_LOOPBACK_DEVICE` | name substring | Windows: the output device whose sound is streamed, instead of the one the host picks. With **Where audio plays** on **Host's own output**, this has no effect, and the host captures the default output. |
| `PUNKTFUNK_MIC_LEGACY_BUFFER` | `1` | Buffers the client's microphone by a fixed amount instead of adapting it. If the microphone only sounds right with this set, [report it](/docs/report-an-issue). |
| `PUNKTFUNK_NO_MIC_INSTALL` | `1` | Windows: don't install the virtual microphone. |
| `PUNKTFUNK_NO_AUDIO_MINT` | `1` | Windows: don't create the host's own audio devices from Steam's streaming audio driver. The host then picks existing devices by name. |

## Windows host

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_EXCLUSIVE_REASSERT_MS` | ms (default `2000`), `0` off | How often the host checks that your monitors stay off while a stream has them turned off ([Your monitors while streaming](/docs/virtual-displays#topology)). If Windows or a driver turned one on, the host turns it off again. |
| `PUNKTFUNK_STANDBY_SINK_KEEP` | any value but `0`/`off` | Leaves a connected but inactive display alone while you stream, such as a TV on standby or a capture card. By default the host turns it off, because Windows keeps drawing for it. This also stops **Disable monitor devices (PnP)** from disabling monitors. |
| `PUNKTFUNK_NO_ISOLATE` | `1` | Adds the virtual display to your monitors instead of making it the only one. Use [Your monitors while streaming](/docs/virtual-displays#topology) in the console instead. |
| `PUNKTFUNK_HOST_CMD` | `serve` | The command the service runs. Every install writes `serve`. Without this line the service runs `serve --gamestream`. `punktfunk-host service install` writes the line again and keeps **GameStream** on. |
| `PUNKTFUNK_WEB_CONSOLE` | `off` | The service doesn't start the web console. |
| `PUNKTFUNK_AMF_FULL_RANGE` | `on` · `off` | AMD: whether the encoder writes full-range color. Leave it unset: the host tests the card once at the first stream. Radeon RX 9000 cards write limited range only, so their 8-bit streams use that. `off` uses limited range on any AMD card. `on` skips the test. |

### Virtual display driver switches

The virtual display's driver reads three switches of its own. They are for a bug report, not for
tuning: set one, compare two streams, then clear it.

The driver reads them from the system environment variables, not from `host.env`. Open Command
Prompt as administrator. The first line sets a switch and the second clears it:

```bat
setx /M PFVD_NO_RT_GPU 1
setx /M PFVD_NO_RT_GPU ""
```

The table says when a new value applies. To clear a switch that was already set when Windows
started, restart Windows afterwards.

| Variable | Values | What it does |
|---|---|---|
| `PFVD_NO_RT_GPU` | any value | Turns off the driver's real-time GPU priority. That priority lets frames reach the encoder on time while a game uses the whole graphics card. Applies after an adapter restart. |
| `PFVD_DEBUG_LOG` | any value | Writes the driver's log, `pfvd-driver.log`, to `C:\Windows\ServiceProfiles\LocalService\AppData\Local\Temp`. Unset, a release driver writes no log file. Applies after an adapter restart. |
| `PFVD_POOL_BYPASS` | `0` · any other value | Whether the encoder reads the display's frame in place or from a copy. `0` copies every frame. Any other value reads in place on every encoder that can. Unset, the NVIDIA, AMD and Intel encoders read in place and the Media Foundation encoder copies. Applies to the next stream. |

To restart the adapter, make sure no stream is running and open **Device Manager**. Under **Display
adapters**, disable **Punktfunk Virtual Display**, then enable it again.

## Network & discovery

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_NATIVE_PORT` | port (default `9777`) | The UDP port for Punktfunk apps, the same as `serve --native-port`. Apps that find the host on the network learn it on their own. With a value that isn't a port, the host doesn't start. |
| `PUNKTFUNK_DSCP` | `1` · `0` | Marks sound and picture packets as urgent for your router (QoS), in both directions. Unset, the host marks them on a private network and not toward the internet. `1` always marks them, `0` never. |
| `PUNKTFUNK_JUMBO` | `0` · `1` | Larger packets, called jumbo frames. Unset, they follow the network adapters, as described below. `0` turns them off, `1` forces 9000. |
| `PUNKTFUNK_WIRE_MTU` | on-wire MTU, e.g. `9000` or `1400` | A fixed packet size for every session. Above 1500, that means jumbo frames of that size. Below 1500, packets are smaller from the start, for a VPN or tunnel. Use the MTU your network adapter reports, not a `ping -l` size. For a Windows "9014 Bytes" jumbo packet that is `9000`. |

Jumbo frames turn on by themselves when the network adapters of both the host and the client are set
to an MTU above 1500. Every switch between them has to allow the same size. The host tests the
connection first, and packets stay at the standard size where it can't carry more. The larger size
starts during the stream, or with PyroWave on the next connect. Moonlight doesn't use jumbo frames.

## Auth, API & paths

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_MGMT_TOKEN` | token | Leave it unset: the host writes its own token for the management API to `~/.config/punktfunk/mgmt-token`. A value set here is saved to that file and removed from the host's environment. A Mac host doesn't read this line from `host.env`. |
| `PUNKTFUNK_PLUGIN_TOKEN` | token | The token for the plugin runner, which allows less. It works the same way, with the file `~/.config/punktfunk/plugin-token`. |
| `PUNKTFUNK_UI_PASSWORD_HASH` | argon2id hash | The hash of the console password. The console writes it to `~/.config/punktfunk/web-password`. See [Forgot or change your password](/docs/forgot-password). |
| `PUNKTFUNK_UI_PASSWORD` | password | A console password in clear text, for a reset. The next sign-in replaces it with the hash. |
| `PUNKTFUNK_MGMT_BIND` | `IP:PORT` (default `0.0.0.0:47990`) | Where the management API listens. `--mgmt-bind` takes priority. With `127.0.0.1:47990` only this computer reaches it, and paired clients can't show your library. Choose another port to run the host beside Sunshine or Apollo: [another streaming host is installed](/docs/troubleshooting-connect#another-streaming-host-sunshine-apollo--is-installed). The console, the plugin runner and the status icon find the new port on their own. |
| `PUNKTFUNK_UI_BIND` | address (default `0.0.0.0`) | Where the web console listens: `0.0.0.0` for your network, `127.0.0.1` for this computer only, or one address such as a VPN's. It never answers the internet. The Linux and Windows installers ask for it, and a Mac host writes `0.0.0.0` on its first start. On NixOS, use `services.punktfunk.web.bind`. |
| `PUNKTFUNK_UI_PLUGIN_PORT` | port (default console port + 1) | The port plugin pages load from. If the console's log says it couldn't open, choose a free port here. |
| `PUNKTFUNK_UI_SIGNIN_LOG` | `0` | Turns off the console's sign-in log. Unset, the console logs each sign-in and each wrong password, with the address it came from. |
| `PUNKTFUNK_CONFIG_DIR` | path | The config directory, which holds pairings, certificates and `apps.json`. The default is `~/.config/punktfunk`, and `%ProgramData%\punktfunk` on Windows. The desktop clients read the same name for their own files: [Client-side](#client-side-native-clients). |
| `PUNKTFUNK_PLUGIN_SANDBOX` | `off` | Runs [plugins](/docs/plugins) without their sandboxes, so they can do anything your account can. On Linux you need it only with a kernel that refuses unprivileged user namespaces. Run `systemctl --user edit punktfunk-scripting` there and add `Environment=PUNKTFUNK_PLUGIN_SANDBOX=off`, because the plugin runner doesn't read `host.env`. On Windows and macOS, set it in `host.env` and restart the host. |
| `PUNKTFUNK_PLUGIN_COMPILE` | `off` | Stops the plugin runner from compiling [plugins](/docs/plugins) ahead of time. A compiled plugin needs less memory. On Linux, run `systemctl --user edit punktfunk-scripting` and add `Environment=PUNKTFUNK_PLUGIN_COMPILE=off`. On macOS, set it in `host.env` and restart the host. On Windows, set it as a system environment variable and restart the computer. |
| `PUNKTFUNK_LIBRARY_ART_ROOTS` | directories, separated like `PATH` | Where the host may read game covers on this computer. This replaces the defaults, so list every directory. The defaults are your home and the system's icon and Flatpak directories on Linux, and `C:\Users` and your Steam and Playnite installs on Windows. When one is missing, the host logs `dropped local art the proxy may not serve`. |
| `PUNKTFUNK_LIBRARY_ART_CACHE` | path | Where downloaded covers are kept (default under `~/.cache` or `%LOCALAPPDATA%`). `punktfunk-host library art --clear` empties it. |
| `PUNKTFUNK_LIBRARY_ART_CACHE_MB` | MB (default `512`) | The most space that cache may take. The oldest covers go first. |

## Advanced performance tuning

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_FRAME_DRIVEN` | `1` · `0` | Encodes each frame when it arrives, on by default. `0` encodes at fixed times instead, which adds about half a frame of delay. |
| `PUNKTFUNK_GSO` | `1` · `0` | Sends several packets with one call to the system (UDP segmentation offload). On by default. When a client keeps losing packets, the host goes back to one packet per call for the rest of that session. `1` keeps it on even then. `0` turns it off, which takes more processor time, and above about 1 Gbps the host may not keep up. |
| `PUNKTFUNK_DELIVERY` | `auto` · `wake` · `burst` · `capped` · `smooth` | How fast the packets of one frame are sent, whatever the client asks for. Unset, the host sends them at the speed the connection can carry, which the client measures. `wake` starts every frame with a small group of packets and a short gap. `burst` sends each frame as fast as the network port allows. `capped` sends at about 0.8 Gbit/s. `smooth` spreads each frame out at three times its bitrate, which adds a few milliseconds per frame. A stream on the [new Automatic](#bitrate) ignores this setting. |
| `PUNKTFUNK_ACKED_REFS` | `on` · `off` | While packets are lost, the host builds each frame on one the client confirmed it received. A lost frame is then skipped, and the picture stays clean. Unset, this starts when the client reports loss and ends ten seconds after the last report. `on` keeps it on, `off` never uses it. Works with NVENC (H.264 and HEVC), Vulkan Video, VA-API, AMF and QSV. |
| `PUNKTFUNK_SPLIT_ENCODE` | `0` · `1` · `2` · `3` | Splits each frame between the encoders of an NVIDIA card that has more than one, for very high resolutions and refresh rates. Unset, the host splits from about 4K at 120 Hz. `1` always splits, `2` and `3` split into two or three parts, `0` never splits. |
| `PUNKTFUNK_NVENC_CLOCK_BOOST` | `1` | Windows, NVIDIA: keeps the graphics card at full speed while someone is connected. A stream alone leaves the card at its idle speed, where each frame takes two to three times as long to encode. Off by default, because it takes about 40 W more on a high-end card. |
| `PUNKTFUNK_NVENC_SUBFRAME` | `0` · `1` | NVENC hands over parts of a frame before the whole frame is done, for less delay. Unset, it is on where the card supports it and the stream has more than one slice. `0` turns it off, `1` uses it for every stream with more than one slice. It has no effect on most Windows hosts, where the card signals each finished frame. |
| `PUNKTFUNK_NVENC_PRESET` | `1` … `7` or `p1` … `p7` (default `1`) | The NVENC preset. A higher one looks better at the same bitrate, but each frame takes longer to encode. That adds delay and can drop frames at 4K or high refresh rates. Leave it at `1` unless the picture looks soft and the graphics card has time to spare. |
| `PUNKTFUNK_NVENC_SPLIT_ARBITRATE` | `1` | Lets NVENC change the split during a session when the resolution or refresh rate changes. |
| `PUNKTFUNK_GPU_PRIORITY_CLASS` | `realtime` (default) · `high` · `normal` · `off` | Windows: the priority of capture and encoding on the graphics card while a demanding game runs. `realtime` comes before the game and costs it some frame rate. Try `high` if NVENC freezes while hardware-accelerated GPU scheduling is on and the video memory is nearly full. The virtual display's driver has its own switch, [`PFVD_NO_RT_GPU`](#virtual-display-driver-switches). |
| `PUNKTFUNK_IDD_ADAPTIVE` | `1` · `0` | Watches whether the encoder keeps up with the frame rate, on by default. While the encoder falls behind, the host does three things. It stops raising the bitrate of the [previous Automatic](#bitrate), except with PyroWave. It pauses Instant Replay if **Pause Instant Replay** is `auto`. On Linux, it gives NVENC, VA-API and Vulkan Video about one frame more time. `0` turns all three off. Moonlight sessions don't use it. |
| `PYROWAVE_QUEUE_PRIORITY` | `realtime` (default) · `high` · `off` | [PyroWave](/docs/pyrowave) on Linux hosts: asks the graphics card to encode before it draws the game. On NVIDIA the default is `high`, because `realtime` is slower there. Set `off` if the desktop stutters while you stream. The priority needs `punktfunk-encode-worker`: [GPU scheduling priority](/docs/running-as-a-service#gpu-scheduling-priority). |
| `PUNKTFUNK_ENCODE_WORKER` | path · `off` | Where the host finds `punktfunk-encode-worker`. The default is the host's own directory, then `PATH`, and the NixOS module sets it. With `off`, PyroWave and the conversion of frames for NVIDIA run in the host itself, at normal priority. |
| `PUNKTFUNK_SCRIPTING` | path | Where the host finds the plugin runner, `punktfunk-scripting`. Set it when `punktfunk-host plugins add` works but the console says the runner isn't installed. The service's `PATH` can be shorter than your shell's. |

## Diagnostics

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_PERF` | `1` | Logs how long capture, encoding and sending take. |
| `RUST_LOG` | `info` · `debug` · `trace` | How much the host logs. Windows logs are in `%ProgramData%\punktfunk\logs\`. |
| `PUNKTFUNK_VIDEO_DROP` | `1`–`90` (percent) | Loses that share of video packets on purpose, to test error correction. Testing only. |
| `PUNKTFUNK_PACKET_LOG` | directory | Writes a binary file per session with the time every video packet was sent or received. The host and the native clients both read this variable. Testing only: the files grow by up to a few MB per second. |
| `PUNKTFUNK_ABR_RECORD` | `0` | Keeps no session records. By default the host writes one for every session: when each video frame left and arrived, its size, how coarsely it was coded if the encoder reports that, and every bitrate change. Records hold no address, name or title. They stay on the host and take at most 200 MB per device and 1 GB in all. [`abr-record`](/docs/host-cli#abr-record) prints one. |

The host also reads debugging variables that this page doesn't list. They change between releases.

## Client-side (native clients)

The Linux and Windows clients, the Decky plugin and the client's `punktfunk` command read these. The
host doesn't, except for `PUNKTFUNK_AUDIO_HIRES` and `PUNKTFUNK_CONFIG_DIR`, which it uses for its
own purposes. Set them in the environment that starts the client.

An on/off variable here is off at `0`, `false`, `off` or `no` (any case) and on at any other value.

| Variable | Values | What it does |
|---|---|---|
| `PUNKTFUNK_DECODER` | `native-vulkan` · `native-vaapi` · `native-v4l2` (Linux) · `native-d3d11va` (Windows) · `software` | Uses this decoder instead of trying them in order. The order is in the [Support matrix](/docs/support-matrix#client-decode). The older names `vulkan`, `vaapi` and `d3d11va` still work. |
| `PUNKTFUNK_VAAPI_DEVICE` | path, e.g. `/dev/dri/renderD129` | Linux: the graphics card VAAPI decodes on. Unset, the first one where VAAPI starts, beginning with the maker of the card that draws the picture. |
| `PUNKTFUNK_V4L2_DEVICE` | path, e.g. `/dev/video0` | Linux: the device V4L2 decodes on. Unset, the first `/dev/video*` that takes the codec. |
| `PUNKTFUNK_VK_ADAPTER` | name substring | The graphics card the client draws on, by a part of its name. Unset, the client prefers a dedicated card. |
| `PUNKTFUNK_PREFER_PYROWAVE` | `1` | Asks for [PyroWave](/docs/pyrowave) where you can't reach the client's own setting, such as when you start it from a script. |
| `PUNKTFUNK_PAD_SPEAKER_PATH` · `PUNKTFUNK_PAD_SPEAKER_VOLUME` | byte (default `0x20` / `0x64`) | Which DualSense output [controller audio](/docs/controller-audio) plays to, and how loud. Change them only if the controller's speaker stays silent. |
| `PUNKTFUNK_PAD_AUDIO_PROFILE` | `0` | Linux: don't switch a wired DualSense's sound card to **Pro Audio** while controller audio streams. Without that profile, the haptics play through the speaker. |
| `PUNKTFUNK_OSD_SCALE` | multiplier (default `1`) | Makes the overlay in the stream larger or smaller, on top of your display scaling. Its final scale stays between 0.5× and 4×. |
| `PUNKTFUNK_CONFIG_DIR` | path | Where this client keeps its key, saved hosts and settings. The default is `~/.config/punktfunk` (or `$XDG_CONFIG_HOME/punktfunk` where that is set), and `%APPDATA%\punktfunk` on Windows. The Flatpak uses `~/.var/app/io.unom.punktfunk/config/punktfunk`, and copies an older `~/.config/punktfunk` the first time it starts. Only the account that created the key can read it. In a new directory the client has a new key, so pair it with your hosts again. An empty value is ignored. |
| `PUNKTFUNK_AUDIO_HIRES` | `1` · `48000` · `96000` · `<rate>/<bits>` · `0` | Asks for lossless audio, whatever the client's audio format setting says. `1` is 96 kHz and 24-bit. A rate alone is 24-bit. `48000/16` takes the least data. `0` or an empty value uses Opus, and anything else is ignored. On the host, the same name turns **Lossless audio** on or off. |
| `PUNKTFUNK_NO_AEC` | `1` | Turns the microphone's echo cancellation off for this run. |
| `PUNKTFUNK_PRESENT_MODE` | `mailbox` · `fifo` · `immediate` · `fifo_relaxed` | The Vulkan present mode. With V-sync on, the default is `mailbox`, or `fifo` where the driver has no mailbox, such as AMD's on Windows. In fullscreen, `FIFO_LATEST_READY` comes first where the driver offers it. With V-sync off, `immediate` comes first, or `mailbox` on Windows with an NVIDIA card, where `immediate` turns HDR off. On Wayland `immediate` asks the compositor to show frames that tear. |
| `PUNKTFUNK_PRESENTER` | `arrival` | Shows each frame as soon as it is decoded, without frame pacing. For diagnosis. |
| `PUNKTFUNK_PRESENT_BACKEND` | `d3d11` · `vulkan` | Windows: how the client draws to the screen. Unset uses Vulkan where the GPU's Vulkan driver can show hardware-decoded video, and Direct3D 11 otherwise. Any other value is ignored. |
| `PUNKTFUNK_VRR_FIFO` | `1` | Follows a variable-refresh screen on a driver that is too old for the newer mode. It adds delay on a screen with a fixed refresh rate. The Detailed [stats overlay](/docs/stats) shows `vrr yes` when it works. |
| `PUNKTFUNK_VRR_PACE` | `0` | Shows each frame when it arrives. By default the client holds a frame for a moment so that frames are evenly spaced. On a screen with a fixed refresh rate, that can be up to one refresh. Try `0` if *Lowest latency* feels uneven or slow. |
| `PUNKTFUNK_PACE_TAIL` | `0` | Makes that hold shorter under *Smoothness*: it covers the usual unevenness, and no longer the frames that came very late. Try it if the client holds frames too long. It has an effect on a variable-refresh screen, or where the driver gives no on-screen time. On a screen with a fixed refresh rate, the client times frames to the refresh. |
| `PUNKTFUNK_PRESENT_WAIT2` | `1` | Times frames with the newer `VK_KHR_present_wait2` where the driver's on-screen times aren't in use. Linux turns it on together with them. Elsewhere it is an experiment: with AMD's Windows driver the stream falls below the screen's refresh rate. |
| `PUNKTFUNK_PRESENT_TIMING` | `0` or `1` | Reads from the driver when each frame reached the screen (`VK_EXT_present_timing`), instead of measuring it in the client. On by default on Linux, where Mesa and NVIDIA offer it. `0` turns it off, `1` tries it elsewhere. The client's log says `glass=timing` when it is in use. |
| `PUNKTFUNK_SURFACE_FEEDBACK` | `0` | Linux: stops asking the compositor when each frame reached the screen (`wp_presentation`), and stops telling it that the window shows a game. By default the client asks. The words `scanout` and `composited` in the statistics come from that answer, and a Mesa without `VK_EXT_present_timing` needs it to time frames. |
| `PUNKTFUNK_SDR_8BIT` | `1` | Uses an 8-bit window for SDR instead of a 10-bit one, for compositors that can put only 8-bit windows directly on the screen. |
| `PUNKTFUNK_FULLSCREEN_EXCLUSIVE` | `1` | Windows: uses exclusive fullscreen (`VK_EXT_full_screen_exclusive`), so that a variable-refresh screen follows the stream. An experiment: the screen flickers when you switch windows. |
| `PUNKTFUNK_PRESENT_DEBUG` | `1` | Windows: logs every second how decoded D3D11VA frames reach the renderer. The renderer's own summary line is always in the log. |
| `PUNKTFUNK_THREAD_BOOST` | `0` | Leaves the threads that receive, decode and show video at normal priority instead of raising it. Try it if the graphics driver misbehaves. |
| `PUNKTFUNK_VAAPI_EXPLICIT_SYNC` | `0` | Linux: waits until VAAPI has finished a frame before drawing it. Try it if a driver shows frames that aren't finished. It adds the time of one decode to each frame. |
| `PUNKTFUNK_DIRECT_PRESENT` | `0` | Draws every frame into an intermediate image and copies it to the window, instead of drawing directly into the window. For comparison only: the direct way is much faster on an integrated graphics card at 4K. |
| `PUNKTFUNK_NATIVE_SCANOUT` | `1` · `flip` | Linux desktops with Wayland: gives decoded pictures directly to the compositor instead of drawing them with Vulkan, so the compositor can put them on the screen without a copy. Off by default. The client goes back to Vulkan where that doesn't work: after two seconds if the compositor still draws the picture itself, as KWin does, after one second without an answer, and where the compositor refuses the pictures, as GNOME does on NVIDIA. Vulkan also draws while the stats overlay is on, and pictures with black bars. HDR pictures take the direct way only after SDR ones did. `flip` switches between the two ways every three seconds, for testing. |
| `PUNKTFUNK_VKDECODE_ARRANGEMENT` | `distinct` · `sampler` | Vulkan Video. `distinct` uses separate images for reference and output. Try it with a driver that crashes at the first frame. `sampler` reads each picture through a Y'CbCr sampler instead of one view per plane. A graphics card without those views does that on its own. |
| `PUNKTFUNK_ABR_PROBE_KBPS` | kbps | [Previous Automatic](#bitrate): the highest rate the client tries when it measures the connection at the start. |
| `PUNKTFUNK_ABR_PROBE` | `0` | Previous Automatic: doesn't measure the connection at the start. The bitrate then begins at the starting rate and climbs. |
| `PUNKTFUNK_ABR_MAX_MBPS` | Mbps | Previous Automatic: the highest bitrate it may choose, for a client whose decoder can't keep up with a fast connection. |

## Bitrate

The client chooses between **Automatic**, the default, and a fixed bitrate. The host has no setting for
the rate. In a Punktfunk app, video, error correction and audio together stay within the bitrate. The
app's speed test can suggest a fixed one. With Moonlight, set the bitrate in Moonlight.

There are two versions of **Automatic**, and a stream uses one of them:

| | New Automatic | Previous Automatic |
|---|---|---|
| **When** | The app and the host both have it, and **New Automatic bitrate** is on | The app or the host is older, or the setting is off |
| **Who decides** | The host, from what the app reports about every frame | The app, which asks the host for each bitrate |
| **Starts at** | What a few packets sent before the first picture show about the connection. 20 Mbit/s if they show nothing | 20 Mbit/s, or what a measurement before the first picture found |
| **Follows** | The network, the host's encoder and the device's decoder | The same |
| **Never below** | About 2 Mbit/s at 60 Hz, more at higher refresh rates. With [PyroWave](/docs/pyrowave#fitting-the-link), 0.5 bits per pixel | 2 Mbit/s. With PyroWave, 0.5 bits per pixel |

The [advanced statistics](/docs/stats-advanced#what-sets-the-bitrate) show what sets the bitrate. With
the new Automatic they also say when the network, the encoder or the decoder can't hold a fixed bitrate.

Depending on the graphics card and the stream, the new Automatic stops spending bits on a picture once
more of them would no longer show. A fixed bitrate spends everything.

## Multiple devices at once

A host streams to four devices at once. A fifth waits until one of those streams ends. The limit
can't be changed. The setting [A second device
connects](/docs/virtual-displays#a-second-device-connects) decides whether a second device gets a
screen of its own.

## Settings documented elsewhere

- **Displays**: what happens after a device disconnects, what your monitors do while you stream, and
  scaling. See [Monitors and virtual displays](/docs/virtual-displays).
- **Which graphics card**, on a computer with more than one: **Host** → **Video** → **GPUs**.
  **Automatic** picks the best one, and a change applies to the next stream. See
  [Two graphics cards](/docs/requirements#two-graphics-cards).
- **Hooks and webhooks** in `hooks.json`: [Events & hooks](/docs/automation).
- **Stream settings for one game** in `library-overrides.json`:
  [Stream settings for a game](/docs/game-library#stream-settings-for-a-game).
- **Ports for browser streaming**: [Browser client](/docs/browser-client).
- **Drivers and firmware** the encoders need: [Requirements](/docs/requirements).
- **The app's own settings**, such as resolution, bitrate, codec and HDR:
  [Client settings](/docs/client-settings).
