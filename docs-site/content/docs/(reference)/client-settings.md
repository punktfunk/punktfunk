---
title: Client settings
description: Every setting in the Punktfunk apps, with what it changes for you, its default and the apps that have it.
---

Look up a setting of the Punktfunk apps to see what it changes for you, what it starts as and which
apps have it. The host has settings of its own: see [Configuration](/docs/configuration).

## Where the settings live

Open **Settings** in the app. The categories are **General**, **Display**, **Input**, **Audio** and
**Controllers**. Apple TV has no **Input**, and shows **Quick actions** as a category of its own.

The **controller interface** is the app's full-screen interface for a TV and a controller. It has its
own **Settings**, with the same categories plus **Presets** and **About**. On a Steam Deck in Game
Mode, this is where you change settings: open it with **Open Punktfunk** in the
[Decky panel](/docs/steam-deck).

A change takes effect when the next stream starts. Most settings can also differ per
[preset](/docs/presets-and-links). The ones that can't are
[listed below](#settings-that-are-facts-about-your-device).

The tables use the labels of the Linux app. In the **Where** column:

- **All** means Linux, Windows, Mac, iPhone, iPad, Apple TV, Apple Vision Pro and Android.
- **Apple** means every Apple device.
- LG TV, PS5, Switch, Samsung TV and the browser have
  [a table of their own](#on-a-tv-a-console-or-in-the-browser).

To copy the settings or look at them by hand, find the file here. The app and its controller
interface share it.

| App | File |
|---|---|
| Linux | `~/.config/punktfunk/client-gtk-settings.json` |
| Linux, Flatpak | `~/.var/app/io.unom.punktfunk/config/punktfunk/client-gtk-settings.json` |
| Windows | `%APPDATA%\punktfunk\client-windows-settings.json` |

### Language

The apps are in English, German, Spanish, French, Italian and Brazilian Portuguese. They follow the
language of your device and have no language setting. A device set to another language shows English,
and one set to European Portuguese shows Brazilian Portuguese.

On Android 13 and newer, you can pick a language for Punktfunk alone in Android's settings for the
app. The host's web console has [a language switch of its own](/docs/web-console).

## Advanced settings

Settings that most players never change stay hidden until you turn on **Show advanced** under
**General**. A hidden setting still applies. When you have changed one, its category shows **1
advanced setting changed**; choose that to see it. While you edit a
[preset](/docs/presets-and-links), a setting that the preset changes always shows.

| Category | Advanced settings |
|---|---|
| **General** | **Interface size**, **Advanced statistics**, **Statistics position**, **Statistics size**, **Exit hint**, **Reduce interface resolution** |
| **Display** | **Smoothness buffer**, **Render scale**, **Upscaling**, **Full chroma (4:4:4)**, **10-bit SDR**, **V-Sync**, **Follow variable refresh**, **Host compositor**, **Video decoder**, **GPU**, **Low-latency mode**, **Keep screen awake**, **Game picture mode** |
| **Input** | **Raw mouse input** |
| **Audio** | **Audio quality**, **Play audio on**, **Echo cancellation**, **Low-latency audio**, **Audio processing** |
| **Controllers** | **Forward controllers**, **Guide button**, **Controller haptics**, **Controller speaker**, **Controller microphone**, **DualSense over USB** |

## Screen

**Screen** decides whether the host's monitors stay on while you stream, and whether this device gets
a screen of its own or shows one of the monitors. You set it once per host, and it applies from the
next stream on. Where to find it depends on the app:

| App | Where |
|---|---|
| Mac, iPhone, iPad, Apple TV, Apple Vision Pro, Windows | The host card's menu, and the host's page |
| Linux, Android | The host's page: **Host details…** in the host card's menu |
| Controller interface | **Host details…** in the host's options, then **Stream** |
| Steam Deck panel | The **▾** beside the host ([Steam Deck](/docs/steam-deck#use-it)) |
| Browser | The host card's **⋯** menu |

| Pick | The host's monitors | Where apps open |
|---|---|---|
| **Only screen** | Turn off while you stream | On this device, the only screen |
| **Main screen** | Stay on | On this device |
| **Second screen** | Stay on | On the monitors, as before: this device is one more screen beside them |
| A monitor, under **Show a monitor** | Stay as they are | As before: you see and control what that monitor shows |

With the first three picks, the host creates a screen for this device at this device's resolution.
Monitors are listed by name and current mode. A gray one is switched off, or another device is
already streaming it.

- **Another device is already streaming.** The first device decides what the monitors do
  ([Two devices at once](/docs/virtual-displays#two-devices-at-once)).
- **Main screen is missing.** Sway, scroll, Hyprland, niri, Umbriel, mango and Aqueous have no main
  screen.
- **You see Own screen instead of the first three.** The host is in Steam's Game Mode, has no
  monitors or is an older version, or you stream from a [seat](/docs/profiles#what-a-seat-can-do).
- **There is nothing to choose.** The host's settings file sets the screen for every device, and the
  section says so.
- **It says Only the host's owner can change the screen for this device.** This device lacks **Choose
  its screen** in its [access](/docs/access-levels#individual-grants). The section shows what the host
  chose.

The host remembers the pick. The host's owner can see and change it in the web console, in the
device's [display settings](/docs/virtual-displays#per-device-settings).

### Host screen in a preset

A [preset](/docs/presets-and-links) can choose the screen for the streams it starts. **Host screen**,
under **Display**, shows only while you edit a preset:

| Pick | What a stream with this preset gets |
|---|---|
| **As on the host card** | The screen you picked for the host. The default. |
| **Only screen**, **Main screen**, **Second screen** | That screen, on any host |
| A monitor, such as **LG TV · HDMI-A-1 — Tower** | The monitor on that connector, on any host. After the dash are the hosts that have it. |

- The preset decides only for the streams that use it. A plain click on the host still streams as its
  **Screen** section says.
- A game that has the preset launches on the preset's screen.
- While a host card uses the preset, the host's **Screen** section is gray and says, for example,
  **Set by the preset Couch**.
- On a host with no main screen, **Main screen** gives you **Second screen**.
- On a host that shows only **Own screen**, the pick from the host's **Screen** section applies.

To make a tablet beside your PC one more screen, create a
[new preset](/docs/presets-and-links#creating-and-editing-one) that starts as **Second screen**
instead of **Empty**, then [pin it to the host as a card](/docs/presets-and-links#using-a-preset).
Apple TV has no such choice.

When the host can't give the preset what it asks for, the stream says why as it starts:

| The stream says | What happened |
|---|---|
| **Couldn't use Second screen — only the host's owner can change the screen for this device** | This device lacks **Choose its screen** in its access. It gets the screen the host chose. |
| **The host's monitors weren't changed because another device was already streaming.** | The [first device decides](/docs/virtual-displays#two-devices-at-once) what the monitors do. The rest of the pick applies. |
| **Couldn't use HDMI-A-1 — that monitor can't be streamed right now** | The monitor is off, streamed by another device, or not on this host. This device gets a screen of its own. |
| **Couldn't use Second screen — the desktop you're streaming has no monitors** | You stream from a [seat](/docs/profiles#what-a-seat-can-do) or a desktop with no monitors. |

## Reset all settings

**Reset all settings…** is the last row of **General**. It asks first, then puts every setting back
to its default. Paired hosts, presets and the default host stay.

The row isn't there while you edit a preset, because each setting of a preset resets on its own. In
the controller interface, only Linux, Windows and the Steam Deck have it.

## Video

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Resolution** | Native display | How large, and so how sharp, the picture is. The host creates a screen of exactly this size. **Native display** is the size of the screen the app's window is on. **Aspect ratio** picks which sizes are listed, and **Custom…** takes any width and height. | All. Apple TV: **Stream mode** (Native, or 720p, 1080p or 4K at 60 Hz) and **Custom size**. Android adds **Native display (safe area)**, which keeps the picture clear of the camera cutout. **Native display** there is never larger than the device can decode. |
| **Match window** | Off | The stream takes the size of the app's window and follows when you resize it. On Mac, iPhone, iPad and Apple Vision Pro, turn it off to pick a **Resolution**. Each resize interrupts the picture for a moment. In fullscreen it uses the screen's own size. In Game Mode and in a [dedicated game session](/docs/virtual-displays#dedicated-game-sessions), following a resize needs [`punktfunk-gamescope`](/docs/gamescope#hdr-on-gamescope). On a foldable iPhone it follows folding and rotating ([foldable iPhone](/docs/input#foldable-iphone)). | Linux, Windows, Mac, iPhone, iPad, Apple Vision Pro |
| **Refresh rate** | Native | How many frames per second the host sends. A higher rate looks smoother and needs a faster device and host. **Native** is your screen's own rate. | All. Apple TV sets it with **Stream mode**. |
| **Bitrate** | Automatic | How much of your network the stream may use, sound included. Higher is sharper. **Automatic** follows what the network, the host and this device can handle: see [Bitrate](/docs/configuration#bitrate). A rate you set stays the same for the whole stream. With PyroWave, choose **Automatic** or **Fixed** here and the rate under **PyroWave quality**. | All. Linux and Windows: type any rate. Android, Apple TV and the controller interface: a list, or a rate you type. Mac, iPhone, iPad and Apple Vision Pro: the switch **Automatic bitrate** and a slider. |
| **Render scale** | Native (1×) | Above 1×, the host draws a larger picture and scales it down before it sends it. That is sharper and costs the host's graphics card, not your network. A host that can't scale sends the larger picture, which does cost network speed. Below 1×, the host draws and sends a smaller picture and your device enlarges it, which is lighter on both. Choose a step from 0.5× to 4×, or type 50 to 400 percent. | All |
| **Upscaling** | Off | Sharpens a stream that is smaller than the screen or window it fills, such as a 1080p stream on a 4K screen. This device's graphics card does the work, so the device uses more power. Nothing changes on the host or the network. On Windows, an NVIDIA or Intel graphics card sharpens an 8-bit SDR stream with its driver's own video upscaler. For NVIDIA's, turn on **Super Resolution** under **RTX Video Enhancement** in the NVIDIA app. | Linux, Windows, Mac, iPhone, iPad, Apple TV, Apple Vision Pro |
| **Picture fit** | Fit | What you see when the stream and your screen have different shapes. **Fit** adds black bars, **Crop to fill** cuts off the edges and **Stretch to fill** distorts the picture. | All. On Android 9, **Crop to fill** squeezes the picture instead. |
| **Dual screen** | On | The second screen of a dual-screen handheld, or one half of a half-open foldable, shows statistics, a keyboard and more ([dual-screen handhelds](/docs/input#dual-screen-handhelds)). Display glasses or a monitor on a phone take the picture ([glasses and monitors](/docs/input#glasses-and-monitors)). Turn it off to keep the stream on one screen, for example with a phone connected to a TV. | Android |
| **Screens** | This monitor | With **All monitors**, each monitor of this computer shows a host screen, in the same layout. A monitor you plug in during the stream joins. Close a window to get its monitor back. A host in Steam's Game Mode streams to one monitor only, until it switches to its desktop. | Linux, Windows, Mac |
| **Video codec** | Automatic | The format the video is sent in. **Automatic** takes the first of HEVC, AV1 and H.264 that the host can encode and this device can decode. Some Android devices take AV1 first. A codec you choose is used if the host can encode it. [PyroWave](/docs/pyrowave) is for a wired network, and you have to choose it yourself. | All. Apple and Android list AV1 and PyroWave only where the device can decode them. |
| **PyroWave quality** | 1.6 bits per pixel | How sharp a PyroWave stream is. Under the slider you see the network speed it needs, such as `3840×2160 at 120 Hz: 1.6 Gbit/s`, and a warning if this device's connection can't carry that. With **Bitrate** on **Automatic**, a weak network lowers the quality; on **Fixed** it stays. See [Bits per pixel](/docs/pyrowave#bits-per-pixel). | All, while **Video codec** is PyroWave. Apple TV has a list of rates. |
| **10-bit HDR** | On | Shows HDR games and videos in HDR when the host sends HDR. When off, the stream is always SDR. See [HDR](/docs/hdr). | All. On Android it is gray if the screen has no HDR10. |
| **Full chroma (4:4:4)** | Off | Makes colored text and thin lines sharper, and uses more of your network. Works with HEVC or PyroWave on a host that can encode it. | All but Android |
| **10-bit SDR** | Off | Makes color gradients smoother without HDR. The host needs a 10-bit desktop, or permission to widen an 8-bit one: see [10-bit SDR](/docs/hdr#10-bit-sdr). An HDR stream is already 10-bit. | All |
| **Prioritize** | Lowest latency | **Lowest latency** shows each frame as soon as your screen can. **Smoothness** holds a few frames back to even out network hiccups, so your input takes that much longer to show. | All |
| **Smoothness buffer** | Automatic (2 frames) | How many frames **Smoothness** holds back, 1 to 3. Each adds about one screen refresh of delay. | All, while **Prioritize** is **Smoothness** |
| **V-Sync** | On (Mac: off) | Prevents tearing, a visible line where two frames meet. When off, frames show a little sooner. Some graphics drivers never tear, on or off. | Linux, Windows, Mac |
| **Follow variable refresh** | On | A VRR, FreeSync or G-Sync screen refreshes when a frame arrives, which makes motion smoother. On a Linux desktop this usually needs the stream in fullscreen and focused. | Linux, Windows, Mac |
| **Host compositor** | Automatic | Which desktop software creates your screen on a Linux host, for a host with more than one. If the host doesn't have your choice, it picks another. | All |
| **Video decoder**, **GPU** | Automatic | Which decoder and which graphics card show the stream on this device. Change them to track down a picture problem. `PUNKTFUNK_DECODER` [takes precedence](/docs/configuration#client-side-native-clients) over the decoder. | Linux, Windows. **GPU**: Windows, and Linux with more than one graphics card. |
| **Low-latency mode** | On | Cuts the delay of decoding and showing frames. Turn it off if the stream stutters or glitches. | Android |
| **Keep screen awake** | On | The screen stays on during a stream. When off, it stays on until five minutes after your last key press, touch or controller input. Then your device's own screen saver or sleep takes over. | All |
| **Game picture mode** | On | Switches the TV to its Game picture mode while you stream, then back to your previous mode. | LG TV |
| **Screen curve** | Flat | Shows the picture flat, or bent like a curved monitor. The number is the radius in millimeters: 800R bends the most. | Apple Vision Pro |

**To find a good bitrate**, choose **Test network speed…** on the host's page. The app measures what
your network carries, then how much is lost and how evenly it arrives at half that speed. It
recommends a bitrate, and names what slows the connection down, such as Wi-Fi or a slow network port.
In the controller interface the test is under **Host details…** → **Connection**. On Linux and
Windows it is called **Check network…** there.

## Audio

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Audio channels** | Stereo | How many speakers the sound is for: stereo, 5.1 or 7.1. A Linux host sends real surround. A Windows host converts what it plays. A Mac host sends stereo. | All |
| **Audio quality** | Standard (Opus) | **Lossless** sends uncompressed sound at 44.1 to 176.4 kHz. It takes 2.1 Mbit/s or more on top of the picture. The host has [a switch of its own](/docs/configuration#audio) for it. | All. With 7.1, up to 96 kHz. |
| **Play audio on** | This device | Where you hear the host. **This device**: the host's own speakers are silent while you stream. **This device and the host**: both play. **The host**: only the host's speakers play. With several devices connected, the host's speakers play as soon as one device asks for it. | All |
| **Stream microphone** | Off | Sends this device's microphone to the host, for voice chat in a game. You can [mute it with a shortcut](/docs/shortcuts#muting-your-microphone). | All but Apple TV |
| **Echo cancellation** | On | Keeps the sound from your speakers out of your microphone, so friends don't hear the game twice. Turn it off if your microphone removes echo itself. See [Why do I hear myself](/docs/echo). | All but Apple TV |
| **Low-latency audio** | On | Plays stereo sound with less delay. Turn it off if you hear no sound. | Android |
| **Audio processing** | Software | **Offload** lets the TV decode the sound, which saves processor time. Not every TV supports it. | LG TV |
| **Spatial audio** | On | When on, the sound comes from the window. When off, you hear the game's own mix as it is. | Apple Vision Pro |
| **Speaker**, **Microphone** | System default | Which speakers or headphones play the stream, and which microphone is sent. | Linux, Windows, Mac. A Mac also has **Microphone channel**. |

## Input

[Mouse, touch and pen](/docs/input) explains the mouse and touch modes, and
[Shortcuts and quick actions](/docs/shortcuts) the keys and buttons you use during a stream.

### Controllers

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Controller type** | Automatic | Which controller games on the host see. **Automatic** matches the one you hold. An Xbox controller has no gyro: for motion controls, choose DualSense, DualShock 4 or Steam Deck. See [Controller types](/docs/controller-types). | All |
| **Controller rumble** | On | When off, controllers never vibrate, in a stream or in the menus. A DualSense's fine haptics have a setting of their own, **Controller haptics**. On a Mac and a PS5 they follow this one. A Steam Controller 2 follows Steam on the host, unless you play it as another **Controller type**. | All |
| **Forward controllers** | On | Sends this device's controllers to the host. Turn it off if they reach the host another way, such as [USB passthrough](/docs/plugin-setup#recipe-full-controller-passthrough-virtualhere). On Linux and Windows, you then [leave a stream](/docs/shortcuts#leaving-with-a-controller) with the keyboard. | All |
| **Guide button** | Automatic | What the Xbox, PS or Steam button does while you stream: **Send to host** opens the host's menu, **This device** your own. **Automatic** keeps it on this device only in Steam's Game Mode. See [the guide button](/docs/shortcuts#the-guide-button-xbox--ps--steam-and-quick-access). | All |
| **Controller haptics** | On | Plays a DualSense's fine-grained haptics on the controller, over USB or Bluetooth, in games and in the menus. See [Controller audio](/docs/controller-audio). | Linux, Windows, Android, LG TV |
| **Controller speaker** | On | Plays the sound a game sends to a DualSense's speaker on the controller. With **Menu sounds** on **Original**, the menus use the speaker too. | Linux, Windows, Android, LG TV |
| **Speaker volume** | 100 % | How loud one controller's speaker plays. Set it in that controller's column under **Controllers**. 100 % is what the game sends. | Controller interface on Linux, Windows, Android and LG TV |
| **Controller microphone** | Off | Sends the microphone of a DualSense connected by cable to the host. Muting it on the controller stops it. | LG TV |
| **DualSense over USB** | On | Makes rumble, adaptive triggers, the light bar and the gyro work on a DualSense or DualShock 4 connected by cable. | Android, LG TV |
| **Rumble on this device** | Off | This device also vibrates when controller 1 rumbles, and with a controller's feedback in the menus. For a clip-on controller without a motor. | Android phones and tablets, iPhone, if they can vibrate |
| **Gyro from this device** | Off | Tilting this device works as the gyro of controller 1 if that controller has none. | Android phones and tablets, iPhone, iPad, if they have a gyro |

### Keyboard, mouse and touch

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Touch input** | Trackpad | What your finger does on the stream. **Trackpad** moves the pointer like a laptop's trackpad. **Direct pointer** puts it where you touch. **Touch passthrough** sends real touches, for apps made for touch. **Off** ignores touches. | Linux, Windows, iPhone, iPad, Apple Vision Pro, Android |
| **Mouse input** | **Capture (games)** (Android: **Desktop (absolute)**) | **Capture (games)** locks the pointer to the stream, for games you look around in with the mouse. **Desktop (absolute)** lets the pointer move in and out of the stream, for desktop work. | Linux, Windows, Mac, Android |
| **Capture pointer for games** | On | Locks the pointer of a connected mouse in fullscreen, for games you look around in with the mouse. | iPad |
| **Capture system shortcuts** | On | Shortcuts such as Alt+Tab and the Windows key (on a Mac, ⌘ shortcuts) go to the host while the stream has your keyboard. To get the keyboard back, press **Ctrl+Alt+Shift+Q**, or ⌘⎋ on a Mac. On Linux it needs KDE Plasma, GNOME or a wlroots compositor such as Sway. | Linux, Windows, Mac |
| **Modifier keys** | Mac (⌥ Alt · ⌘ Super) | Which keys of an Apple keyboard send Alt, Ctrl and the Windows key. **Windows (⌘ Alt · ⌥ Super)** puts Alt beside the space bar, as on a PC keyboard. With **Mac shortcuts (⌘ Ctrl · ⌃ Super)**, copy and paste stay on ⌘. | Mac, iPhone, iPad, Apple Vision Pro |
| **Invert scroll direction** | Off | Scrolling on the host goes the other way. | All but Apple TV |
| **Raw mouse input** | Off | Sends the mouse's own movement, without this device's pointer speed and acceleration. | Browser |
| **Long press to right-click** | Off | Holding **OK** on the remote right-clicks. When off, **OK** always left-clicks. | LG TV |

### Quick actions

**Quick actions** chooses what is in the [quick actions menu](/docs/shortcuts#the-quick-action-dial)
of a stream. Click or tap a button to change it, drag it onto another to swap the two, and add key
combinations of your own. Every app has it, except on a Samsung TV and in the browser.

On Android, **Back opens quick actions** decides what Back does during a stream. It is on by default.

**Virtual controller** is a controller on the touchscreen of an iPhone, iPad, Apple Vision Pro or
Android device. You find it under **Quick actions**:

| Setting | Default | What it does |
|---|---|---|
| **Layout** | Full | Which controls show: **Full**, **Sticks and shoulders** or **D-pad and face buttons** |
| **Opacity** | 45 % | How clearly you see the controls over the picture, from 15 % to 100 % |
| **Scale** | 100 % | How large the controls are, from 60 % to 160 % |
| **Edit layout** | — | Move, resize or hide each control. The device keeps one layout for wide and one for upright. |

### Shortcuts

**Shortcuts** decides which controller buttons and keys open quick actions, end the stream, mute the
microphone and so on. It also lists what touch and a TV remote do on this device. See
[Changing a shortcut](/docs/shortcuts#changing-a-shortcut).

## Behavior

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Start in** | Host list | What you see when you open the app: the **Host list** (controller interface: **Home**), the **Library** of your default host, or its desktop as a **Stream**. With several paired hosts, choose one with **Default host** on its page or with `punktfunk default-host`. In the controller interface it is the host you use in the bar at the top. | All |
| **Auto-wake on connect** | On | Wakes a sleeping host with [Wake-on-LAN](/docs/wake-on-lan) when you connect, and waits for it. Turn it off if hosts you reach over a VPN show as offline. | All |
| **Stay on one Wi-Fi access point** | Off | Prevents a stutter of a few seconds, which comes from the Wi-Fi scanning for networks. See [below](#stay-on-one-wi-fi-access-point). | Linux and Steam Deck |
| **Start streams fullscreen** | On | Streams open fullscreen instead of in a window. **F11** or **Alt+Enter** leaves fullscreen. | Windows. Linux and Mac call it **Fullscreen** and add **Always**, which keeps the app fullscreen between streams. |
| **Stream in background** | Off | Sound and connection stay when you switch to another app. The video pauses. | iPhone, iPad, Apple TV, Apple Vision Pro, Android phones and tablets |
| **Disconnect after** | 10 minutes | How long a stream may stay in the background: 1, 5, 10, 30 or 60 minutes. If you come back within 30 minutes of the end, [the app connects again](/docs/when-a-game-ends#switch-apps-on-a-phone-or-tablet). | The same devices, while **Stream in background** is on |
| **Check for updates** | On | The app looks for a new version by itself and offers it. See [Update the app](/docs/update-client). | Linux. Windows, and the controller interface on both, have it under **About**. |

### Stay on one Wi-Fi access point

On Linux, a device's Wi-Fi can scan for networks while you stream. Until the scan is over, the stream
stutters and shows **This device's Wi-Fi is scanning for networks. The stream stutters until it
finishes.** After the first such scan the app keeps the device on its access point, and no further scan
follows. Turn on **Stay on one Wi-Fi access point** under **General** to avoid the first one too.

- Starting a stream then takes up to eight seconds longer, because the device reconnects to its Wi-Fi
  first.
- The device stays on the access point it is using until it next connects to Wi-Fi, for example after
  sleep. Your saved network doesn't change.
- If the app couldn't stop the scans by itself, it asks you once after the stream. Choose **Stay on one
  access point**, or **Not now** to leave the Wi-Fi alone from then on.
- The setting shows only where NetworkManager runs the device's Wi-Fi and lets the app change it
  without a password. A cable avoids the scans too.

## Interface

These settings change the app itself, not the stream.

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Controller interface** | On | The app switches to the controller interface when you use a controller. When off, you keep the ordinary windows or touch screens. | Linux, Windows, Apple, Android phones and tablets. An Android TV always uses it. |
| **Show it** | With a controller | **Always** opens the controller interface without a controller too, for example on a tablet in a dock. | The same devices, while **Controller interface** is on |
| **Background** | Violet | The colors behind the controller interface: 20 dark ones, then 16 light ones. **Eclipse** is true black, for OLED screens. | Controller interface. Apple TV also has it under **Controllers**. |
| **Menu sounds** | Original | The sounds as you move and select. **Original** ticks quietly on the speaker of a DualSense, and is silent without one. **Click** is the same tick where your stream plays. **Tape**, **Chimes**, **Bells**, **Bowls**, **Nebula**, **Eternal** and **Signal** play there too. | Controller interface, except on Samsung TVs and in the browser |
| **Reduce motion** | Off | Stops the moving background and replaces animations with simple fades. Apple devices, Windows, GNOME and KDE Plasma have this choice in their own settings; the app follows it and hides the row. | Controller interface |
| **Reduce interface resolution** | On for a TV, off for a phone or tablet | Draws the menus at 1080p. They move much more smoothly on a 4K TV and look a little softer. The stream isn't affected. | Controller interface on Android and LG TV |
| **Library view** | Grid (Apple: Shelf) | How your games are shown. **Shelf** is one row of large covers. **Grid** shows more at once. | Controller interface, Apple |
| **Home layout** | Rows | **Rows** shows your games in rows. **Picture** fills the screen with the picture of the game you select. | Controller interface |
| **Home rows** | All shown | Which rows **Home** shows, and in what order. An empty row stays hidden. | Controller interface |
| **Host order** | Date added | The order of your hosts: **Date added**, **Name** or **Last connected**. | Controller interface |
| **Group hosts by** | None | Splits your hosts into groups by **Preset**, or by **Status**: online hosts first, then offline ones. | Controller interface |
| **Follow system theme** | On | The app takes its colors from your Omarchy theme and changes with it. | Linux on Omarchy |
| **Hosts in the Omarchy menu** | Off | Adds your hosts and the controller interface to the Omarchy menu. See [Omarchy](/docs/omarchy#this-box-as-a-client). | Linux on Omarchy |

## Overlay

| Setting | Default | What it does | Where |
|---|---|---|---|
| **Statistics overlay** | Normal | How many figures you see over the stream when it starts: **Off**, **Compact**, **Normal** or **Detailed**. You can change it during a stream. See [Stats](/docs/stats). | All |
| **Advanced statistics** | Off | When off, the overlay shows the same figures as Moonlight's. When on, it adds how long a frame takes from the host's screen to yours, step by step. | All |
| **Statistics position** | Top left (Apple: top right) | The corner the overlay sits in. | All |
| **Statistics size** | 100 % | How large the overlay is, from 75 % to 200 %, on top of your display's scaling. | All |
| **Interface size** | Automatic | How large the menus and the overlay are, from 75 % to 200 % of the size your system picks. **Automatic** follows the display scale, and Steam's own scaling in Game Mode. | Linux, Windows |
| **Exit hint** | On | When a stream starts, shows for a moment how to leave it. | All |

## On a TV, a console or in the browser

The apps for LG and Samsung TVs, PS5 and Switch open straight into the controller interface. They
have fewer settings than the apps above. The ones they have do the same and are explained there.

| Setting | LG TV | PS5 | Switch | Samsung TV | Browser |
|---|---|---|---|---|---|
| **Resolution**, **Refresh rate**, **Bitrate** | Yes | Yes | Yes | Yes | Yes |
| **Video codec** | Yes | Yes | Yes | — | Yes |
| **PyroWave quality** | — | Yes | Yes | — | — |
| **10-bit HDR** | Yes ¹ | Yes | — | — | Yes |
| **10-bit SDR** | Yes ¹ | Yes | — | — | — |
| **Prioritize**, **Smoothness buffer**, **Render scale**, **Host compositor** | Yes | Yes | Yes | — | — |
| **Sharpening** | — | — | Yes | — | — |
| **Audio channels** | Yes ¹ | Yes | — | — | Automatic |
| **Mouse input**, **Invert scroll direction** | Yes | — | — | — | Yes |
| **Controller type** | Yes ² | Yes ² | Yes ² | — | — |
| **Controller rumble** | Yes | Yes | Yes | — | — |
| **Quick actions** | Yes | Yes | Yes | — | — |
| **Shortcuts** | Yes | Yes | Yes | — | Yes |
| **Statistics overlay**, **Advanced statistics** | Yes | Yes | Yes | — | Yes |
| **Statistics position**, **Statistics size** | Yes | — | — | — | Yes |
| **Exit hint** | Yes | Yes | Yes | — | Yes |
| **Interface size** | Yes | Yes | Yes | — | — |
| **Start in**, **Background**, **Reduce motion**, **Library view**, **Home layout**, **Home rows**, **Host order**, **Group hosts by** | Yes | Yes | Yes | Yes | ³ |
| **Menu sounds** | Yes | Yes | Yes | — | — |
| **Auto-wake on connect** | Yes | Yes | Yes | — | ³ |
| **Presets** | Yes | Yes | Yes | — | — |

- ¹ On webOS 5 and newer. Older LG TVs stream H.264 in SDR with stereo sound.
- ² **Automatic**, **Xbox One**, **DualSense** or **DualShock 4**.
- ³ In the page's controller interface.

### LG TV

- **For 120 Hz, choose it yourself.** **Native** under **Refresh rate** is 60 Hz, on a 120 Hz TV too.
- **Bitrate** goes up to 400 Mbit/s when you set it yourself.
- **Mouse input** starts as **Desktop (absolute)**, and the statistics sit at the top right.
- The LG app also has **Game picture mode**, **Audio processing**, **Long press to right-click**,
  **Reduce interface resolution**, **DualSense over USB**, **Controller haptics**, **Controller
  speaker**, **Speaker volume** and **Controller microphone**, all explained above.

### Switch

- **Sharpening**, an advanced setting under **Display**, sharpens the stream's picture. It starts
  off, and when on, the console uses more power.
- Docked, a stream smaller than the TV's picture is also upscaled before it is sharpened.

### Samsung TV

Only the settings marked in the table change something on a Samsung TV. The app's **Settings** list
more, but those don't change its streams. To see the statistics, press **Back** during a stream and
choose **Statistics**.

### Browser

Click the gear on the page to open its **Settings**. Some of them exist only there or start out
differently:

| Setting | Default | What it does |
|---|---|---|
| **Resolution** | Follow the window | The stream takes the size the page has when it starts. Turn on **Follow window resizes** to change it when you resize the window. |
| **Refresh rate** | 60 Hz | From 30 to 240 Hz |
| **Automatic bitrate** | On | When off, you set 2 to 200 Mbit/s. |
| **Start streams fullscreen** | On | The stream fills the screen when you start it with a click. |
| **Statistics overlay** | Off | As above. The overlay sits at the top right. |
| **Video renderer** | Automatic | How the browser draws the picture: **WebGPU** or **WebGL2**. HDR needs WebGPU. Advanced. |
| **Mouse input** | Desktop (absolute) | As above |
| **Send keyboard, mouse and controllers** | On | When off, you can only watch the stream. |
| **Play the host's audio** | On | When off, the stream is silent in the browser. |
| **Stick deadzone** | 5 % | How far you move a stick before it counts, up to 40 %. Raise it if a worn stick drifts. |

You turn the microphone on during a stream, from the quick menu.

In the page's [controller interface](/docs/browser-client#controller-interface), only **Resolution**,
**Refresh rate**, **Bitrate** and **Auto-wake on connect** change the stream. For everything else,
use the page's own **Settings**.

## Settings that are facts about your device

These settings describe your device, not one stream. They are the same in every preset and don't show
while you edit one.

| Group | Settings |
|---|---|
| Streaming | **Start in**, **Auto-wake on connect**, **Stay on one Wi-Fi access point**, **Stream in background**, **Disconnect after**, **Check for updates** |
| Video | **Video decoder**, **GPU**, **Keep screen awake**, **Game picture mode**, **Screen curve** |
| Audio | **Spatial audio**, **Speaker**, **Microphone**, **Audio processing** |
| Keyboard, mouse and touch | **Capture pointer for games**, **Raw mouse input**, **Long press to right-click** |
| Controllers | **Controller rumble**, **Controller haptics**, **Controller speaker**, **Speaker volume**, **Controller microphone**, **DualSense over USB**, **Rumble on this device**, **Gyro from this device** |
| The app itself | **Show advanced**, **Advanced statistics**, **Statistics position**, **Interface size**, **Exit hint** and everything under [Interface](#interface) |

**Share clipboard** isn't in **Settings**. You turn it on for each host, on the host's page: see
[Shared clipboard](/docs/clipboard).

## When the client and the host disagree

A setting is a request, and not every host can meet it. The stream then uses the nearest thing the
host can do:

| You ask for | You get |
|---|---|
| A resolution and refresh rate | A screen of exactly that size and rate. A host that [streams a real monitor](/docs/stream-a-monitor) sends that monitor's own size, and your device scales it. If the host can't encode a picture that large, the stream doesn't start. |
| A bitrate | At least 500 kbit/s and at most 8 Gbit/s |
| A PyroWave quality | 0.5 to 2 bits per pixel, below the host's own **PyroWave bitrate cap** |
| A codec | That codec if the host can encode it. If not, the first of HEVC, AV1 and H.264 that it can. |
| 10-bit HDR | HDR while the host shows HDR and can encode it. Otherwise SDR. |
| Full chroma (4:4:4) | 4:4:4 where the host and its graphics card can do it. Otherwise the usual 4:2:0. |
| Audio channels | Stereo, 5.1 or 7.1 |
| A controller type | That controller, or an Xbox 360 controller if the host can't create it |
| A host compositor | That one if the host has it. Otherwise the host picks. |
