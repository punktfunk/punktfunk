---
title: Linux on ARM
description: How well the Punktfunk app plays on a Steam Frame, Raspberry Pi 5, Rockchip board, Snapdragon laptop or Apple silicon Mac with Linux.
---

See what your ARM device can play, before you set it up or when the picture stutters.

[Install the app](/docs/install-client#linux-desktop-flatpak) as on any other Linux computer. You
don't need to set anything up for ARM.

## What each device can play

A stream is compressed video, and the device has to decode it. A video chip does that quickly and
with little power. Without one, the processor does the work, which is slower. H.264 and HEVC are the
two most common video formats, and Punktfunk picks one your device's chip can decode.

| Device | Formats its chip decodes |
|---|---|
| Steam Frame | H.264 and HEVC. AV1 and 10-bit too, where the headset's system offers them. |
| Snapdragon X laptop | H.264 and HEVC |
| Raspberry Pi 5 | HEVC, 8-bit |
| Rockchip RK3588 board | HEVC, 8-bit |
| Apple silicon Mac with Asahi Linux | None. The processor decodes H.264. |

NVIDIA Jetson boards aren't supported.

HDR needs 10-bit video. On a device that decodes only 8-bit, the stream has no HDR, whatever the HDR
setting says.

### What the system needs

- **Raspberry Pi 5:** use Raspberry Pi OS. The video chip needs the Linux kernel that comes with it.
- **Rockchip RK3588:** use a system with Linux 7.0 or newer. The older Linux versions that board makers
  ship have no decoder the app can use. `uname -r` shows your version.
- **Snapdragon X laptop:** run `ls /dev/video*`. If it lists nothing, the app can't reach the video
  chip. This happens on a laptop set up to run virtual machines with KVM, because Linux then starts in
  a mode that turns the chip off.

## Check which decoder runs

Set the [stats overlay](/docs/stats) to **Detailed** and start a stream. It names the decoder:
`native-v4l2` is the video chip, and `software` is the processor.

The app chooses the decoder itself. To choose one yourself, set
[`PUNKTFUNK_DECODER` or `PUNKTFUNK_V4L2_DEVICE`](/docs/configuration#client-side-native-clients).

## Steam Frame wireless adapter

The Steam Frame's wireless adapter connects the headset straight to your PC. Set it up in Steam once.
After that, the app on the Frame streams over the adapter by itself. When the adapter isn't connected,
it uses your Wi-Fi.

On a Linux PC, the adapter needs Linux 7.2 or newer, or SteamOS 3.9 or newer.

The adapter also has to stay out of its power-saving mode. Otherwise the headset loses it after a few
quiet seconds, and the stream stutters. SteamOS and the Punktfunk host packages take care of that. If
you built the host yourself, run this in the source folder, then unplug the adapter and plug it in
again:

```sh
sudo install -m 755 packaging/linux/90-punktfunk-frame-adapter /etc/NetworkManager/dispatcher.d/
```

## Troubleshooting

### The overlay says `software` on a device with a video chip

The app can't open the video chip. Run `ls -l /dev/video* /dev/media*`.

- If it lists nothing, check [what the system needs](#what-the-system-needs).
- If it lists devices, your user may not be allowed to open them. On most systems you have to be in the
  `video` group:

  ```sh
  sudo usermod -aG video $USER
  ```

  Then sign out and back in.

### The Steam Frame stays on Wi-Fi with the wireless adapter connected

The PC's adapter is in its power-saving mode. The host's log then says `Steam Frame wireless adapter
left in power save`. Install the host from a [package](/docs/install), or run the command under
[Steam Frame wireless adapter](#steam-frame-wireless-adapter).

### The Steam Frame's controllers do nothing

The headset passes its controllers only to apps started from Steam. Add Punktfunk to Steam as a
non-Steam game and start it from your library.
