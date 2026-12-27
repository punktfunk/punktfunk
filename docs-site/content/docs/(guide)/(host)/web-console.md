---
title: The web console
description: Open your host's web console from the host or from your phone, sign in, show a pairing PIN, and find the page you need.
---

The web console is your host's own page in a browser. There you let devices in, choose what happens
to your monitors, set up the game library, change settings and install plugins.

> Whoever can stream from a host can control that computer. Read
> [Security & safe use](/docs/security) first, and keep the host on your home network or a VPN.

## Open the console

### On the host itself

| Host | How |
|---|---|
| **Windows** | Right-click the status icon beside the clock and choose **Open web console**. |
| **Linux** | Open **Punktfunk Settings** from the app menu: it signs you in. Or choose **Open web console** in the status icon's menu. GNOME shows that icon only with the AppIndicator extension. |
| **Mac** | Choose **Open Web Console** in the menu bar item. It signs you in. |
| **Any of them** | Open `https://127.0.0.1:47992` in a browser. Don't type `localhost`: on Windows it can fail. |

### From a phone or another computer

This is the way when the host shows no browser, for example a Bazzite or SteamOS PC in Game Mode.
Open **`https://<address>:47992`** with the host's address in place of `<address>`, such as
`https://192.168.1.50:47992`.

You find the address in one of these places:

- The guided Linux installer prints the whole link on its last screen.
- On a Windows host, run `ipconfig` in a terminal and take the **IPv4 Address**.
- On a Linux host, run `ip route get 1.1.1.1` and take the address after `src`.
- On a Mac, open **System Settings** → **Network**, select your connection and click **Details…**.
- Your router's own page lists every device with its address.

Once you are in, the **Host** page shows the **Host address** with **Copy**. **Show QR code** there
gives a code that a phone with the Punktfunk app scans to connect to this host.

### The browser warns about the certificate

This is expected. The host makes its certificate itself, so your browser doesn't know it. Go on once,
and the browser remembers your answer:

| Browser | Click |
|---|---|
| Chrome, Edge | **Advanced**, then the link that continues to the address |
| Firefox | **Advanced**, then **Accept the Risk and Continue** |
| Safari | **Show Details**, then **visit this website** |

### The console doesn't open

- **On the host itself:** the console isn't running. The guided installer, the Windows installer, the
  SteamOS script and the Mac app start it for you. On a Linux host you installed by hand, run this as
  your desktop user:

  ```sh
  systemctl --user enable --now punktfunk-web
  ```

  `Unit not found` means that the console package is missing:
  [install it](/docs/troubleshooting-startup#systemctl---user-status-punktfunk-web-unit-not-found).
- **Only from another device:** the host's firewall blocks port 47992 ([Ports & firewall](/docs/ports)),
  or the console was set to answer only on the host.

The console answers your local network and VPNs such as Tailscale, and refuses the internet. To make
it answer only on the host, set `PUNKTFUNK_UI_BIND=127.0.0.1` in `host.env`
([Configuration](/docs/configuration)) and restart the console.

## Login password

- The guided Linux installer asks whether to generate a password or use yours.
- The Windows installer and the Mac app show the password on the last page of their setup. A silent or
  winget install shows nothing.

A sign-in lasts seven days. The console has no button to change the password. To read it, change it or
replace a lost one, follow [Forgot or change your password](/docs/forgot-password).

## Show a pairing PIN [#arm-pairing]

1. Open **Devices** → **Pair a device**.
2. Enter your console password and click **Show PIN**.
3. Type the four digits into the app on your device.

You don't need a PIN for a device that has already tried to connect. It waits on **Devices** under
**Waiting for approval**, and **Approve** lets it in. [Pair a device](/docs/pairing) covers access
levels and removing devices.

## Find a page or a setting

Press **Ctrl+K** (**⌘K** on a Mac), or choose **Search**, to go straight to a page, a game, a device or
a host setting. Search also does things for you: end a stream, release kept screens, start or stop a
capture, check for an update, restart Punktfunk or sign out. It lists only what the host can do at that
moment.

On a computer, the sidebar lists every page. On a phone, the bar at the bottom holds **Home**,
**Profiles**, **Devices** and **Library**, and **More** holds the rest. The buttons of a row fold into
its **⋯** there.

![Home during a stream: the game, the device that plays it, and the stream's resolution, codec and bitrate](/img/console-home.png)

| Page | What you do there |
|---|---|
| **Home** | See what is streaming, under **Now**, and stop it with **End stream**. The **⋯** beside it mutes the stream or changes its [access level](/docs/access-levels#changing-a-live-session) or player number. **This host needs attention** appears when something is wrong or a device waits for you. |
| **Profiles** | Add the people who play on this host, and choose where each one plays: [Profiles](/docs/profiles). |
| **Devices** | Approve and pair devices, change their access and display settings, or unpair them. **Invite a friend** makes a link for [a friend outside your network](/docs/friends-over-the-internet). |
| **Displays** | Choose what happens to your monitors when a device connects: [Monitors and virtual displays](/docs/virtual-displays). |
| **Library** | Turn game sources on or off, and add or edit games: [Your game library](/docs/game-library). **Emulators** installs emulators and [backs up their saves](/docs/plugin-setup#back-up-emulator-saves). |
| **Host** | See the host's address and version, [update it](/docs/updating), and change its [settings](/docs/configuration#settings-in-the-web-console). The **⋯** beside the host's name holds [host power](/docs/host-power). |
| **Diagnostics** | Find out why something is off. **Troubleshooting** has health checks, the host's log and **Report a problem**, which saves a file for a [bug report](/docs/report-an-issue). **Performance** [records a stream's numbers](/docs/stats-capture). **Controllers** shows the buttons the host receives. |
| **Automation** | Run a command or call a webhook when the host does something: [Events & hooks](/docs/automation). |
| **Plugins** | Install, update and remove [plugins](/docs/plugins). |
| **Settings** | Set the console's language and look, choose which plugins get their own entry in the sidebar, and sign out. |

On **Host**, **Search settings** also finds the advanced settings while **Show advanced** is off, and it
takes a variable name such as `PUNKTFUNK_MAX_FPS`. A setting that `host.env` sets shows as locked.

The browser tab's title counts the devices that wait for you. While the host restarts, a line above the
page says **Can't reach the host right now — trying again**. The page loads again by itself when the
host is back.

## Plugins use a second port [#two-ports-not-one]

A plugin's own page comes from port **47993**, so that a plugin can't act with your console sign-in.
Two things follow from that:

- The host's firewall has to let both **47992 and 47993** through. The packaged `punktfunk-web`
  firewall profile lists both.
- Your browser asks about the certificate again for the new port. The first time you open a plugin,
  the console shows **Trust this plugin's port once**. Click **Open in a new tab**, accept the
  warning, and come back.

If a plugin's page stays empty, see
[A plugin's interface doesn't load](/docs/troubleshooting-connect#a-plugins-interface-doesnt-load).
