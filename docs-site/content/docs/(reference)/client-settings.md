---
title: Client settings
description: Every setting a Punktfunk client stores — what it does, what it defaults to, and which of them the host can overrule.
---

Every setting a Punktfunk app keeps, with its default and the apps that offer it. The host's own
settings are on [Configuration](/docs/configuration).

## Where the settings live

The apps group settings under **Settings** as **General**, **Display**, **Input**, **Audio** and
**Controllers**. Apple TV has no **Input** and gives **Quick actions** its own category. The
controller interface (the console) has its own **Settings**, with the same five plus **Presets**
and **About**. On a Steam Deck in Gaming Mode, the console is the only settings screen: open it
with **Open Punktfunk** in the [Decky panel](/docs/steam-deck).

Linux stores settings in `~/.config/punktfunk/client-gtk-settings.json`, which the console shares.
Windows stores them in `%APPDATA%\punktfunk\client-windows-settings.json`. A change applies from
the next session.

The labels below are the Linux app's. **All** means Linux, Windows, Mac, iPhone, iPad, Apple TV,
Apple Vision Pro and Android; **Apple** means every Apple device. Most settings can differ per
[preset](/docs/presets-and-links); the exceptions are
[listed below](#settings-that-are-facts-about-your-device).

## Advanced settings

Rows most players never change are hidden until **Show advanced**, on **General**, is on. A hidden
setting still applies: a category with one changed says **1 advanced setting changed**, and
choosing that shows them. While you edit a [preset](/docs/presets-and-links), a row the preset
overrides shows either way.

The advanced rows are **Interface size**, **Advanced statistics**, **Statistics position**,
**Statistics size**, **Exit hint**, **Reduce interface resolution**, **Smoothness buffer**, **Render scale**,
**Full chroma (4:4:4)**, **10-bit SDR**, **V-Sync**, **Follow variable refresh**, **Host
compositor**, **Video decoder**, **GPU**, **Low-latency mode**, **Keep screen awake**, **Audio
quality**, **Play audio on**, **Echo cancellation**, **Forward controllers**, **Guide button**,
**Controller haptics**, **Controller speaker**, **Steam Controller 2 passthrough** and
**DualSense over USB**.

## Screen

Each paired host has a **Screen** section. It picks how this device uses the host's screens, from
the next session on. Where you find it depends on the app:

| App | Where |
|---|---|
| Mac, iPhone, iPad, Apple TV, Apple Vision Pro, Windows | The host card's menu, and the host's page |
| Linux, Android | The host's page: **Host details…** in the host card's menu |
| Console | **Host details…** in the host card's menu, then the **Screen** tab |
| Steam Deck panel | The **▾** beside the host ([Steam Deck](/docs/steam-deck#use-it)) |
| Browser | The host card's **⋯** menu |

| Pick | The host's monitors | Where apps open |
|---|---|---|
| **Only screen** | Turn off while you stream | On this device, the only screen |
| **Main screen** | Stay on | On this device |
| **Second screen** | Stay on | On the monitors, as before: this device is one more screen beside them |
| A monitor, under **Show a monitor** | Stay as they are | As before: you see and drive what that monitor shows |

Each of the three roles gives this device a screen of its own, which the host makes at this
device's resolution. Monitors are listed by name and current mode; a greyed one is streamed by
another device or switched off. The host offers no **Main screen** on Sway, scroll, Hyprland,
niri, Umbriel and mango, because they have no main screen. When
another device is already streaming, the first device decides what the monitors do
([Two devices at once](/docs/virtual-displays#two-devices-at-once)). When the host's settings file
fixes the screen for every device, the section says so and offers no choice. A host in gamescope
Game Mode, a [seat](/docs/profiles#what-a-seat-can-do), a host with no monitors and an older host
offer **Own screen** in place of the three roles.

The host keeps the pick for this device. The web console shows it, and can change it, in the
device's [display settings](/docs/virtual-displays#per-device-settings). Picking needs **Choose
its screen** in this device's [access](/docs/access-levels#individual-grants). Without it, the
section shows what the host chose and says **Only the host's owner can change the screen for this
device.**

### Host screen in a preset

A [preset](/docs/presets-and-links) can pick the screen for its own connects. **Host screen**, under
**Display**, shows only while you edit a preset:

| Pick | A connect with the preset |
|---|---|
| **As on the host card** | Takes the card's pick. The default. |
| **Only screen**, **Main screen**, **Second screen** | Asks the host for that role |
| A monitor, such as **LG TV · HDMI-A-1 — Tower** | Asks for the monitor with that connector, on any host. The hosts that listed it are named after the dash. |

The preset's pick applies to that connect only and never changes the card: a plain click on the
host still streams as the card says. A game bound to a preset launches with that preset's screen.
On a host with no main screen, **Main screen** gives **Second screen**. A host that offers no roles
gives the card's pick, and a monitor the host can't stream gives this device a screen of its own.
While the card's preset picks the screen, the host's **Screen** section shows that pick, greyed,
with **Set by the preset Couch**.

A [new preset](/docs/presets-and-links#creating-and-editing-one) can start as **Empty** or, on every
app but Apple TV, as **Second screen**. **Second screen** makes a preset whose only
setting is **Host screen**, set to **Second screen**. Pin it to a host as a card, and a tablet
beside the PC joins as one more screen.

When the host doesn't give what was asked, the stream says why once, as it starts:

| The stream says | Because |
|---|---|
| **Couldn't use Second screen — only the host's owner can change the screen for this device** | This device lacks **Choose its screen**. It gets what the host chose. |
| **The host's monitors weren't changed because another device was already streaming.** | The [first session decides](/docs/virtual-displays#two-devices-at-once) what the monitors do. The rest of the pick applies. |
| **Couldn't use HDMI-A-1 — that monitor can't be streamed right now** | The monitor is off, streamed by another device, or not on this host. This device gets a screen of its own. |
| **Couldn't use Second screen — the desktop you're streaming has no monitors** | The session plays on a [seat](/docs/profiles#what-a-seat-can-do) or a desktop with no monitors. |

## Reset all settings

**Reset all settings…**, the last row of **General**, asks first, then puts every setting back to
how a fresh install has it. Paired hosts, presets and the default host stay. The row shows only in
the default settings: while you edit a preset, each row resets on its own. In the console the row
is on Linux, Windows and the Steam Deck.

## Video

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Resolution** | Native display | The host builds a display at exactly this size. **Native display** is the screen the window is on; on Android it stays within the largest size the device's hardware video decoder takes. **Aspect ratio** picks which sizes are listed; **Custom…** takes a typed width and height. | All. Apple TV: **Stream mode** (Native, or 720p, 1080p or 4K at 60 Hz) and **Custom size**. Android adds **Native display (safe area)**. |
| **Match window** | Off | The stream follows the window's size; each resize renegotiates. Fullscreen uses the screen's own mode. On a foldable iPhone that covers a fold, an unfold, a rotation and the upright half of a half-open one ([foldable iPhone](/docs/input#foldable-iphone)). | Linux, Windows, Mac, iPhone, iPad, Apple Vision Pro, console |
| **Refresh rate** | Native | The stream's frame rate. | All. Apple TV sets it with **Stream mode**. |
| **Bitrate** | Automatic | The whole budget on the wire: video, error correction and audio. **Automatic** starts at 20 Mbps, adapts to the link and never drops below 2 Mbps. A fixed rate holds for the session. With PyroWave it offers **Automatic** or **Fixed**, and **PyroWave quality** sets the rate. | All. Linux and Windows: type any rate. Android, Apple TV and the console: **Automatic** or a rate from a list. Mac, iPhone, iPad and Apple Vision Pro: **Automatic bitrate** and a slider, or the switch alone with PyroWave. |
| **Render scale** | Native (1×) | The host renders at your resolution times this, 0.5× to 4×: pick a stop, or type any percent from 50 to 400. Above 1× is supersampling: the host renders the larger picture and scales it down to your resolution before sending it, so it is sharper and costs the host's GPU, not bandwidth. An older host, or one whose encoder can't scale, sends the larger picture and your device scales it, which costs bandwidth and decoding too. Coloured text stays sharpest with **Full chroma (4:4:4)**. Below 1× is lighter on the host, and your device enlarges the picture. | All |
| **Picture fit** | Fit | When the stream's shape differs from the screen: **Fit** adds black bars, **Crop to fill** cuts the edges, **Stretch to fill** distorts. | All. On Android 9, **Crop to fill** squeezes instead. |
| **Dual screen** | On | A dual-screen handheld's lower panel, or a foldable half open, shows the companion panel, or the picture with the **Screens** quick action ([dual-screen handhelds](/docs/input#dual-screen-handhelds)). Off keeps the stream on this screen and leaves the other to the system: for a phone on a TV. A preset can carry it. | Android |
| **Screens** | This monitor | **All monitors** opens a fullscreen window on each of this computer's monitors, one host screen each, laid out as your monitors sit. A monitor plugged in mid-stream joins; close a window to give its monitor back. Needs a host that builds its own displays. In Game Mode (gamescope) only this monitor streams; the others join when the host switches to its desktop. A preset can carry it. | Linux, Windows, Mac |
| **Video codec** | Automatic | Your pick when the host can encode it, otherwise HEVC, then AV1, then H.264. [PyroWave](/docs/pyrowave) is never picked automatically. | All. Apple and Android hide AV1 and PyroWave when the device can't decode them; a row still set to one says HEVC is used instead. |
| **PyroWave quality** | 1.6 bits per pixel | Sets the rate while the codec is PyroWave. The slider reads as the rate it needs at your stream's size and refresh, such as `3840×2160 at 120 Hz: 1.6 Gbit/s`; higher is sharper. A warning says when this device is on Wi-Fi or its port can't carry that rate. With **Bitrate** on **Automatic**, a weak network lowers it; on **Fixed** the stream holds it. See [Bits per pixel](/docs/pyrowave#bits-per-pixel). | All. Apple TV picks from a list of rates. |
| **10-bit HDR** | On | Off never sends HDR. On sends 10-bit HDR when the host has HDR content and can encode it. See [HDR](/docs/hdr). | All. Android greys it on a screen without HDR10. |
| **Full chroma (4:4:4)** | Off | Sharper text and thin lines, at more bandwidth. Needs HEVC or PyroWave and a host that can encode it. | All but Android |
| **10-bit SDR** | Off | Smoother gradients without HDR, when the host has a 10-bit desktop or allows widening (see [10-bit SDR](/docs/hdr#10-bit-sdr)) and its encoder supports it. HDR takes over when it engages. | All |
| **Prioritize** | Lowest latency | **Lowest latency** shows each frame at the next refresh it can make, with no buffer. **Smoothness** holds a small buffer that evens out network hiccups, at that much delay. | All |
| **Smoothness buffer** | Automatic (2 frames) | Frames held under **Smoothness**, 1 to 3. Each adds about one screen refresh of delay. | All |
| **V-Sync** | On (Mac: off) | Off shows each frame as soon as it's ready, with tearing. A driver without a tearing mode stays tear-free. | Linux, Windows, Mac |
| **Follow variable refresh** | On | Prefers the driver's variable-refresh present mode where it offers one. Whether a VRR, FreeSync or G-Sync screen then follows the stream is the compositor's call: Linux desktops want the window fullscreen and focused. | Linux, Windows, Mac |
| **Host compositor** | Automatic | Which backend a Linux host uses for the virtual display. A host without it picks its own. | All |
| **Video decoder**, **GPU** | Automatic | The decoder and graphics card this device uses. Change them only to debug; `PUNKTFUNK_DECODER` [overrides](/docs/configuration#client-side-native-clients) the decoder. | Linux, Windows. **GPU**: Windows, and Linux with more than one GPU. |
| **Low-latency mode** | On | Asks the decoder and system for their low-latency paths. Turn it off if a device misbehaves. | Android |
| **Keep screen awake** | On | When off, a stream keeps the screen awake only while you play: five minutes after your last key, touch or controller input, this device's own screen saver or sleep takes over. | All |
| **Screen curve** | Flat | Flat, or bent like a curved monitor: the radius in millimetres, 800R the tightest. | Apple Vision Pro |

**Test network speed…**, on a host's page, measures the link: what it carries, then loss and
jitter at half that rate. It suggests a bitrate and names what holds the link back, such as a host
port faster than this device's, an adapter that drops the start of each burst, a small receive
buffer, a link fault, a queue or Wi-Fi. In the console, it's under **Host details…** →
**Connection**, where Linux and Windows call it **Check network…**. There is nothing to switch on:
the host paces every frame at the link rate this device measures. With PyroWave, **PyroWave
quality** sets the rate instead of **Bitrate**.

## Audio

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Audio channels** | Stereo | Stereo, 5.1 or 7.1. A Linux host sends real surround, a Windows host converts its current output, and a Mac host sends stereo in the front two channels. | All |
| **Audio quality** | Standard (Opus) | **Lossless** sends uncompressed PCM at 44.1 to 176.4 kHz, 2.1 Mbps and up, outside the video budget. The host can refuse it: see [Configuration](/docs/configuration#audio--microphone). | All. 7.1 goes up to 96 kHz. Surround above 48 kHz needs a host and client newer than 0.47. |
| **Play audio on** | This device | **This device**: the host goes quiet while you stream. **This device and the host**: its own speakers keep playing too. **The host**: only the host's speakers play, and this device stays muted. With several clients, one asking is enough to keep the host playing. A game on its own gamescope screen plays on the host only when its own device asks. | All |
| **Stream microphone** | Off | Sends this device's microphone to the host. A shortcut [mutes it](/docs/shortcuts#muting-your-microphone). | All but Apple TV |
| **Echo cancellation** | On | Keeps the host's audio, playing from your speakers, out of the microphone. Turn it off if your microphone does its own processing. See [Why do I hear myself](/docs/echo). | All but Apple TV |
| **Spatial audio** | On | When on, the sound comes from the window. When off, you hear the game's own mix as it is. | Apple Vision Pro |
| **Speaker**, **Microphone** | System default | Which output plays the stream and which input feeds the microphone. | Linux, Windows, Mac (plus **Microphone channel**) |

## Input

Touch and mouse modes are explained on [Mouse, touch and pen](/docs/input), the in-stream keys on
[Shortcuts and quick actions](/docs/shortcuts).

### Controllers

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Forward controllers** | On | When off, this device's controllers aren't sent. Use it when a pad reaches the host another way, such as [USB passthrough](/docs/plugin-setup#recipe-full-controller-passthrough-virtualhere). On Linux and Windows, off also disables the [controller exit chord](/docs/shortcuts#leaving-with-a-controller). | All |
| **Controller type** | Automatic | The virtual pad the host creates; Automatic matches each controller. An Xbox pad has no gyro: for motion, pick DualSense, DualShock 4 or Steam Deck. See [Controller types](/docs/controller-types). | All. **Steam Controller 2**: Linux, Windows, console. |
| **Controller rumble** | On | When off, controllers never vibrate, in a stream or in the menus. A DualSense's haptics follow **Controller haptics**, except on a Mac, where they follow this one. A Steam Controller 2 in passthrough follows Steam on the host. | Linux, Windows, Android, Apple |
| **Guide button** | Automatic | Where the guide and quick-access buttons go: **Send to host** or **This device**. Automatic keeps them on the device only in Steam Deck Gaming Mode. See [the guide button](/docs/shortcuts#the-guide-button-xbox--ps--steam-and-quick-access). | All |
| **Controller haptics** | On | Plays a DualSense's voice-coil haptics, over USB or Bluetooth. The menus play their cues on them too. See [Controller audio](/docs/controller-audio). | Linux, Windows, Android |
| **Controller speaker** | On (Android: off) | Plays the game's pad audio on a DualSense's speaker. The menus tick on it too. | Linux, Windows, Android |
| **Speaker volume** | 100 % | How loud one controller's speaker plays, set on that controller's card under **Controllers**. 100 % is what the game sends. | Console on Linux, Windows, Android |
| **Steam Controller 2 passthrough** | Off | Passes a Steam Controller 2 or a 2015 Steam Controller to a Linux or Windows host as itself, so its trackpads, gyro and haptics work as they do locally. Mac: USB, a dongle or Bluetooth. iPhone, iPad, Apple TV: Bluetooth. Android and the desktop clients always pass one through. | Apple |
| **DualSense over USB** | On | Drives a USB DualSense or DualShock 4 directly, for adaptive triggers, lightbar and gyro. | Android |
| **Rumble on this device**, **Gyro from this device** | Off | The phone's own motor and gyro stand in for a clip-on pad's. Each shows only on a device that has the motor or the gyro. | Android phones and tablets, iPhone. **Gyro from this device** also on iPad. |

### Keyboard, mouse and touch

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Touch input** | Trackpad | **Trackpad**, **Direct pointer**, **Touch passthrough** or **Off**. | Linux, Windows, iPhone, iPad, Apple Vision Pro, Android |
| **Mouse input** | **Capture (games)** (Android: **Desktop (absolute)**) | **Capture (games)** locks the pointer for games. **Desktop (absolute)** lets the pointer move freely in and out of the stream. | Linux, Windows, Mac, Android |
| **Capture pointer for games** | On | Locks a hardware mouse for mouse-look in fullscreen. | iPad |
| **Capture system shortcuts** | On | While input is captured, Alt+Tab and the Windows key (⌘ shortcuts on a Mac) go to the host. The release shortcut (**Ctrl+Alt+Shift+Q** by default) or ⌘⎋ still releases capture. On Linux it needs KDE Plasma, GNOME or a wlroots compositor. | Linux, Windows, Mac |
| **Modifier keys** | Mac (⌥ Alt · ⌘ Super) | **Windows (⌘ Alt · ⌥ Super)** makes the key beside the space bar send Alt, like a PC keyboard. **Mac shortcuts (⌘ Ctrl · ⌃ Super)** makes ⌘ send Control, so copy and paste stay on ⌘. | Mac, iPhone, iPad, Apple Vision Pro |
| **Invert scroll direction** | Off | Reverses the scrolling sent to the host. | All but Apple TV |

### Quick actions

**Quick actions** edits the in-stream [quick-action dial](/docs/shortcuts#the-quick-action-dial) on the
dial itself: click or tap a button to change it, drag one onto another to swap them, and add key
combinations. It's on every app and in the console. On Android, **Back opens quick actions** (on)
sets what Back does mid-stream.

**Virtual controller** (iPhone, iPad, Apple Vision Pro, Android) is under Quick actions:

| Setting | Default | What it does |
|---|---|---|
| **Layout** | Full | **Full**, **Sticks and shoulders** or **D-pad and face buttons** |
| **Opacity** | 45 % | 15–100 % |
| **Scale** | 100 % | 60–160 % |
| **Edit layout** | — | Move, resize (50–200 %) or hide each control. Wide and upright screens keep separate layouts. |

### Shortcuts

**Shortcuts** binds a controller chord, a held button or a key to any quick action, and lists this
device's touch and remote controls. See [Changing a shortcut](/docs/shortcuts#changing-a-shortcut).

## Behavior

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Start in** | Host list | **Library** opens the default host's games; **Stream** connects to its desktop. With several paired hosts, choose one with **Default host** on its host page (console: **Host details…** → **Connection**) or with `punktfunk default-host`. | All |
| **Auto-wake on connect** | On | Wakes a sleeping saved host with [Wake-on-LAN](/docs/wake-on-lan) and waits. Turn it off for hosts over a VPN. | All |
| **Start streams fullscreen** | On | F11 or Alt+Enter leaves fullscreen. On Linux and a Mac, **Always** also keeps the app fullscreen. | Linux, Windows, Mac (Linux and Mac: **Fullscreen**: **Off**, **While streaming**, **Always**) |
| **Stream in background** | Off | Audio and the connection stay live while you switch apps, for 10 minutes unless you pick another limit. When the stream ended while you were away, it [connects again](/docs/when-a-game-ends#switch-apps-on-a-phone-or-tablet) when you come back within 30 minutes. | iPhone, iPad, Apple TV, Apple Vision Pro, Android phones and tablets |

## Interface

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Controller interface** | On | Switches to the console when a controller is in use. | Linux, Windows (x64), Android (not Android TV, which always uses it), Apple |
| **Show it** | With a controller | **Always** keeps the console without a pad, for a docked phone or tablet. | Linux, Windows (x64), Android, Apple |
| **Background** | Violet | The console's backdrop colour: 20 dark fields, then 16 pale ones. **Eclipse** is true black for OLED screens. | Console. Apple TV: under **Controllers**, while **Controller interface** is on. |
| **Reduce motion** | Off | Stops the console's moving backdrop. Apple follows the system setting instead, and so do Windows and Linux desktops that report one (GNOME, KDE); the row then hides. | Console on Linux, Windows, Android |
| **Reduce interface resolution** | On for Android TV, off on phones | Draws the console at 1080p and lets the screen scale it up, for slow 4K TV boxes. The stream isn't affected. | Android console |
| **Library view** | Grid (Apple: Shelf) | How a host's library opens. | Console, Apple |
| **Library sections** | All shown | Which sections a host's library shows, and in what order. | Console |
| **Host order** | Date added | The host row's order: **Date added**, **Name** or **Last connected**. | Console |
| **Group hosts by** | None | Splits the host row into bands by **Preset** or by **Status**, online before offline. | Console |
| **Follow system theme** | On | The app and console follow `omarchy-theme-set`. **Hosts in the Omarchy menu** adds your hosts to the Omarchy menu. See [Omarchy](/docs/omarchy#this-box-as-a-client). | Linux on Omarchy, console |

## Overlay

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Statistics overlay** | Normal | **Off**, **Compact**, **Normal** or **Detailed**: the level a stream starts at. Change it live in-stream; see [Stats](/docs/stats). | All |
| **Advanced statistics** | Off | Off shows the figures Moonlight's overlay also shows. On shows Punktfunk's capture-to-screen timings. | All |
| **Statistics position** | Top left (Apple: top right) | The overlay's corner. | All |
| **Statistics size** | 100 % | 75 % to 200 %, on top of your display's scaling. The overlay only. | All |
| **Interface size** | Automatic | 75 % to 200 % of the size your system picks, for the menus and the overlay together. Automatic follows the display scale, and Steam's own scaling in Game Mode. | Linux, Windows, LG TV, PS5 |
| **Exit hint** | On | When a stream starts, briefly shows how to leave it. | All |

## Settings that are facts about your device

These describe the device you hold, so a preset can't change them and they don't show while you edit
one: **Video decoder**, **GPU**, **Keep screen awake**, the Vision Pro's **Screen curve**, **Spatial
audio**, the **Speaker** and **Microphone** devices, **Capture pointer for games**, **Controller
rumble**, **Controller haptics**, **Controller speaker**, **Steam Controller 2 passthrough**,
**DualSense over USB**, **Rumble on this device**, **Gyro from this device**,
**Auto-wake on connect**, **Start in**, **Stream in background**, **Show advanced**, the
[Overlay](#overlay) rows except **Statistics overlay** and **Statistics size**, and the [Interface](#interface) rows.

**Share clipboard** isn't in Settings: it's per host, on the host's page. See
[Shared clipboard](/docs/clipboard).

## When the client and the host disagree

The host answers each request before your decoder and speakers are set up, so you always get what
it really sends.

| You ask for | The host |
|---|---|
| A resolution and refresh rate | Builds a display at exactly that mode. A host [streaming a real monitor](/docs/stream-a-monitor) keeps that monitor's mode and your device scales. A size the encoder can't take fails the connect. |
| A bitrate | Clamps it to 500 kbps – 8 Gbps. PyroWave reads only zero (**Automatic**) or not (**Fixed**, at your quality). |
| A PyroWave quality | Holds it between 0.5 and 2 bits per pixel, under its **PyroWave bitrate cap**. A host that doesn't read it uses its own **PyroWave quality**. |
| A codec | Uses it if it can encode it, otherwise HEVC, AV1, H.264 in that order. |
| 10-bit HDR | Sends it only for HDR content on an encoder that can; otherwise 8-bit SDR. |
| 4:4:4 | Sends it only when every requirement is met; otherwise 4:2:0. |
| A channel count | Rounds it to 2, 6 or 8. |
| A gamepad type | Uses it; a type it can't create becomes an Xbox 360 pad. |
| A compositor | Treats it as a hint and picks its own when that one isn't there. |
