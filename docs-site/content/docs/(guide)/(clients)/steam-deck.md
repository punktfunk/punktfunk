---
title: Steam Deck (Decky)
description: Install the Punktfunk Decky plugin to find, pair with and stream from hosts in the Steam Deck's Gaming Mode, without switching to Desktop Mode.
---

The Decky plugin adds a **Punktfunk** panel to the Quick Access Menu (the `…` button), so you can
find a host, pair and stream without leaving Gaming Mode.

The plugin launches the [Linux app](/docs/clients#linux-desktop-client-gtk4) and uses its settings.
In Desktop Mode, run the app directly. Both share one identity and one list of hosts.

## Before you start

1. Install [Decky Loader](https://decky.xyz/).
2. Install the Punktfunk client, in Desktop Mode:

   ```sh
   flatpak install --user https://flatpak.unom.io/io.unom.punktfunk.flatpakref
   ```

   A native `punktfunk-client` (a sysext, a distro package, your own build) works too. With both
   installed the Flatpak wins; set `PF_DECKY_CLIENT=native` in the plugin's environment to change
   that. The client must be v0.22.0 or newer.
3. Run a [Punktfunk host](/docs/install) on your network.

## Install the plugin

1. Open the Quick Access Menu → the **plug** icon (Decky) → the **gear** → turn on **Developer
   Mode**.
2. Open the **Developer** tab and choose **Install Plugin from URL**.
3. Paste `https://unom.io/pf-decky` and confirm.

The **Punktfunk** panel appears right away. That link is the stable channel. For canary builds,
paste `https://unom.io/pf-decky-canary` instead. To pin a version, see
[Release Channels](/docs/channels).

## Use it

Open the **Punktfunk** panel from the Quick Access Menu. From the top, it shows a waiting update,
the running stream, your hosts, then **Punktfunk**, **Games in Steam**, **Troubleshooting** and
**About**.

- **Hosts** lists the hosts this Deck can stream, one row each. Tap a host to stream it
  fullscreen. A sleeping host is [woken](/docs/wake-on-lan) first once the client knows its MAC
  address; its row then reads **Offline · wakes on connect**. A host that runs on this Deck opens
  the console instead: its games [play on the Deck](/docs/play-on-this-device), with no stream.
- **▾** beside a host opens its menu; the **☰** button does the same while the host is selected.
  When the host has two or more profiles, pick one to stream as that profile this time only; a
  check marks the profile this Deck usually plays as. Pick a pinned
  [preset](/docs/presets-and-links) to stream with it. While the host sleeps, the menu offers
  **Wake host**; while it's on, it offers the [host power](/docs/host-power) actions this Deck is
  allowed to run. A host with nothing to pick has no ▾. Pin presets in the Punktfunk app; the
  panel only shows them.
- **Screen**, in the same menu while the host is on, picks how this Deck uses the host's
  [screens](/docs/client-settings#screen) from the next stream on. **Only screen** turns the host's
  monitors off while you stream. **Main screen** leaves them on and opens apps on the Deck.
  **Second screen** makes the Deck one more screen beside them. Under **Show a monitor**, pick a
  monitor to stream what it shows. A check marks what the next stream gets. Picking needs
  **Choose its screen** in this Deck's [access](/docs/access-levels#individual-grants). Without it,
  or when the host's settings file or the host's preset picks the screen, the menu shows the
  current pick and says why.
- **Needs access** lists hosts that haven't let this Deck in yet. Tap one and choose **Request
  access** or **Use a PIN instead…**. See [Request access](#request-access), or
  [pair with a PIN](/docs/pairing#pair-with-a-pin). After that, the host moves to **Hosts**.
- **Refresh**, the last row under the hosts, rescans.
- **Open Punktfunk** opens the app's console: add a host by address, pair, browse a host's
  [library](/docs/game-library), and change [settings](/docs/client-settings).

The plugin also puts a **Punktfunk** entry in your Steam library. It opens the same console.

### Request access

Tap the host under **Needs access** → **Request access**. The sheet waits until someone approves
the Deck in the host's [web console](/docs/web-console), then the host moves to **Hosts**. With no
approval in about three minutes it gives up. A host that takes new devices without approval offers
**Connect** instead, which streams right away.

The host must be advertising on your network. A host you added by address offers the PIN only.

### Stream from Steam's Play button

On a game's page, press **▾** beside **Play**. Hosts with that game in their library are listed
with a small Punktfunk mark. Pick one and **Play** becomes **Stream**, even when the game isn't
installed on the Deck. Pick **This device** to hand the button back to Steam. The panel's
**Punktfunk in Steam's Play menu** switch turns this off. A host that runs on this Deck isn't
listed.

### Controls while streaming

While a stream runs, the panel opens with a **Streaming** section.

- **Leave:** hold [L1 + R1 + Start + Select](/docs/shortcuts#leaving-with-a-controller) for a
  second, quit the game from the Steam overlay, or tap **Stop** under **Streaming**. Change the
  button combination under **Open Punktfunk → Settings → Input → Shortcuts**.
- **The Steam and `…` buttons open the Deck's own menus.** To press them on the host,
  [hold **Select**](/docs/shortcuts#the-guide-button-xbox--ps--steam-and-quick-access), or tap
  **Steam menu on host** or **Quick access on host** under **Streaming**. To send them raw instead,
  set **Open Punktfunk → Settings → Controllers → Guide button** to **Send to host** (turn on
  **Show advanced** first).
- **End game:** a stream started from a game's page adds **End game** to **Streaming**. It closes
  the game on the host, then the stream.
- **Steam Input.** The host always gets the full Steam Deck controller: paddles, both trackpads
  and gyro. To change a game's controls, use Steam on the host during a stream, so that Steam
  there sees the Deck: send the Steam button to the host as above, then open the game's controller
  settings. On the Deck, every stream uses the **Punktfunk** layout the plugin installs, even when
  the overlay shows the game's name. That layout sends the touchscreen as real touch. With a
  different layout, touch stops working, and any key or mouse binding in that layout reaches the
  host on top of the controller. A Steam Controller connected to the Deck gets a gamepad-only
  layout. Other handhelds running SteamOS, such as a Legion Go or ROG Ally, get the Punktfunk
  layout too, and a touchpad on one moves the host's mouse.

## Games in Steam

On a Deck that runs its own host, **Games in Steam** puts that host's games into Steam's library,
so Gaming Mode starts them with their own art and controller layout: see
[Play on this device](/docs/play-on-this-device#steams-game-mode). The section shows while the host
runs and Gaming Mode is on screen.

- **One switch per source.** Each launcher or ROM Manager has its own switch, named for it and off
  until you turn it on. Each game from a source that's on gets a Steam entry named for the game,
  with the host's art.
- **Collections.** Each entry is filed in a Steam collection named for its platform, or for its
  source when it has none. A collection of that name you already have is used as it is. The plugin
  deletes only a collection it made, once it is empty.
- **A big source takes minutes.** The plugin adds a few games a second and shows **Updating your
  Steam library**, with the number of games left. It catches up when it loads, when you turn a
  switch on, and when you open the panel more than ten minutes after its last run.
- **Taking them out.** Turning a source off removes its games' entries. A game that leaves the
  host's library keeps its entry until you tap **Remove**, which shows with the count. Nothing else
  leaves Steam.
- **Layouts.** An entry gets no Punktfunk layout. Steam keeps one layout per name, so two games with
  the same name share one. A game with the same name as one you stream shares that stream's
  [layout](#controls-while-streaming), and its row in the section says so.

The host's [library](/docs/game-library#hide-games) hides these entries, so each game shows once.

## Updating

When the plugin or the client has an update, the panel shows **Update Punktfunk** at the top. Tap
it; nothing leaves Gaming Mode. A client the plugin can't update (a sysext, a nix profile, a source
build) shows the update command instead. To check right away, tap **About → Check for updates**.
The client's own controller interface shows its update as a command in Gaming Mode, so the panel's
button is where you install it.

The plugin follows the [channel](/docs/channels) you installed it from. If the button never
appears, install the plugin from the same URL again; Decky replaces it in place.

## Troubleshooting

For host-side problems, start at [Troubleshooting](/docs/troubleshooting).

### The panel says "Update the Punktfunk app"

The client is older than v0.22.0. Tap **Update Punktfunk** in the panel, or update it in Desktop
Mode.

### The panel says "Punktfunk isn’t installed"

The plugin found no client on the Deck. [Install the Flatpak](#before-you-start) in Desktop Mode.

### No hosts listed

The host isn't reachable over mDNS. Check that it runs on the same network and tap **Refresh**. For
a VPN or another subnet, add it by address in **Open Punktfunk**.

### Pairing fails

The PIN was wrong or had expired. Click **Pair a device** in the host's web console again and
retry, or use **Request access**.

### Request access isn't offered

The host isn't advertising on this network. Use the PIN.

### Punktfunk returns to Play within a second

Steam ran it through Proton. Once an entry has had a compatibility tool set, even back to
**Default**, Steam runs it with its default Proton until Steam restarts. Update the plugin: it
replaces its own entries when that happens. For an entry you added yourself, set its
compatibility tool to **Default**, then restart Steam.

### The stream launches but doesn't take focus

Start it from the panel, not by launching the client yourself.

### Grips, trackpads or gyro don't reach the host

When the stream says so, the client couldn't read the Deck's controls directly and plays through
Steam's virtual controller, which has none of them. Restart the stream. If it says so again,
[send the logs](/docs/report-an-issue).

Without that message the host gets them, and the game needs bindings: open its controller settings
in Steam on the host. **Test controller**, in the menu of the Deck's card under **Controllers** in
**Open Punktfunk**, shows what the Deck itself sends.

### A host is missing from a game's ▾ menu

The host must be paired and online, and have the game in its library as a Steam title. Open the
panel once to rescan, then reopen the game page. Check that **Punktfunk in Steam's Play menu** is
on.

### Play stays green after picking a host

Reopen the game page.

### Hidden entries named after games pile up

Each game streamed from its page has one. Panel → **Troubleshooting** → **Remove game shortcuts**.

### The stream is stuck, black or won't close

Panel → **Troubleshooting** → **Force-stop**, then start it again. While the panel shows
**Streaming**, its **Stop** does the same.

### A game added to Steam stops at once

It starts through the host on this Deck, which must be running:
`systemctl --user start punktfunk-host`.

### The Games in Steam section is missing

It shows only while the host on this Deck runs and Gaming Mode is on screen. Start the host, then
reopen the panel.

### The Punktfunk library entry is gone

Panel → **Troubleshooting** → **Recreate library shortcut**.

## Uninstalling

1. Under **Games in Steam**, turn every source off, and tap **Remove** if it shows.
2. Tap **Troubleshooting → Remove game shortcuts**.
3. Remove the plugin: Quick Access Menu → **plug** icon → **gear** → **Plugins** →
   **Punktfunk** → **Uninstall**.
4. Remove the two non-Steam entries named **Punktfunk** (one is hidden): in your library, **Manage
   → Remove non-Steam game from your library**.
5. To remove the client too, in Desktop Mode:

   ```sh
   flatpak uninstall --user --delete-data io.unom.punktfunk
   ```

   Delete `~/.config/punktfunk` as well to forget this Deck's identity and saved hosts.
6. On the host, [unpair the Deck](/docs/pairing#managing-paired-devices).

The Steam Input templates stay behind in `~/.local/share/Steam/controller_base/templates/`, as
`punktfunk.vdf` and the other `punktfunk_*.vdf` files; delete them if you like.

The plugin source is [`clients/decky`](https://git.unom.io/unom/punktfunk/src/branch/main/clients/decky/README.md).
