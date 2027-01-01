---
title: Troubleshooting
description: Find what you see, such as a black screen, stutter, no sound or a missing host, and go straight to the fix.
---

Find what you see in the lists below.

The host also checks itself. Open its [web console](/docs/web-console) and go to **Diagnostics** →
**Troubleshooting**. The **Health checks** there name most setup problems and say how to fix each one:
[What the health checks mean](#what-the-health-checks-mean).

## No picture, or the wrong one [#picture--session]

- [Black screen from a Linux host](/docs/troubleshooting-stream#black-screen--no-picture-but-the-client-connects)
- [Black screen with sound from a Windows host](/docs/troubleshooting-stream#black-screen-with-sound-windows)
- [Black screen from a Mac host](/docs/troubleshooting-stream#black-screen-from-a-mac-host)
- [Game Mode is black, or stuck at the host's own resolution](/docs/troubleshooting-stream#game-mode-black-screen-on-connect-or-the-stream-is-stuck-at-the-boxs-resolution)
- ["Session creation inhibited" on GNOME](/docs/troubleshooting-stream#capture-fails-session-creation-inhibited-gnome)
- [The app says why the stream didn't start](/docs/troubleshooting-stream#the-app-says-why-the-stream-didnt-start)
- ["The host accepted the connection but couldn't start the stream"](/docs/troubleshooting-stream#the-host-accepted-the-connection-but-couldnt-start-the-stream)
- [I see only my wallpaper](/docs/virtual-displays#the-streamed-screen-shows-only-my-wallpaper)
- [Games open on a physical monitor, not on the stream](/docs/troubleshooting-stream#games-from-my-library-open-on-a-physical-monitor-not-on-the-stream-hyprland--sway--niri)
- [A display setting does nothing](/docs/virtual-displays#troubleshooting)
- [The device shows its own screen, not the monitor I picked](/docs/stream-a-monitor#troubleshooting)
- [The picture has no HDR, or HDR looks wrong](/docs/hdr#troubleshooting)
- [The stream doesn't use the codec or HDR I picked](/docs/troubleshooting-stream#the-stream-doesnt-use-the-codec-or-hdr-i-picked)

## My monitors are dark

- [My monitors went dark when I connected](/docs/troubleshooting-stream#my-monitors-went-dark-when-i-connected)
- [My monitors stayed dark after I disconnected](/docs/virtual-displays#get-your-monitors-back)
- [The TV of a Game Mode PC stays dark after a stream](/docs/gamescope#troubleshooting)

## Stutter, delay and a bad picture

- [The stream stutters or lags](/docs/troubleshooting-stream#the-stream-stutters-or-lags)
- [The picture is blocky, or the bitrate stays low](/docs/troubleshooting-stream#the-picture-is-blocky-or-the-bitrate-stays-low)
- [A message says this device can't keep up](/docs/troubleshooting-stream#a-message-says-this-device-cant-keep-up)
- [The speed test names a problem](/docs/troubleshooting-stream#the-speed-test-names-a-problem)
- [Stutter every few minutes on Wi-Fi (Steam Deck, Linux)](/docs/troubleshooting-stream#the-stream-stutters-for-a-few-seconds-every-few-minutes)
- [Stutter on a MacBook with ProMotion](/docs/troubleshooting-stream#the-stream-stutters-on-a-macbook-with-promotion)
- [Stutter while NVIDIA Instant Replay is on (Windows)](/docs/troubleshooting-stream#stutter-while-nvidia-instant-replay-is-on-windows)
- [The picture freezes for a moment, over and over (Windows)](/docs/troubleshooting-stream#the-picture-freezes-for-a-moment-over-and-over-windows)
- [Every device stutters every few minutes (Windows)](/docs/troubleshooting-stream#windows-refuses-part-of-the-stream)
- [The stream lags, then freezes, with a DualSense (Bazzite)](/docs/troubleshooting-input#stream-lags-then-freezes-with-a-dualsense-pad-bazzite-selinux)
- [A PyroWave stream stutters](/docs/pyrowave#fitting-the-link)
- [What the numbers in the stats overlay mean](/docs/stats), and
  [when a number can't be right](/docs/stats-advanced#when-a-number-cant-be-right)

## Sound and microphone [#audio]

- [There is no sound](/docs/troubleshooting-audio#there-is-no-sound)
- [Nobody hears my microphone](/docs/troubleshooting-audio#nobody-hears-my-microphone)
- [I hear myself](/docs/echo)
- [Sound lags behind the picture](/docs/troubleshooting-audio#audio-lags-behind-the-picture)
- [Only the sound stutters (Linux)](/docs/troubleshooting-audio#audio-stutters-and-only-the-audio-linux)
- [Sound is worse than on the host (Windows)](/docs/troubleshooting-audio#streamed-audio-sounds-worse-than-the-host-does)
- [Voice chat is missing from a game's stream (Linux)](/docs/troubleshooting-audio#voice-chat-and-desktop-apps-are-missing-from-a-games-stream-linux)
- [A game plays on the host, or in another stream (Linux)](/docs/troubleshooting-audio#a-game-on-its-own-screen-plays-on-the-host-or-in-another-stream-linux)
- [Lossless sound is missing after a reconnect (Linux)](/docs/troubleshooting-audio#lossless-at-a-higher-rate-is-missing-after-a-reconnect-linux)

## Controllers, keyboard and mouse [#input--controllers]

- [My controller does nothing](/docs/troubleshooting-input#my-controller-does-nothing)
- [Motion controls don't work](/docs/troubleshooting-input#motion-controls-dont-work)
- [Games see no controller on a Linux host](/docs/troubleshooting-input#a-controller-is-detected-but-games-dont-see-it-linux)
- [My Steam Deck arrives as an Xbox 360 controller](/docs/troubleshooting-input#the-pad-works-but-arrives-as-an-xbox-360-controller-instead-of-a-steam-deck)
- [Steam doesn't list my Steam Controller 2](/docs/troubleshooting-input#steam-doesnt-list-my-steam-controller-2)
- [A DualSense has no haptics or no speaker](/docs/controller-audio#nothing-happens)
- [My controller stopped working at the PC](/docs/troubleshooting-input#my-controller-stopped-working-at-the-pc)
- [A controller I gave to a profile doesn't work](/docs/troubleshooting-input#a-controller-i-gave-to-a-profile-doesnt-work-in-its-games)
- [A controller plugged into the PC shows up on a seat (Windows)](/docs/troubleshooting-input#a-controller-plugged-into-the-pc-shows-up-on-a-seat-windows)
- [My mouse and keyboard are stuck in the stream](/docs/troubleshooting-input#my-mouse-and-keyboard-are-stuck-in-the-stream)
- [My keyboard types the wrong characters](/docs/troubleshooting-input#my-keyboard-types-the-wrong-characters)
- [The pointer is too fast or too slow](/docs/troubleshooting-input#the-pointer-is-too-fast-or-too-slow)
- [Copy and paste does nothing](/docs/troubleshooting-input#copy-and-paste-between-host-and-client-does-nothing)
- [A copied password doesn't arrive](/docs/clipboard#a-copied-password-doesnt-arrive), or
  [a copied picture from Windows](/docs/clipboard#an-image-copied-on-windows-doesnt-arrive-on-the-host)

## I can't find the host, connect or pair [#connection--discovery]

- [My host isn't in the list](/docs/troubleshooting-connect#the-host-isnt-found-on-the-network)
- [The app can't connect, or pairing fails](/docs/troubleshooting-connect#pairing-is-rejected--the-client-cant-connect)
- [No device can reach a Windows host](#windows-firewall)
- [The host is asleep and won't wake](/docs/troubleshooting-connect#the-host-is-asleep-and-wont-wake)
- [A different host answered, or the host's identity changed](/docs/troubleshooting-connect#a-different-host-answered-or-the-hosts-identity-changed)
- [A request has no Approve button](/docs/troubleshooting-connect#a-request-has-no-approve-button)
- [Another streaming host (Sunshine, Apollo, …) is installed](/docs/troubleshooting-connect#another-streaming-host-sunshine-apollo--is-installed)
- [Moonlight doesn't find the host](/docs/moonlight#moonlight-doesnt-find-the-host)
- [I can't connect from outside my home](/docs/away-from-home#the-app-cant-reach-the-host)
- [A friend's invite doesn't work](/docs/friends-over-the-internet#when-an-invite-doesnt-work)
- [A phone that uses the host's Wi-Fi hotspot can't stream](/docs/wifi-hotspot#troubleshooting)

## The web console

- [I forgot the password, or want to change it](/docs/forgot-password)
- [The console doesn't open](/docs/web-console#the-console-doesnt-open)
- [The console can't reach the host, or has no management token](/docs/troubleshooting-connect#the-console-cant-reach-the-host-or-has-no-management-token)
- [A plugin's interface doesn't load](/docs/troubleshooting-connect#a-plugins-interface-doesnt-load)

## Installing and starting [#install--startup]

- [The Linux host service won't start](#the-linux-host-service-wont-start)
- [The host doesn't answer after a restart until I log in](/docs/running-as-a-service#a-headless-always-on-host).
  With seats on Linux: [Reachable without logging in](/docs/linux-seats#reachable-without-logging-in)
- [The host or the web console won't start (Windows)](/docs/troubleshooting-startup#windows-the-host-or-the-web-console-wont-start)
- [The status icon is missing after an update (Windows)](/docs/troubleshooting-startup#windows-the-status-icon-is-missing-after-an-update)
- [`nvidia-smi` says it can't communicate with the driver](#nvidia-smi-says-it-cant-communicate-with-the-driver)
- [The Linux app closes at once, or can't use your NVIDIA card (Flatpak)](#flatpak-nvidia-driver)
- [The desktop won't start, or "GPU … not supported by EGL"](/docs/troubleshooting-startup#the-desktop-wont-start-or-gpu--not-supported-by-egl)
- [Streams fail right after I edited `host.env`](/docs/troubleshooting-startup#the-session-fails-right-after-editing-hostenv)
- [`punktfunk-web`: unit not found](/docs/troubleshooting-startup#systemctl---user-status-punktfunk-web-unit-not-found)
- [pacman: database already registered](/docs/troubleshooting-startup#pacman-error-could-not-register-punktfunk-database-database-already-registered)
- [An update of the host didn't work](/docs/updating#if-the-update-didnt-work), or
  [the update check is out of date](/docs/updating#troubleshooting)
- [The app's own update didn't finish (Windows)](/docs/update-client#the-update-didnt-finish-windows)
- [A Punktfunk display or controller stays after uninstalling (Windows)](/docs/uninstall-windows#a-punktfunk-display-or-gamepad-stays-in-device-manager)

## Games, plugins and power

- [The game library is empty and the plugin runner has stopped](/docs/plugins#plugins-cant-be-sandboxed-here)
- [A game has no picture or details in the library](/docs/game-library#filling-missing-art-and-details)
- [Other plugin problems](/docs/plugins#troubleshooting)
- [The stream ends when I switch apps on my phone](/docs/when-a-game-ends#switch-apps-on-a-phone-or-tablet)
- [A game doesn't start on "This device"](/docs/play-on-this-device#troubleshooting)
- [A hook doesn't run](/docs/automation#a-hook-that-doesnt-fire)
- [Sleep, restart or shut down is refused](/docs/host-power#why-an-action-can-be-refused)

## Several people on one host

- [Playing together on one screen](/docs/play-together#troubleshooting)
- [Seats on Linux](/docs/linux-seats#troubleshooting), such as
  [a Steam game is missing on a seat](/docs/linux-seats#a-steam-game-is-missing-on-a-seat)
- [Seats on Windows](/docs/windows-seats#troubleshooting), such as
  [a seat has no sound](/docs/windows-seats#a-seat-has-no-sound)
- [A profile that uses its own account's password](/docs/own-account#troubleshooting)
- [A profile that is locked with a PIN](/docs/lock-a-profile#troubleshooting)

## On one device or desktop

| The device you play on | The host's desktop |
|---|---|
| [Steam Deck](/docs/steam-deck#troubleshooting) | [KDE Plasma](/docs/kde#troubleshooting) |
| [LG TV](/docs/lg-tv#troubleshooting) | [GNOME](/docs/gnome#troubleshooting) |
| [Samsung TV](/docs/samsung-tv#troubleshooting) | [Steam Game Mode and gamescope](/docs/gamescope#troubleshooting) |
| [PlayStation 5](/docs/ps5#troubleshooting) | [Hyprland](/docs/hyprland#troubleshooting) |
| [Nintendo Switch](/docs/nintendo-switch#troubleshooting) | [Omarchy](/docs/omarchy#troubleshooting) |
| [Web browser](/docs/browser-client#troubleshooting) | [Sway](/docs/sway#troubleshooting) |
| [Linux on ARM, Steam Frame](/docs/linux-arm#troubleshooting) | [niri](/docs/niri#troubleshooting) |
| | [Umbriel](/docs/umbriel#troubleshooting) |
| | [mango](/docs/mango#troubleshooting) |
| | [Aqueous](/docs/aqueous#troubleshooting) |
| | [COSMIC](/docs/cosmic#troubleshooting) |

## What the health checks mean

The web console shows failed checks on **Home** under **This host needs attention**, and all of them
under **Diagnostics** → **Troubleshooting**. **Re-run checks** looks again after a fix.

| Check | What goes wrong | Fix |
|---|---|---|
| **Virtual controller support** (Linux) | Games see no controller | Join the `input` group: [Games see no controller](/docs/troubleshooting-input#a-controller-is-detected-but-games-dont-see-it-linux) |
| **Virtual USB controllers** (Linux) | Steam sees no virtual Steam Deck or Steam Controller. A Switch 2 controller arrives as a Switch Pro Controller | Join the `punktfunk` group: [My Steam Deck arrives as an Xbox 360 controller](/docs/troubleshooting-input#the-pad-works-but-arrives-as-an-xbox-360-controller-instead-of-a-steam-deck) |
| **Sign-in screen takeover** (Linux) | A stream in Game Mode shows the host's own monitor, or is black when that monitor is off | Join the `punktfunk` group: [gamescope](/docs/gamescope#the-punktfunk-group) |
| **Graphics card for streams** (Linux) | Every picture is copied from one graphics card to the other, which adds delay | [Two graphics cards](/docs/requirements#two-graphics-cards) |
| **Graphics card firmware** (Linux, AMD) | Colors without HDR go out in a smaller range | [Graphics card firmware](/docs/gpu-firmware) |
| **Virtual displays on niri** (Linux) | Devices can't connect | [Install biri](/docs/niri#stock-niri) |
| **Hyprland permissions** (Linux) | Black screen | [Give the host permission](/docs/hyprland#permission-system) |
| **Virtual display driver** (Windows) | Black screen | [Black screen with sound](/docs/troubleshooting-stream#black-screen-with-sound-windows) |
| **Virtual controller driver** (Windows) | Games get no input, or see the wrong controller | Reinstall the host, then connect the controller again |
| **Controller speaker** (Windows) | A DualSense only rumbles, and its speaker is silent | Update Steam, then restart the host. If that doesn't help, run `punktfunk-host pad-endpoint repair` in PowerShell as administrator |
| **Screen recording** (Mac) | No stream can start | [Allow it](/docs/troubleshooting-stream#black-screen-from-a-mac-host) |
| **Input control** (Mac) | Keyboard and mouse do nothing | In **System Settings** → **Privacy & Security** → **Accessibility** (macOS 27: **Device Control and Data Access**), allow Punktfunk Host. Then restart it |
| **Virtual controllers** (Mac) | Games see no controller | Install Punktfunk Host from the [official disk image](/docs/macos-host#install) |
| **Video encoder sharing** (NVIDIA) | Stutter | Close the recorder, or [pause Instant Replay](/docs/troubleshooting-stream#stutter-while-nvidia-instant-replay-is-on-windows) |
| **Outgoing packets** (Windows) | Stutter on every device, also over a cable | [Turn off network throttling](/docs/troubleshooting-stream#windows-refuses-part-of-the-stream) |
| **Competing streaming server** | Devices pair with the other server, or can't connect | [Another streaming host is installed](/docs/troubleshooting-connect#another-streaming-host-sunshine-apollo--is-installed) |
| **Plugin sandbox** | No plugin runs, and the game library is empty | [Plugins can't be sandboxed here](/docs/plugins#plugins-cant-be-sandboxed-here) |
| **Restart pending** | A setting you changed isn't in use yet | Restart Punktfunk from the banner on **Host** |

After you join a group, restart the computer. Signing out isn't enough.

If a check says that the rule `60-punktfunk.rules` is missing, reinstall the Punktfunk package, which
brings it.

## The Linux host service won't start

Run `systemctl --user status punktfunk-host`. If it shows `status=203/EXEC`, an old service file in
your home folder hides the one that belongs to the package. Remove the old one:

```sh
rm ~/.config/systemd/user/punktfunk-host.service
systemctl --user daemon-reload
systemctl --user restart punktfunk-host
```

For any other failure, `journalctl --user -u punktfunk-host -e` shows the reason.

## No device can reach a Windows host [#windows-firewall]

Windows treats your network as **Public**, and there its firewall blocks every device. Setup opens the
host's ports only on **Private** and **Domain** networks.

Set the network to Private: **Settings** → **Network & internet** → your network → **Network profile
type**. Or run the setup again, which offers the same switch.

If you trust the network but it has to stay Public, run this in PowerShell, opened with **Run as
administrator**:

```powershell
punktfunk-host service install --allow-public-network=on
```

Devices can then stream on Public networks too. The web console still answers only on Private and
Domain networks.

## `nvidia-smi` says it can't communicate with the driver

The NVIDIA driver is installed, but it didn't load. Usually Secure Boot blocks it, because the
computer doesn't trust the driver's key yet. `mokutil --sb-state` says whether Secure Boot is on.

1. Import the key for your system, and choose a password when asked:

   ```sh
   sudo mokutil --import /var/lib/shim-signed/mok/MOK.der    # Ubuntu
   sudo mokutil --import /var/lib/dkms/mok.pub               # Debian
   sudo akmods --force && sudo mokutil --import /etc/pki/akmods/certs/public_key.der   # Fedora
   ```

2. Restart the computer and stay in front of it. On the blue **MOK Manager** screen, choose **Enroll
   MOK** → **Continue** → **Yes**, type that password, then choose **Reboot**.
3. Check that `cat /sys/module/nvidia_drm/parameters/modeset` prints `Y`. If it doesn't, turn this
   driver option on and restart once more:

   ```sh
   echo 'options nvidia-drm modeset=1' | sudo tee /etc/modprobe.d/nvidia-drm.conf
   sudo update-initramfs -u    # Debian, Ubuntu
   sudo dracut --force         # Fedora
   sudo mkinitcpio -P          # Arch
   ```

You can also turn Secure Boot off in the computer's firmware settings instead of steps 1 and 2.

## The Linux app closes at once, or can't use your NVIDIA card [#flatpak-nvidia-driver]

This is about the Flatpak. Flatpak keeps its own copy of the NVIDIA driver, and the copy has to be the
same version as your system's driver. After a system update it can be one version behind. The app
then says it can't use your graphics card, streams slowly, or closes as soon as it opens.

1. Get the matching copy, then open Punktfunk again:

   ```sh
   flatpak update
   ```

2. If that finds nothing new, compare the two versions:

   ```sh
   cat /sys/module/nvidia/version
   flatpak list | grep -i nvidia
   ```

   If your system's version isn't in the list, Flathub doesn't have it yet. A new driver usually
   arrives there within a few days.

## Still stuck?

Collect the logs in one file and tell us: [Report an issue](/docs/report-an-issue). The web console
shows the host's recent log under **Diagnostics** → **Troubleshooting**, with every detail.
