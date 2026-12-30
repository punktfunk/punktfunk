---
title: Picture and stutter
description: Fixes for a black screen, a stream that stutters, a blocky picture and games on the wrong monitor, plus what the messages over a stream mean.
---

Fixes for a stream that connects but shows no picture, or a bad one.

The host checks itself and often knows the cause. Open its [web console](/docs/web-console) and look
under **Diagnostics** → **Troubleshooting** first.
[What the health checks mean](/docs/troubleshooting#what-the-health-checks-mean) explains each check.

## No picture

### Black screen from a Linux host [#black-screen--no-picture-but-the-client-connects]

The app connects, but the host can't record its own screen. Check on the host:

- You're logged into a Wayland session, not X11. You choose it on the login screen.
- Your desktop is new enough: [Requirements](/docs/requirements#desktop).
- The file `host.env` has no `PUNKTFUNK_COMPOSITOR` line, or the line names the desktop you're
  running. The host finds the running desktop by itself. With the line, it always looks for that one.
- On Hyprland with `ecosystem.enforce_permissions` on, the host has permission to record:
  [Hyprland](/docs/hyprland#permission-system).

### "Session creation inhibited" on GNOME [#capture-fails-session-creation-inhibited-gnome]

GNOME lets nothing record the screen while it is locked. Turn the lock off:
[Do not lock the session](/docs/gnome#do-not-lock-the-session).

### Game Mode is black, or stuck at the host's own resolution [#game-mode-black-screen-on-connect-or-the-stream-is-stuck-at-the-boxs-resolution]

The host is set to show its own monitor and not a screen made for your device. When that monitor is
off, the stream is black. Either someone chose **Displays** → **Stream this monitor**, or `host.env`
sets `PUNKTFUNK_GAMESCOPE_ATTACH`.
[gamescope](/docs/gamescope#the-stream-is-black-on-connect-or-stuck-at-the-boxs-resolution) has the
checks and the fix.

### Black screen with sound from a Windows host [#black-screen-with-sound-windows]

The driver that creates the stream's screen isn't answering, isn't installed, or doesn't match the
host. In the web console, **Diagnostics** → **Troubleshooting** says which, under **Virtual display
driver**.

- **It isn't answering:** run `punktfunk-host service restart` in PowerShell, opened with **Run as
  administrator**. RivaTuner Statistics Server, which MSI Afterburner installs, is a known cause.
  Close it before you connect again.
- **It is missing or out of date:** reinstall the host. Setup brings the matching driver.

### Black screen from a Mac host

- Turn on **Screen recording** for Punktfunk Host in **System Settings** → **Privacy & Security** →
  **Screen & System Audio Recording**. Then quit Punktfunk Host from the menu bar and open it again,
  because macOS applies the permission only when the app starts.
- Look at the Mac's own screen. About once a month, macOS asks whether Punktfunk Host may keep
  recording. Until someone answers, the next stream shows nothing.
- Log in on the Mac. A Mac can't stream from its login screen.

### My monitors went dark when I connected

That is the default: while a device streams, the host's own monitors are off. They come back when the
stream ends. If they don't, see
[Get your monitors back](/docs/virtual-displays#get-your-monitors-back).

To keep them on, pick one. Both apply from the next connection.

- **For every device:** open **Displays** in the web console and choose the display preset **Desk
  PC**. Or choose **Customize** and set
  [**Your monitors while streaming**](/docs/virtual-displays#topology) to **Stay on**.
- **For one device:** open the host's page in the app and set
  [**Screen**](/docs/client-settings#screen) to **Main screen** or **Second screen**. With **Main
  screen**, apps open on your device. With **Second screen**, your device is one more screen beside
  the monitors.

A Mac host can't turn its monitors off. They show the stream's picture instead.

## Stutter and picture quality

### The stream stutters or lags

A choppy picture, short freezes and a delay after each button press have the same few causes. The
[stats overlay](/docs/stats) shows which one you have. During a stream, press
**Ctrl+Alt+Shift+S** on Linux and Windows or **⌃⌥⇧S** on a Mac, or tap the screen with three fingers.
Repeat it until you see the columns **Frames**, **Latency** and **Link**, then compare:

| The overlay shows | Cause | What helps |
|---|---|---|
| `lost` above 0 | The network loses data | Use a cable or 5 GHz Wi-Fi. Set **Bitrate** to **Automatic**. Run the [speed test](#the-speed-test-names-a-problem) |
| `skipped` above 0, with nothing lost | Pictures arrive at uneven times, usually over Wi-Fi, or your device can't keep up | Use a cable, or move closer to the access point. If `skipped` stays high, lower **Resolution** or **Refresh rate** |
| A high `decode` | Your device is slow to unpack pictures of this size | Lower **Resolution** or **Refresh rate**, or try another **Video codec** |
| A high `host` | The host's graphics card is busy | Limit the game's frame rate, or lower its graphics settings. Every other device that streams uses the same card |
| A high `display` | The finished picture waits for your device's screen | Set **Prioritize** to **Lowest latency** and play in fullscreen. On Linux and Windows you can turn **V-Sync** off, which can cause tearing |

As a guide, a time is high when it is longer than one picture lasts: 16.7 ms at 60 pictures a second,
8.3 ms at 120.

In Moonlight, lower the bitrate in Moonlight's own settings.

If the stutter comes back at regular intervals, look at
[Wi-Fi scans](#the-stream-stutters-for-a-few-seconds-every-few-minutes),
[ProMotion on a MacBook](#the-stream-stutters-on-a-macbook-with-promotion),
[repeated freezes from a Windows host](#the-picture-freezes-for-a-moment-over-and-over-windows) and
[a Windows host that refuses part of the stream](#windows-refuses-part-of-the-stream).

### The picture is blocky, or the bitrate stays low

With **Bitrate** on **Automatic**, the bitrate follows what the network, the host and your device can
handle. A menu or a paused game needs little data, so a low `bitrate` there is normal.

To see what holds it back, turn on **Advanced statistics** in the app's settings and set **Statistics
overlay** to **Detailed**. Both are under **General**; the first one needs **Show advanced**. Then
read the line below the columns:

| The overlay says | Cause | What helps |
|---|---|---|
| `the link loses 2% of its packets`, `bitrate lowered: packet loss` or `decode repairs` | The network loses data | Use a cable or 5 GHz Wi-Fi |
| `the link is falling behind` or `bitrate lowered: network delay` | Something else fills the network | Pause downloads and uploads, also on other devices |
| `the decoder is slower than the refresh rate` or `bitrate lowered: slow decoding` | Your device can't keep up | Lower **Resolution** or **Refresh rate**, or try another **Video codec** |
| `the encoder is slower than the refresh rate`, `the host is sending late` or `bitrate lowered: slow host encoding` | The host's graphics card is busy | Close recorders, and stop streams you don't need |

The lines with `bitrate lowered` come from an older app or host. `N loss repairs/min` counts how often
the picture had to be repaired. If it keeps climbing, the network is the problem. [Advanced statistics](/docs/stats-advanced) explains every other line.

Also check:

- **Test network speed…** on the host's page suggests a bitrate for your network.
- A fixed **Bitrate** doesn't adapt. Set one only when the network carries it.
- **Video codec** on **Automatic** uses HEVC where it can. At the same bitrate, H.264 looks blockier.
- A picture that is soft but not blocky is too small: set **Resolution** to **Native display**, and
  **Render scale** to **Native (1×)** or higher.

### The speed test names a problem

**Test network speed…** is on the host's page in the app. In the controller interface, open **Host
details…** → **Connection**; on Linux and Windows it is called **Check network…** there.

| It says | What to do |
|---|---|
| The host's send buffer refused … packets. Raise its limit. | [Raise the limit](#raise-the-buffer-limits-linux) on the host, if it runs Linux |
| The host's send buffer is capped at … KB. Raise its limit. | The same |
| This device's receive buffer dropped … packets. | [Raise the limit](#raise-the-buffer-limits-linux) on your device, if it runs Linux |
| The system caps this device's receive buffer at … KB. | The same |
| This device drops the start of every burst. | Turn off power saving for the device's network adapter |
| The host's port is faster than this device's, so bursts overflow the switch between them. | Connect both at the same speed, or set the bitrate the test recommends |
| Data was lost or delayed even at a low rate. | Try another cable and another port, and update the network adapter's driver |
| Something on the network queues data instead of dropping it. | Set **Bitrate** below the figure in the message |
| This device is on Wi-Fi and lost … % of the data sent in bursts. | Use a cable or 5 GHz Wi-Fi |

#### Raise the buffer limits (Linux)

The Punktfunk packages set these limits for you. You need this only for the Flatpak app and for a
build from source. Create `/etc/sysctl.d/99-punktfunk.conf` with these two lines:

```ini
net.core.rmem_max = 33554432
net.core.wmem_max = 33554432
```

Run `sudo sysctl --system`, then connect again.

### The stream stutters for a few seconds every few minutes

The stream says **This device's Wi-Fi is scanning for networks. The stream stutters until it
finishes.** This happens on a Steam Deck or Linux device that knows your Wi-Fi through more than one
access point, such as a mesh system. The device then looks for a better access point every five
minutes, and gets no pictures while it looks.

The app stops this after the first time: it keeps the device on its access point, which costs one more
second. The next scan can come only after the device connects to Wi-Fi again, for example after sleep.

- To avoid the first one too, turn on **Stay on one Wi-Fi access point** in the app's settings under
  **General**. Starting a stream then takes up to eight seconds longer.
- Or use a cable.

If it keeps coming back every few minutes, the app couldn't stop it by itself, or you chose **Not now**
when it asked. Turn the setting on.

If the setting is missing on your device, see
[Stay on one Wi-Fi access point](/docs/client-settings#stay-on-one-wi-fi-access-point).

### The stream stutters on a MacBook with ProMotion

macOS 26 stutters while the display's refresh rate varies. The app says so over the stream: **macOS 26
stutters with variable refresh rate (ProMotion) on.**

In **System Settings** → **Displays**, set **Refresh rate** to a fixed rate such as 60 Hertz. Updating
macOS also fixes it.

### Stutter while NVIDIA Instant Replay is on (Windows)

Instant Replay records with the same video encoder as the stream, so the stream's pictures wait behind
the recording. In the web console, the health check **Video encoder sharing** shows this.

- By default (**Auto**), the host pauses Instant Replay once a stream falls behind while another app
  is recording, and turns it back on when the last stream ends. To pause it for every stream, set
  **Host** → **Video** → **Pause Instant Replay** to **On**. **Off** leaves Instant Replay alone.
- Or press Alt+Shift+F10 before you connect, or turn Instant Replay off in the NVIDIA App's overlay.

### The picture freezes for a moment, over and over (Windows)

Freezes from a Windows host at regular intervals come from a display or the graphics driver, not from
the network. While they happen, open **Details** below the stream on **Home** in the web console:
**Capture health** says `stalled`.

Open **Diagnostics** → **Troubleshooting** and search the log for `capture stalls repeat`. The rest of
the line names the cause:

- **`coincide with Windows monitor hot-plug events`**: a display, or its cable, switch or AV receiver,
  checks its connection again and again. Turn off the display's automatic input scan (on a TV, also
  instant-on and CEC), unplug it from the graphics card, or fit a dummy plug.
  [Disable monitor devices (PnP)](/docs/virtual-displays#disable-monitor-devices-pnp) stops Windows
  from reacting to the display.
- **`with no Windows display event`** or **`without a stable period`**: try these in turn.
  1. Look at `connected_inactive` in the same line. It names displays that are connected but switched
     off. Unplug such a display, or keep it on while you stream. For a laptop's own screen, set
     **Displays** → **Customize** → **Your monitors while streaming** → **Stay on, stream is main**.
  2. Close SteelSeries GG and SignalRGB, which ask every display for its state.
  3. Set another **Refresh rate** in the app.

### Every device stutters every few minutes (Windows) [#windows-refuses-part-of-the-stream]

`lost` rises on every device, also on one with a cable, and a lower bitrate only makes it rarer. In
the web console, the health check **Outgoing packets** says that Windows refused to send part of a
stream. Windows slows network traffic down while sound plays, which can cause this.

1. On the host, open PowerShell with **Run as administrator** and turn the throttling off:

   ```powershell
   reg add "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile" /v NetworkThrottlingIndex /t REG_DWORD /d 0xffffffff /f
   ```

2. Restart the host computer.

If the check warns again, update the network adapter's driver, or lower **Bitrate** in the app.

The setting applies to all of Windows. To go back to the default, run the same command with `/d 10`
and restart.

## Messages from the app

### The app says why the stream didn't start

| The app says | What to do on the host |
|---|---|
| The graphics card that draws the host's picture has no video encoder the host can use. | Install the card's video driver. [Requirements](/docs/requirements#gpu-and-driver) says what each card needs, and your system's [install page](/docs/install) names the packages. With two cards, see [Two graphics cards](/docs/requirements#two-graphics-cards) |
| The host's graphics driver doesn't load, so the host can't start this stream. | Install all system updates, then restart the computer |
| The host's graphics card has stopped responding, so the host can't start this stream. | Restart the computer |
| The host's screen is asleep and couldn't be woken. | Wake the PC with its own keyboard or mouse, then connect again |
| Couldn't stream the host's desktop — it runs …, which can't be streamed. | Start a game from the host's library. [Requirements](/docs/requirements#desktop) lists the desktops that can be streamed |
| Couldn't stream from this host — it runs …, which can't be streamed. | Install `gamescope`. The host can then stream games, but not the desktop |
| The host is set to stream the monitor “…”, which isn't connected. | Pick another monitor on **Displays**: [Stream a real monitor](/docs/stream-a-monitor) |
| The host is set to stream the monitor “…”, but finds no monitors at all. | Turn that setting off on **Displays**: [Stream a real monitor](/docs/stream-a-monitor) |
| The host isn't allowed to record its screen. | Allow it: [Black screen from a Mac host](#black-screen-from-a-mac-host) |

niri, Umbriel, mango and Aqueous have their own messages: [niri](/docs/niri#troubleshooting),
[Umbriel](/docs/umbriel#troubleshooting), [mango](/docs/mango#troubleshooting),
[Aqueous](/docs/aqueous#troubleshooting). If the app can't reach the host or isn't let in, see [Connecting and pairing](/docs/troubleshooting-connect).

### "The host accepted the connection but couldn't start the stream"

The network and the pairing are fine, but the host couldn't create or record a screen for your device.

1. In the web console, open **Diagnostics** → **Troubleshooting**.
2. Choose **Re-run checks** and fix what the health checks name.
3. In the log on the same page, read the newest warnings and errors from the time you connected.
4. Go through the entry for your host under [No picture](#no-picture).

If you get stuck, choose **Report a problem** on that page. It saves one file with everything we need:
[Report an issue](/docs/report-an-issue).

### A message says this device can't keep up

| The app says | What to do |
|---|---|
| This device can't keep up with this stream at 3840×2160. Lower the resolution or the refresh rate. | Lower one of them in the app's settings, or try another **Video codec** |
| This device can't keep up with a fixed bitrate of 150 Mbit/s. | Set **Bitrate** to **Automatic**, or lower it |
| This device can't decode a 3840×2160 stream. Pick a lower resolution. | Set **Resolution** to **Native display**, which stays within what an Android device can play |
| This device's video decoder stopped responding. Restart the device, then stream again. | Restart the device |
| This device couldn't decode AV1. Reconnecting with another codec. | Nothing. To skip the reconnect next time, set **Video codec** to one your device plays |
| This device can't decode H.264, and no other codec is left to try | Update the device's graphics driver. On Linux and Windows, set **Video decoder** to **Automatic** |

The numbers and the codec name are examples.

## Wrong screen or settings

### Games from my library open on a physical monitor, not on the stream (Hyprland / sway / niri)

A new window opens on the monitor that has the focus. The stream lost the focus to something else: a
click on a physical monitor, or a launcher such as Steam or Heroic that opens the game's window later.

- Leave the host's keyboard and mouse alone until the game is up.
- Or set **Displays** → **Customize** → **Your monitors while streaming** to **Turn off**. Every
  window then opens on the stream.
- Or give each game a screen of its own: set **Displays** → **Dedicated game sessions** to
  **Dedicated**. This needs `gamescope`; see
  [Dedicated game sessions](/docs/virtual-displays#dedicated-game-sessions).

### The stream doesn't use the codec or HDR I picked

The host couldn't do part of what your app asked for, and told the app so.
[When the client and the host disagree](/docs/client-settings#when-the-client-and-the-host-disagree)
lists what happens with each setting. For HDR, see [HDR](/docs/hdr#troubleshooting).
