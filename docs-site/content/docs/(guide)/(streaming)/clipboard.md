---
title: Shared clipboard
description: Copy on your device and paste on the host, and back, and drop files onto the stream. The three switches that must be on, what each client moves, and why nothing crosses.
---

Copy on your device and paste on the host, or the other way round, once three switches are on.

## Turn it on

1. **On the host:** in the web console, open **Host → Streaming** and set **Shared
   clipboard** to **Text** or **Text and files**. It applies from the next stream.
2. **For your device:** its [access level](/docs/access-levels) must include **Clipboard**.
   **Full control** does.
3. **In your client, for that host:** turn on the switch below. It is off by default, and each
   saved host has its own.

| Client | Where | Switch |
|---|---|---|
| Mac, iPhone, iPad, Vision Pro, Windows, Linux, Android | Host card ⓘ → **Connection** | **Share clipboard** |
| Controller home (Android TV, Steam Deck) | The host's options → **Host details…** → **Connection** | **Shared clipboard** |

The client reads its switch when a stream starts, so reconnect after changing it. On a Mac,
**Stream → Share Clipboard** (⌃⌥⇧C) turns it on mid-stream and **Stop Sharing Clipboard** turns
it off. The same keys work on an iPad with a keyboard, and the Apple apps also have
**Clipboard sharing** on the [quick-action dial](/docs/shortcuts#the-quick-action-dial).

A `PUNKTFUNK_CLIPBOARD` line in `host.env` overrides step 1 and locks it in the console: see
[Configuration](/docs/configuration).

## What crosses

| Client | Formats |
|---|---|
| Mac, iPhone, iPad, Vision Pro | Text, rich text (RTF), HTML, PNG, JPEG, GIF |
| Windows | Text, PNG |
| Android | Text |
| Linux, Steam Deck | Text, PNG; to the host also HTML, RTF, JPEG, GIF |
| Apple TV | No clipboard |

- **Your copies cross when something pastes.** A copy sends only the list of formats; the bytes
  follow when an app on the other side pastes.
- **A host copy reaches Windows, Linux and Android at once.** Windows and Linux skip one over
  4 MiB. The Apple apps fetch it only when you paste.
- **On Linux, a copy from another app crosses when you switch back to the stream window.** A
  host copy stays on your clipboard while the stream runs; after it ends, only a clipboard
  manager keeps it.
- **Leaving the app on iPhone or iPad** ends the stream. A host copy you haven't pasted, up to
  8 MiB, is brought over first so you can paste it in another app.
- **One transfer is at most 64 MiB.**
- **Passwords stay put.** Neither your client nor the host sends a copy that a password manager
  marks as secret. On Linux, that takes a password manager that marks copies the KDE way, such as
  KeePassXC.
- **Files don't cross by copy and paste yet.** [Drop them onto the stream](#send-files-to-the-host)
  instead.
- **Moonlight has no clipboard.** It exists only in Punktfunk sessions.

A Linux host needs a desktop that offers a clipboard to it: `ext-data-control-v1` (KWin, Sway,
Hyprland, niri, Umbriel and other wlroots compositors) or GNOME's remote-desktop clipboard. A
[gamescope](/docs/gamescope) session keeps one plain-text clipboard, so only text crosses there.
A Windows or Mac host always has one.

## Send files to the host

On Windows, Linux, a Mac and an iPad, drop files or folders onto the stream. They land in the
Downloads folder of the person whose desktop you are streaming, and a line over the stream says
where. On an iPad a picture or video dragged out of another app is sent too.

On an iPhone, an iPad, a Vision Pro or an Android phone or tablet you pick them: open the
[quick-action dial](/docs/shortcuts#the-quick-action-dial), then its centre, and choose
**Send files**.

1. **On the host:** **Shared clipboard** must be **Text and files**.
2. **For your device:** its [access level](/docs/access-levels) must include **Clipboard**.

Your client's **Share clipboard** switch plays no part, because you drop each file yourself.

- **Nothing is replaced.** A name that is taken gets a number: a second `report.pdf` lands as
  `report (1).pdf`. A folder lands as one new folder.
- **There is no size limit.** The host refuses a send that would leave it less than 1 GiB free.
- **A send gives way to the stream.** It uses the part of your connection that the stream leaves
  free, and only some of that on a slow upload, so your input stays quick. A large file over a
  slow upload takes a while.
- **To stop a send,** open the [quick-action dial](/docs/shortcuts#the-quick-action-dial), then
  its centre, and choose **Stop sending files**. On a Mac, **Stream → Stop Sending Files** does
  the same. Files that have arrived stay.
- **A stream that ends stops the send.** Files that have arrived stay, and a file that was cut
  off leaves nothing behind.

When a drop sends nothing, the line over the stream says why.

## Why the toggle does nothing (or is greyed out)

### Nothing crosses in either direction

Work down this list:

| Cause | Fix |
|---|---|
| The host's **Shared clipboard** is **Off** | Step 1 in [Turn it on](#turn-it-on). |
| The console shows **Set by PUNKTFUNK_CLIPBOARD in host.env.** | Change or remove that line, then restart the host ([Configuration](/docs/configuration)). |
| Your client's switch is off for this host, or you changed it while streaming | Step 3, then reconnect. |
| Your device's access level lacks **Clipboard** | Step 2. |
| You're on an Apple TV | tvOS gives apps no clipboard. |
| The host's desktop has no clipboard (none of the protocols above) | The host log says `clipboard backend unavailable`. Stream another desktop session instead. |
| A picture doesn't cross in a gamescope session | gamescope's clipboard holds text only. |

The host logs a `clipboard control` line for each stream with what it decided. See
[Troubleshooting](/docs/troubleshooting) for where the log is.

### **Share Clipboard** is greyed out on the Mac

You aren't streaming, the host's **Shared clipboard** is **Off**, or your device's access level
lacks **Clipboard**.

### A copied password doesn't arrive

That is intended: a copy that a password manager marks as secret doesn't cross in either
direction.

### An image copied on Windows doesn't arrive on the host

The app put only a bitmap on the clipboard, and the Windows client sends images as PNG. Copy it
from an app that puts PNG on the clipboard.
