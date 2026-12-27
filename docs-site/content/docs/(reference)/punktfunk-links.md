---
title: Punktfunk links
description: Start a stream or a game from a shortcut, a script, a browser or a game launcher with a punktfunk:// link.
---

A `punktfunk://` link opens the Punktfunk app and starts a stream, a game or a host's library. Use one
to put a game on your desktop or home screen, to start it from a script, or to add it to a game
launcher.

The app writes the link for you:

- **To put a host or a game on your desktop or home screen**, [make a shortcut](#make-a-shortcut).
- **To use the link somewhere else**, [copy it](#copy-a-link).
- **To start games from an Android launcher** such as ES-DE, save [launcher files](#launcher-files).

A link works on a device that is [paired](/docs/pairing) with the host. Only an
[invite link](#invite-links) works before that.

## Make a shortcut

| Device | Where | What you get |
|---|---|---|
| Windows | **Create shortcut…** on the host's page or in a game's menu | A shortcut on your Desktop |
| Linux | **Create shortcut…** on the host's page or in a game's details | An entry in your applications menu. The Flatpak shows the link instead, for a launcher you make yourself. |
| Android | **Add to home screen** in a game's **Details…** | A home-screen icon with the game's cover. Android TV has no such shortcuts. |

On Android, press and hold a game in the library to find **Details…**. On an iPhone, iPad or Mac, the
system's **Shortcuts** app has actions from Punktfunk, such as **Connect to Host**, which can also
start a game.

## Copy a link

**Copy link** is in the menu of a host's card and of each game, on Linux, Windows, Mac, iPhone, iPad,
Vision Pro and Android. In the controller interface, press **Y** on a host or a game. TVs don't offer
it.

A game's link starts that game. The link of a [pinned card](/docs/presets-and-links#using-a-preset)
streams with that card's preset.

A copied link opens on this device without asking you first. It names the host by an ID that only this
device knows. On another device, the app goes by the address in the link and asks first.

## Write a link yourself

```text
punktfunk://connect/Living%20Room%20PC
punktfunk://connect/Living%20Room%20PC?launch=steam:570
punktfunk://connect/Living%20Room%20PC?preset=Work&as=Ben
punktfunk://browse/Living%20Room%20PC
```

`connect` starts a stream. `browse` opens the host's library on Linux, Windows and Apple devices.
After it comes the host: its name as the app shows it, or its address. Write a space as `%20`.

| Parameter | What it does |
|---|---|
| `launch` | Starts this game. Find its ID with `punktfunk library <host>`, or at the end of a copied link. |
| `preset` | Streams with this [preset](/docs/presets-and-links), by name or ID. Without it, the host's own preset applies. |
| `as` | Plays as this [profile](/docs/profiles) on the host, for this stream only |
| `host` | The address to use when the app doesn't find the host by its name or ID: `192.168.1.20` or `192.168.1.20:9777` |
| `name` | The host's name in the question the app asks first |
| `fp`, `pq` | The host's two key fingerprints, 64 hex characters each. The app refuses the link if they don't match the host it knows. |

Rules for a script that writes links:

- The host is looked up as an ID, then as a name, then as an address. Capital letters don't matter in
  names. The port is `9777` if you leave it out.
- A link can be 2048 characters long, the host and `launch` 128, `preset`, `as` and `name` 64.
- `launch` takes printable ASCII without spaces, quotes, `\`, `$` or backticks, and can't start with
  `-`.
- If a parameter appears twice, the first one counts. The app ignores parameters it doesn't know.
- `profile` is another name for `preset`.

## What a link can and can't do

A link does what a click on the host's card does, and no more.

- **It asks first if it names the host by name or address.** Any website could have made such a link,
  so the app shows **Open this link?** with the host and the game before it connects. The Android
  app's controller interface doesn't ask. It tells you to open the host from the list.
- **It never pairs by itself.** For a host this device isn't paired with, the app opens its
  [pairing](/docs/pairing) prompt. A link can't carry a PIN.
- **It never ends a stream.** If one is running, the app says **A stream is already running. End it
  first.** On an Apple or Android device, a link to the host you already stream from only brings the
  app to the front. On Linux, a link to another host, or to another
  [profile](/docs/profiles#two-profiles-of-one-host-at-once) of the same host with `as`, streams in a
  second window.
- **It carries no settings.** To choose a resolution or a bitrate, name a preset that has them.
- **It fails when something in it is wrong.** If the preset doesn't exist, or two hosts have the name,
  the app says so and doesn't connect.

A link to the host on [this same PC](/docs/play-on-this-device) opens its library, because there is
nothing to stream.

## Launcher files

Many Android game launchers, such as ES-DE, start a game by opening a file. Punktfunk can save such a
file for each game:

1. **For every game of a host:** in the library's **⋮** menu, choose **Save launcher files…** and pick
   the folder your launcher reads. In the controller interface, it's under **Host details…** →
   **Connection**. Do it again when the host has new games.

   **For one game:** open its **Details…** and choose **Save launcher file…**.
2. In your launcher, open `.punktfunk` files with this command:

   ```text
   am start -n io.unom.punktfunk/io.unom.punktfunk.MainActivity -a android.intent.action.VIEW -d <file URI>
   ```

A launcher file is a text file with one link in it, so you can also write one yourself.

## From a script

On Linux and Windows, the [`punktfunk` command](/docs/clients#scripting-the-punktfunk-cli) opens a
link:

```bash
punktfunk open --yes 'punktfunk://connect/Desk?preset=Work'
```

`--yes` answers the question that a name or an address brings up. `punktfunk presets list` shows the
presets you can name.

## Invite links

An invite link asks to join a host this device has never seen. You make one in the host's web console:
see [Invite a friend](/docs/friends-over-the-internet#invite-a-friend). It has two forms:

```text
https://punktfunk.unom.io/invite#<code>?server=<address>&pq=<fingerprint>&name=<name>
punktfunk://invite/<code>?server=<address>&pq=<fingerprint>&name=<name>
```

The first opens a web page with a button that opens the app. The browser doesn't send the part after
`#` to any server. The second opens the app directly.

| Part | What it is |
|---|---|
| `<code>` | The invite's secret, 16 letters and digits. Whoever has it can ask to join. |
| `server` | The [invite server](/docs/run-an-invite-server) that connects the two sides. Its port is `9770` if you leave it out. |
| `pq` | The host's key fingerprint. The app connects to no other host. |
| `name` | The host's name on the join screen |

The app always shows the join screen first and sends nothing before your friend chooses **Join**. You
then approve the device on the host
([Join a friend's host](/docs/pairing#join-a-friends-host)). An invite link can't start a game or
choose a preset or a profile. If a part is missing, the app says **That invite link is incomplete. Ask
for it again.**
