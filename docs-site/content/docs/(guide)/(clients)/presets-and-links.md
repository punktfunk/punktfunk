---
title: Presets
description: Save a set of stream settings in the Punktfunk app under a name, and use it for one host, one game or one stream.
---

A preset is a set of stream settings you save under a name in the Punktfunk app. Use one when you
don't want the same settings everywhere: 4K for one game, a low bitrate on hotel Wi-Fi, or stereo
sound for your headphones.

A preset holds only the settings you change in it. Everything else follows your **Default settings**.

This page is about presets in the app. The presets on the web console's **Displays** page are something
else: they choose [what the host does with its screens](/docs/virtual-displays#pick-a-preset).

## Make a preset [#creating-and-editing-one]

1. Open the app's **Settings** and choose **New preset…**. The table below says where it is.
2. Start from **Empty**. The other choice, **Second screen**, makes this device
   [one more screen beside the host's monitors](/docs/client-settings#host-screen-in-a-preset). The
   Apple TV app doesn't ask.
3. Give it a name and a color. The color marks it on host cards.
4. Change the settings you want. Each one you change shows a marker and **Reset**, which makes it
   follow **Default settings** again.

| App | Where presets are | Rename, duplicate or delete |
|---|---|---|
| Windows | **Editing** row. A new one is under **New preset** there. | **Edit** and the preset's name, in the same menu |
| Mac | Menu at the top of the settings window. A new one is under **New preset** there. | The same menu |
| iPhone, iPad, Vision Pro | **Editing** row. A new one is under **New preset** there. | The same menu |
| Apple TV | **Editing** row | Below the preset in the **Editing** pane |
| Android | Row of chips at the top | Tap the selected chip again |
| Linux | **Editing** row | Buttons below that row |
| [Controller interface](/docs/how-it-works#words-used-here) | **Settings** → **Presets** | Choose the preset. A dot marks each setting it changes, and **X** resets it. |

While a preset is chosen in **Settings**, your changes go into that preset. Choose **Default settings**
to change the defaults again.

Settings about the device itself, such as its speaker or its GPU, are the same for every preset. They
don't show while you edit one:
[the full list](/docs/client-settings#settings-that-are-facts-about-your-device).

## Use a preset [#using-a-preset]

**For one host.** Every stream from that host's card then uses the preset.

| App | Where |
|---|---|
| Linux, Windows, Apple | **Connect with** on the host's page |
| Android | **Preset** on the host's page |
| Controller interface | **Default preset…** in the host's **Host details…** |

**For one game.** First choose where the setting should count:

- **On this device only:** open the game's details in the Linux, Windows, Mac, iPhone, iPad or Vision
  Pro app and set **Always stream with**. In the controller interface, press **Y** on the game, then
  choose **Details…** → **Settings preset…**.
- **On every device:** open the game in the web console's **Library**, then **Launch** → **Stream**
  ([Stream settings for a game](/docs/game-library#stream-settings-for-a-game)).

A preset for a game wins over the host's preset. If you also set the game in the web console, the
host's values win, and your preset decides the rest.

**For one stream.** In the menu of the host's card, choose **Connect with** and the preset. On
Android the row reads **Connect with:** and the preset's name. Choose **Default settings** there to
stream without the host's preset.

**As a card of its own.** Pin the preset, and it gets a card next to the host that always streams with
it. Pin it on the host's page, or in the controller interface with **Settings** → **Presets** → the
preset → **Pin to hosts…**.

The [stats overlay](/docs/stats) shows the name of the preset a stream uses.

## Good to know

- **Presets don't sync.** Make them again on each device.
- **When you delete a preset**, the app says how many hosts, pinned cards and games use it. Those hosts
  go back to **Default settings**, those cards disappear, and those games use their host's
  settings again. The controller interface shows no numbers and only asks you to press again.
- **Two presets can't have the same name**, not even with other capital letters.
- **To open a stream with a preset from a shortcut or a script**, see
  [Punktfunk links](/docs/punktfunk-links).
- **To copy presets by hand:** the Linux app keeps them in
  `~/.config/punktfunk/client-presets.json` (the Flatpak in
  `~/.var/app/io.unom.punktfunk/config/punktfunk/`), the Windows app in
  `%APPDATA%\punktfunk\client-presets.json`.
