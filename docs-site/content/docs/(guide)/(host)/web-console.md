---
title: The Web Console
description: Open the Punktfunk web console, sign in, arm pairing, and find your way around its pages.
---

The web console is where you run your host from a browser: pairing, displays, the game library,
settings, logs and plugins.

> A streaming host is remote control of the machine. Read [Security & Safe Use](/docs/security)
> first, and keep the host on a trusted LAN or VPN.

## Open the console

Browse to **`https://<host-ip>:47992`** and accept the certificate warning once. The certificate
is the host's own self-signed identity.

The guided installer, the Windows installer, the SteamOS script and the Mac's Punktfunk Host app
start the console for you. On a Linux host you installed by hand, enable it as your desktop user:

```sh
systemctl --user enable --now punktfunk-web
```

`Unit not found` means the console package is missing:
[install it](/docs/troubleshooting-startup#systemctl---user-status-punktfunk-web-unit-not-found).

The console answers devices on your local network or a VPN and refuses the internet. To keep it to
the host machine, set `PUNKTFUNK_UI_BIND=127.0.0.1` in `host.env`
([Configuration](/docs/configuration)) and restart the console.

## Two ports, not one

Plugin interfaces are served on **TCP 47993**, a separate origin, so plugin code can't act with
your console login.

- Open **47992 and 47993** on the host's firewall. The packaged `punktfunk-web` firewall profile
  lists both.
- Your browser trusts the certificate per port. The first time you open a plugin, the console
  shows **Trust this plugin's port once**: click **Open in a new tab**, accept the warning, and
  come back.

An empty plugin panel: see
[A plugin's interface doesn't load](/docs/troubleshooting-connect#a-plugins-interface-doesnt-load).

## Login password

The guided installer asks whether to generate a password or use yours. The Windows wizard and the
Mac's Punktfunk Host app show the password on their last setup page. A silent or winget install
shows nothing. To read or reset it, see [Forgot your Password?](/docs/forgot-password).

## Arm pairing

Open **Devices** → **Pair a device**, enter your console password and click **Show PIN**. Type the
4-digit PIN on your [client](/docs/clients). A device that already tried to connect waits under
**Waiting for approval**, and **Approve** pairs it without a PIN. The browser tab's title counts
the devices that wait. [Pairing & Trust](/docs/pairing) covers access levels and removing devices.

## The pages

The sidebar holds six pages, then a **Manage** group. On a phone the bar holds Home, Profiles,
Devices and Library; **More** holds the rest, and a row's buttons fold into its **⋯**. Each page's
address is its place in the sidebar:
**Devices** is `/devices`, **Diagnostics → Performance** is `/diagnostics/performance`.

**Search**, with Ctrl+K or ⌘K, finds pages, games, devices and settings. It also runs what the host
allows right now: end a stream, release kept screens, start or stop a capture, check for an update,
restart Punktfunk, sign out.

While the host restarts, one line above the page says the console can't reach it. The page loads
again by itself when the host is back.

![Home during a stream: the game, the device that plays it, and the stream's resolution, codec and bitrate](/img/console-home.png)

| Page | What you do there |
|---|---|
| **Home** | **This host needs attention**, when something does: health warnings, devices waiting for approval, an audio endpoint that isn't ready. **Now**: one row per session on every desktop, a seat that is starting, a game left running without a stream, and a game played on this PC's own screen ([Play on this device](/docs/play-on-this-device)). **End stream** ends a session; its **⋯** mutes it or changes its [access level](/docs/access-levels) or player number, and **Details** holds the stream's numbers. **Recent streams**: the last five. **Recent activity**: what the host did lately; **Show all** expands it. |
| **Profiles** | Who plays on this host: one card per profile with where it plays and when it last did. Add a profile that shares your desktop or has a desktop of its own. Edit a profile's name and color, change the picture, make it the default, or remove it; removing asks for the console password. On Linux and Windows, **Controllers on this host** [gives a controller plugged into the PC to a profile](/docs/profiles#give-a-controller-plugged-into-the-pc-to-a-profile). |
| **Devices** | One list: devices waiting for approval first, then every paired device with its access, display settings and whether it is streaming. **Pair a device** shows a PIN; with GameStream on, its second step takes a [Moonlight](/docs/moonlight) client's PIN. **Invite a friend**, here and on **Home**, makes a link for [a friend outside your network](/docs/friends-over-the-internet) and leads you through their approval; open invites are listed with the devices that ask to join. A row edits access or display settings, renames a Moonlight device, or unpairs. Approving shows the profile a device asks to play as. |
| **Displays** | What happens to your monitors when a device connects: the map with a ghost of the next device's screen, **Screens** (every monitor and streamed screen, with **Release** on a kept one), the presets, and **Advanced**. With seats on, **Other desktops** lists each seat's desktop. See [Virtual displays](/docs/virtual-displays). |
| **Library** | Turn game sources on or off, add or edit a custom title. **Emulators** says whether an emulator's firmware is there, backs up and restores its saves, and removes one with or without its settings and saves. See [Your game library](/docs/game-library). |
| **Host** | One page. On top, the host's name, version and whether it is current, with **Check for update** and [host power](/docs/host-power) in **⋯**; the address and deep link for a new device; and **Details** (identity, codecs, ports, compositors, audio wiring). Below, the settings, one group per tab, with search across every group and **Advanced** ([Configuration](/docs/configuration#settings-in-the-web-console)): GPU choice is a row of **Video**, what a game's exit and a session's end do are rows of **Session**, and **Seats** holds what every seat shares. [Updates](/docs/updating) unfold when there is one to act on. A setting pinned in `host.env` shows as locked. |
| **Diagnostics** | Three tools for when something is off. **Troubleshooting**: health checks above the live log of the host, your plugins, each running seat and the logs clients sent; **Report a problem** saves one file for a [bug report](/docs/report-an-issue). **Performance**: record a capture and read per-stage latency, throughput and drops, and the link's loss, bitrate and recovery by the minute ([Recording a capture](/docs/stats-capture)). **Controllers**: the controllers the host holds for a live session, lit by what it receives. |
| **Automation** | Run a command or call a webhook when the host does something, for every device or one device, game or profile. See [Events & hooks](/docs/automation). |
| **Plugins** | **Browse**, **Installed** and **Sources**, plus the plugin runner switch. Before an install, a plugin shows its license, the Punktfunk version it needs and when unom reviewed it. See [Plugins](/docs/plugins). |
| **Settings** | Language, appearance, sign out, and which plugin pages get their own sidebar entry. |
