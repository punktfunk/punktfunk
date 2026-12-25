---
title: Presets and links
description: How settings presets override your client defaults per host, per game or per connect, and how punktfunk:// links start a stream from a shortcut, a script or a browser.
---

A settings preset is a named set of stream settings that you use for a host, a game or a single
connect. A `punktfunk://` link starts a stream with a host you have already set up, from a
shortcut, a script or a browser, or [joins a friend's host](#invite-links). Both belong to the
Punktfunk apps, not to the host's web console.

## What a preset is

A preset stores only the settings you change in it. Every other setting follows your **Default
settings**, including changes you make there later. Once you change a setting in a preset, the
preset keeps its own value, even if that value matches the default. The setting's **Reset** makes it
follow the default again.

Presets stay on the device where you made them; nothing syncs them. The Linux app keeps them in
`~/.config/punktfunk/client-presets.json` (the Flatpak in
`~/.var/app/io.unom.punktfunk/config/punktfunk/`), the Windows app in
`%APPDATA%\punktfunk\client-presets.json`, and the Apple and Android apps in their own storage.

## Creating and editing one

1. Open **Settings** and choose **New preset…** from the preset switcher at the top. On Windows,
   Mac, iPhone, iPad and Vision Pro, choose **New preset** → **Empty**.
2. Name it and pick a colour. The colour marks the preset on host cards and in the stream overlay.
3. Change the settings you want. A changed setting shows a marker and **Reset**.

| App | Switcher | Rename, duplicate, delete |
|---|---|---|
| Linux | **Editing** row | Buttons on the row below the switcher |
| Windows | **Editing** row | **Edit** followed by the preset's name, in the switcher |
| iPhone, iPad, Vision Pro, Apple TV | **Editing** row | In the switcher's menu, or under the preset in the **Editing** pane on Apple TV |
| Mac | Menu at the top of the settings window | The same menu |
| Android | Row of chips | Tap the selected chip again |
| Controller interface | **Settings** → **Presets** → **New preset…** | Pick a preset: **Edit settings…**, **Rename…**, **Delete preset** |

Next to **Empty**, every app but the Apple TV one offers **Second screen**. It makes a preset that
sets only the [host screen](/docs/client-settings#host-screen-in-a-preset).

On Windows, **Empty** creates *Preset 1* and opens it so you can rename it. Two presets can't share a
name, whatever the case. In the controller interface, a changed setting shows a dot, and **X** puts
it back to the default.

## What a preset can't change

Settings that describe this device rather than the stream don't show in a preset. The list is on
[Client settings](/docs/client-settings#settings-that-are-facts-about-your-device).

## Using a preset

- **Bind it to a host.** Set **Connect with** on the host page (Linux, Windows, Apple) or
  **Preset** on the host page (Android). In the controller interface, use **Default preset…** in
  **Host details…**. A plain click on the host's card then uses that preset.
- **Bind it to a game.** Set **Always stream with** in the game's details (Linux, Windows, Mac,
  iPhone, iPad, Vision Pro). In the controller interface, press **Y** on a game, then choose
  **Details…** → **Settings preset…**.
  Launching that game uses this preset instead of the host's.
- **Use it once.** In the host card's menu, choose **Connect with** (on Android, **Connect with:
  …**). **Default settings** there streams without the host's preset.
- **Pin it as a card.** A pinned preset gets its own card next to the host. Pin it on the host page
  (Linux, Windows, Apple, Android), or with **Pin to hosts…** under **Settings → Presets** in the
  controller interface. Unpinning changes neither the preset nor the host.

The active preset's name shows in the [stats overlay](/docs/stats).

A host can set a game's resolution, refresh rate, HDR and controller for every device
([Stream settings for a game](/docs/game-library#stream-settings-for-a-game)). When you launch that
game, the host's values win over your preset, as far as this device's screen allows, and your
preset fills in everything the host leaves alone. The game's launch screen or details then show
what the host set, such as **Host: 1080p60 DualSense**. The stats overlay adds **set by the host
for this game**, and in the controller interface a setting the host decides shows a note such as
**Set by Couch PC for Hades: 1080p**.

When you delete a preset, the app tells you how many hosts and pinned cards use it. Those hosts go
back to your **Default settings**, and those pinned cards disappear. Nothing fails to connect.

## `punktfunk://` links

A link starts a stream on a host this device already trusts:

```text
punktfunk://connect/<host-ref>[?fp=<64-hex>][&pq=<64-hex>][&host=<addr[:port]>][&launch=<id>][&preset=<ref>][&as=<profile>][&name=<label>]
```

`<host-ref>` is a saved host's record id, its name (ignoring case), or `addr[:port]`, tried in that
order. A name that matches two hosts is refused.

| Parameter | Means |
|---|---|
| `fp` | The host certificate fingerprint the link expects, 64 hex characters |
| `pq` | The host's post-quantum certificate fingerprint the link expects, 64 hex characters |
| `host` | `addr[:port]` to use when `<host-ref>` no longer matches; the port defaults to `9777` |
| `launch` | A [library](/docs/game-library) id such as `steam:570`, launched when the stream starts |
| `preset` | A preset by id or unique name, for this connect only. `profile` is another name for it. |
| `as` | A host profile, by id or name, to play as for this connect only. Your saved choice stays. |
| `name` | A label shown in the confirmation. It is never trusted. |

Scheme and route ignore case, unknown parameters are ignored, and when a parameter repeats, its
first value wins. Limits: 2048 characters for the URL, 128 for `<host-ref>` and `launch`, 64 for
`preset`, `as` and `name`. `launch` must be printable ASCII without spaces, quotes, `\`, `$` or
backticks, and must not start with `-`.

`browse` takes the same form and opens the host's game library instead. The Apple, Linux and Windows
apps handle it, and Apple's library widget and **Open Game Library** shortcut use it. The Android
app shows a notice.

```text
punktfunk://connect/Living%20Room%20PC
punktfunk://connect/Living%20Room%20PC?launch=steam:570
punktfunk://connect/Living%20Room%20PC?preset=Work
```

These name the host by its label, so each one asks first. **Copy link** writes the record id
instead, which opens in one click.

## Invite links

An invite link asks to join a host this device has never seen. The host's console makes it
([Invite a friend](/docs/friends-over-the-internet#invite-a-friend)), in two forms:

```text
punktfunk://invite/<code>?server=<addr[:port]>&pq=<64-hex>&name=<label>
https://punktfunk.unom.io/invite#<code>?server=<addr[:port]>&pq=<64-hex>&name=<label>
```

The first opens the app. The second opens a web page with a button that opens the app; a browser
keeps the part after `#` to itself and sends it to no server.

| Part | Means |
|---|---|
| `<code>` | The invite's secret, 16 letters and digits. Whoever has it can ask to join. |
| `server` | The invite server that introduces the device to the host; the port defaults to `9770` |
| `pq` | The host's post-quantum certificate fingerprint. The app connects to no other host. |
| `name` | The host's name on the join screen. It is never trusted. |

An `invite` link differs from the links above in what it may do:

- It always opens the join screen first, and nothing is sent before you choose **Join**.
- It never lets a device in by itself. The person who made the invite approves each new
  device ([Join a friend's host](/docs/pairing#join-a-friends-host)).
- A link that lost a part is refused: "That invite link is incomplete. Ask for it again."
- It carries no game, no preset and no profile. The app ignores those parameters.

## What a link can and can't do

A `connect` or `browse` link can do what clicking a card you already have does, and no more. These
rules are for those two; [an `invite` link](#invite-links) has its own.

- It carries references, never values: no resolution, bitrate or codec parameters.
- It can't pair. `punktfunk://pair/…` is refused too; [pairing](/docs/pairing) stays manual.
- Only the record id connects without asking. A name or an address, including `host=`, shows **Open
  this link?** first, naming the host and the game.
- It never connects to a host you haven't paired. With an address, the app opens its pairing prompt,
  filled in with the address and any `fp`. Without an address, the link is refused.
- An `fp` or `pq` that doesn't match the fingerprint pinned for the host is refused.
- A `preset` that matches no preset, or two, is refused before anything connects. Without
  `preset`, the host's own preset applies.
- A link never ends a running session; the app asks you to end it first. On Apple and Android, a
  link to the host you're already streaming brings the app to the front. On Linux, a link whose `as=`
  names a [free profile](/docs/profiles#two-profiles-of-one-host-at-once) streams beside it.

## Getting a link, and making a shortcut

**Copy link** is in the host card's menu on Linux, Windows, Mac, iPhone, iPad, Vision Pro and
Android. In the controller interface, press **Y** on a host; TVs don't offer it. A game in the
library has **Copy link** too, which adds its `launch=`, and a pinned card's link carries its
preset. A copied link carries the record id, `host=` and, once the host is pinned, `fp=`, so it
still finds the host after an address change or a reinstall.

**Create shortcut…** (Linux, Windows) and **Add to home screen** (Android) make a launcher:

- **Linux**: a desktop entry in `~/.local/share/applications/`, from the host page or a game's
  details. Under Flatpak, the app shows the URL for you to place yourself.
- **Windows**: a shortcut on your Desktop that starts the Punktfunk app with the link, from the host
  page or a game's menu.
- **Android**: a home-screen shortcut with the game's cover, from a game's **Details…** (long-press
  the game in the library, or open its card in the controller interface). Android TV launchers
  don't take shortcuts.

## Starting a game from a frontend

On Android, a game frontend that lists a folder of files can start a game through a `.punktfunk`
launcher file.

1. Save the files into the folder the frontend scans:
   - **Every game of a host:** choose **Save launcher files…** from the library's **⋮** menu, or
     from the host's **Details → Connection** in the controller interface, then pick the folder.
     Run it again after the host gains games: it replaces the files it saved before.
   - **One game:** open its **Details…** (long-press it in the library, or open its card in the
     controller interface) and choose **Save launcher file…**.
2. Have the frontend open `.punktfunk` files with this activity and the file's URI:

   ```text
   am start -n io.unom.punktfunk/io.unom.punktfunk.MainActivity -a android.intent.action.VIEW -d <file URI>
   ```

A launcher file is the game's link on one line, as **Copy link** gives it, so you can also write one
in a text editor. The rules above apply: a link to a host you haven't paired asks you to pair first.

From a script, use the [`punktfunk` command](/docs/clients#scripting-the-punktfunk-cli):

```bash
punktfunk presets list
punktfunk open --yes 'punktfunk://connect/Desk?preset=Work'
```

`--yes` answers the confirmation that a name or an address brings up.
