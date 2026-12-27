---
title: Keep the host running
description: Start the host when you log in, when the PC starts, or only when you need it.
---

Choose when the host runs, so the PC answers when you want to stream.

## Which setup fits you

| You want to | What to do |
|---|---|
| Log in at a Linux PC, then stream | [Turn the service on once](#a-a-desktop-you-log-into). The guided installer already did. |
| Stream from a Linux PC that is on, with nobody logged in | Turn on [**Reachable without logging in**](/docs/linux-seats) in the console. |
| Stream from a Linux PC without a monitor | [A headless, always-on host](#a-headless-always-on-host) |
| Stream from a Windows PC | Nothing. The host starts with Windows, and you can sign in to Windows from the stream. |
| Stream from a Mac | Turn on **Start at Login** in the menu bar item. The host runs while you are logged in, so set the Mac to log in automatically if nobody is there to do it. |
| Run the host only now and then | [Stop it](#stopping-and-removing). On Windows, also [keep it from starting with Windows](#keep-the-host-from-starting-with-windows). |

## A desktop you log into [#a-a-desktop-you-log-into]

The Linux packages bring a service that belongs to your user. Turn it on once, and the host starts
at every login:

```sh
systemctl --user daemon-reload             # needed on the Bazzite sysext, harmless elsewhere
systemctl --user enable --now punktfunk-host
systemctl --user status punktfunk-host
```

The host finds your desktop by itself, so there is nothing else to set up. Change settings in the
console. If you prefer a file, copy a template to `~/.config/punktfunk/host.env`. The templates are in
`/usr/share/punktfunk/` (`/usr/share/punktfunk-host/` on Debian and Ubuntu), and every setting is in
[Configuration](/docs/configuration). A line in `host.env` locks that setting in the console until you
delete it.

If you built the host yourself, [Build from source](/docs/developers/build-from-source) installs the
service.

### Restart the host with your desktop

After Plasma or GNOME restarts, for example when you log out and back in, a device can still connect
to the host but gets no picture. To fix that for good, make the host restart together with the desktop:

```sh
mkdir -p ~/.config/systemd/user/punktfunk-host.service.d
# /usr/share/punktfunk-host/ on Debian and Ubuntu
cp /usr/share/punktfunk/punktfunk-host-desktop-session.conf \
   ~/.config/systemd/user/punktfunk-host.service.d/desktop-session.conf
systemctl --user daemon-reload
systemctl --user reenable punktfunk-host
systemctl --user restart punktfunk-host
```

On NixOS set `services.punktfunk.host.desktopSession = true;` instead.

Skip this on a PC without a monitor (next section).

It also works on [niri](/docs/niri) and [Umbriel](/docs/umbriel), started with `niri-session` and
`start-umbriel`. It does nothing on sway, or on Hyprland started without uwsm (the Universal Wayland
Session Manager). There, turn the service off with `systemctl --user disable punktfunk-host` and start
it from the desktop's own config file instead:

- sway: `exec systemctl --user start punktfunk-host`
- Hyprland: `exec-once = systemctl --user start punktfunk-host`

## A headless, always-on host

A PC with no monitor and nobody at it needs two things: a host that starts without a login, and a
desktop that comes up when the PC starts.

1. Let your user's services start with the PC. The guided installer's `--linger` does the same:

   ```sh
   sudo loginctl enable-linger "$USER"
   ```

2. Have the desktop come up with the PC:
   - GNOME: [GNOME → Headless session](/docs/gnome#headless-session).
   - KDE Plasma: [KDE → Headless session](/docs/kde#headless-session).
   - Hyprland, sway, niri, Umbriel: let your display manager log you in automatically
     ([Hyprland](/docs/hyprland#headless-session), [sway](/docs/sway#headless-session),
     [niri](/docs/niri#headless-session), [Umbriel](/docs/umbriel#headless-session)).
   - Steam's Game Mode, Bazzite: nothing to set up. The host starts a session for each device
     ([gamescope](/docs/gamescope)).
3. [Turn the host service on](#a-a-desktop-you-log-into), and restart the PC.

## Windows

The installer sets the host up as a Windows service named **Punktfunk Host**. It starts with Windows
and shows the lock screen, the sign-in screen and administrator prompts in the stream, even with
nobody signed in. Keep the PC on a network you trust ([Security](/docs/security)).

The status icon beside the clock starts, stops and restarts it. You can also do that in a PowerShell
opened as administrator:

```powershell
punktfunk-host service status
punktfunk-host service restart
```

The other `service` commands are in [Host CLI](/docs/host-cli#service-windows).

The installer opens the firewall on Private and Domain networks only. If Windows calls your home
network Public, it needs [one more step](/docs/troubleshooting#windows-firewall).

### Keep the host from starting with Windows

1. Open **Services** from the Start menu and double-click **Punktfunk Host**.
2. Set **Startup type** to **Manual** and confirm with **OK**.
3. When you want to stream, open **Punktfunk Host** from the Start menu, or use **Start host** in the
   status icon's menu. **Stop host** ends it again.

While the host is stopped, no device can connect and the web console doesn't open.

Every update, and every run of the installer, sets the service back to **Automatic**. The **Tray
autostart** setting is only about the status icon, not the host.

## Moonlight and browsers [#what-the-unit-starts]

The host answers Punktfunk's own apps right away. Two other kinds of client can't connect until you
turn them on under **Host** in the [web console](/docs/web-console), or in `host.env`:

| Clients | Setting | `host.env` | Linux firewall |
|---|---|---|---|
| [Moonlight](/docs/moonlight) | **GameStream** | `PUNKTFUNK_GAMESTREAM=1` | open the `punktfunk-gamestream` service |
| [Browser client](/docs/browser-client) (preview) | **Browser streaming** | `PUNKTFUNK_WEBTRANSPORT=1` | UDP 9778, in `punktfunk-native` (`PUNKTFUNK_WEBTRANSPORT_PORT` moves it) |

Each takes effect after the host restarts. Moonlight's protocol has weaker encryption, so turn it on
only on a network you trust ([Security](/docs/security)).

`host.env` is in `~/.config/punktfunk` on Linux and macOS, and in `%ProgramData%\punktfunk` on
Windows.

## Check that it works [#verifying]

Restart the PC, then look at the host list in the app on another device. If the host is there and
online, you're done. From a Linux or Windows PC with the app, you can also ask in a terminal:

```sh
punktfunk reachable 192.168.1.50   # exit 0 = the host answered, 2 = it didn't
punktfunk hosts list --probe       # every saved host, online or offline
```

If there is no answer, look on the host: `journalctl --user -u punktfunk-host` on Linux, or
`punktfunk-host service status` on Windows. More help:
[Finding the host and pairing](/docs/troubleshooting-connect).

## GPU scheduling priority

This part is for Linux, and you need it only when a demanding game makes the stream slow or KDE
streams stop working.

The host shares the graphics card with your game, so it asks the driver to do its own work first. On
Linux that takes a permission called `CAP_SYS_NICE`. Every install gives it to a small helper program,
`punktfunk-encode-worker`, and never to `punktfunk-host` itself.

**Never give `punktfunk-host` a capability** yourself, with `setcap`, a systemd
`AmbientCapabilities=` line or a NixOS `security.wrappers` entry. KDE then refuses the host, every KDE
stream stays without a picture, and the host log says:

```
KWin does not expose zkde_screencast_unstable_v1 to this client
```

Check both programs:

```sh
getcap /usr/bin/punktfunk-host              # should print nothing
getcap /usr/bin/punktfunk-encode-worker     # /usr/bin/punktfunk-encode-worker cap_sys_nice=ep
sudo setcap -r /usr/bin/punktfunk-host      # clears it; then restart the host
```

On the Bazzite image `/usr` is read-only: run `sudo punktfunk-sysext update` instead. On NixOS the
module wraps the worker for you.

Without the permission the stream still runs, but a game that uses the whole graphics card adds
milliseconds to every frame. The host log then says `VkBridge queue at default GPU priority`. To turn
the priority off yourself, set `PYROWAVE_QUEUE_PRIORITY=off` and `PUNKTFUNK_ENCODE_WORKER=off`
([Configuration](/docs/configuration#advanced-performance-tuning)).

## Stopping and removing

| Host | Stop it for now | Keep it off |
|---|---|---|
| Linux | `systemctl --user stop punktfunk-host`, until the next login | `systemctl --user disable --now punktfunk-host` |
| Windows | **Stop host** in the status icon's menu, or `punktfunk-host service stop` as administrator, until Windows starts again | [Set the service to Manual](#keep-the-host-from-starting-with-windows) |
| macOS | **Quit Punktfunk Host** in the menu bar item, until the next login | Turn **Start at Login** off, then quit |

Your settings and paired devices stay. To remove the host, see [Uninstall](/docs/uninstall).
