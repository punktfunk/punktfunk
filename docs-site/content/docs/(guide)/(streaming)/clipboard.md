---
title: Shared clipboard
description: Copy on your device and paste on the host, and back, send files to the host, and drag files out of it. The three switches that must be on, what each app can copy, and what to check when nothing arrives.
---

Copy on your device and paste on the host, or the other way round, once three switches are on.

## Turn it on

1. **On the host:** in the web console, open **Host → Streaming** and set **Shared
   clipboard** to **Text** or **Text and files**. It applies from the next stream. With
   several [profiles](/docs/profiles), one setting applies to all of them. It starts as the
   owner's. After that, a `PUNKTFUNK_CLIPBOARD` line in the owner's `host.env` no longer changes it.
2. **For your device:** its [access level](/docs/access-levels) must include **Clipboard**.
   **Full control** does. **Controller only** and **View only** don't. To change it, open the
   web console's **Devices** page and use the device's **Edit access**.
3. **In the app, for that host:** turn on the switch below. It is off by default, and each
   saved host has its own.

| App | Where | Switch |
|---|---|---|
| Mac, iPhone, iPad, Vision Pro, Windows, Linux, Android | Host card ⓘ → **Connection** | **Share clipboard** |
| Controller interface (Android TV, Steam Deck) | The host's options → **Host details…** → **Connection** | **Shared clipboard** |

The app reads its switch when a stream starts, so reconnect after you change it. On a Mac you can
also change it while you stream: **Stream → Share Clipboard** (⌃⌥⇧C) turns it on and **Stop Sharing
Clipboard** turns it off. The same keys work on an iPad with a keyboard, and the Apple apps also
have **Clipboard sharing** in the [quick actions](/docs/shortcuts#the-quick-action-dial).

## What you can copy

| App | Formats |
|---|---|
| Mac, iPhone, iPad, Vision Pro | Text, rich text (RTF), HTML, PNG, JPEG, GIF |
| Windows | Text, PNG |
| Android | Text |
| Linux, Steam Deck | Text, PNG; to the host also HTML, RTF, JPEG, GIF |
| Apple TV | No clipboard |

- **Files:** copied files paste between some devices and hosts: see
  [Copy and paste files](#copy-and-paste-files). From any other device,
  [send them to the host](#send-files-to-the-host). On a Mac you can also
  [drag files out of the host](#drag-files-out-of-the-host).
- **Size:** one copy of text or a picture is at most 64 MiB. The Windows and Linux apps leave out
  anything over 4 MiB that you copy on the host. Files have no limit.
- **Passwords:** a copy that a password manager marks as secret is never sent, in either
  direction. On Linux, the password manager must mark it the KDE way, as KeePassXC does.
- **Moonlight** has no clipboard. Only the Punktfunk apps do.

What you copy on your device is sent when an app on the host pastes it. What you copy on the host
reaches a Mac when you paste it there, and every other device right away. On some platforms there
is more to know:

- **Linux:** a copy you make in another app is offered to the host once you switch back to the stream
  window. A copy from the host stays on your clipboard while the stream runs. After that, only a
  clipboard manager keeps it.
- **Mac, iPhone and iPad:** what you copied on the host stays on your clipboard when you end the
  stream, for example because you leave the app. You can then paste it in another app. Copied files
  don't stay.
- **Mac, iPhone and iPad:** what you copied on your device before the stream is ready to paste on the
  host once the stream starts. It replaces what the host's clipboard held.

On the host, Windows and macOS always have a clipboard to share. A Linux host shares the one of KDE
Plasma, GNOME, Sway, Hyprland, niri, Umbriel and other wlroots desktops. A
[gamescope](/docs/gamescope) screen, the kind Steam's Game Mode runs in, holds plain text only.

## Send files to the host

On Windows, Linux, a Mac and an iPad, drop files or folders onto the stream. They land in the
Downloads folder of the person whose desktop you are streaming, and a line over the stream says
where. On an iPad, a picture or video that you drag out of another app is sent too.

On an iPhone, an iPad, an Apple Vision Pro and an Android phone or tablet, you pick them: open
[quick actions](/docs/shortcuts#the-quick-action-dial), choose the button in the middle, then
**Send files**.

Two things must be on:

1. **On the host:** **Shared clipboard** is set to **Text and files**.
2. **For your device:** its [access level](/docs/access-levels) includes **Clipboard**.

The app's own clipboard switch plays no part, because you choose each file yourself.

- **Nothing is replaced.** If a name is taken, the file gets a number: a second `report.pdf`
  lands as `report (1).pdf`. A folder lands as one new folder.
- **Size:** there is no limit. The host refuses files that would leave it less than 1 GiB free.
- **Speed:** the files use the part of your connection that the stream leaves free, and on a slow
  upload only some of that, so your input stays quick. A large file over a slow upload takes a
  while.
- **To stop:** open [quick actions](/docs/shortcuts#the-quick-action-dial), choose the button in
  the middle, then **Stop sending files**. On a Mac, **Stream → Stop Sending Files** does the
  same. Files that have arrived stay.
- **When the stream ends,** the sending stops. Files that have arrived stay, and a file that was
  cut off leaves nothing behind.

If a drop sends nothing, the line over the stream says why.

## Copy and paste files

Copy files or folders in a file manager on one side and paste them in a file manager on the
other.

| Copy on | Paste on |
|---|---|
| Mac | Linux host |
| Linux, Steam Deck | Linux host |
| Linux host | Linux, Steam Deck, Mac |

All three switches of [Turn it on](#turn-it-on) must be on, with the host's **Shared
clipboard** set to **Text and files**.

- **A file is sent when you paste it.** Copying sends only the names. The file manager you paste
  in shows its own progress, and its cancel button stops the transfer.
- **Paste while you stream.** The files are read from where you copied them, so they must still
  be there, and the stream must still be running.
- **Folders** arrive whole, except for links inside them.
- **Speed:** a paste gives way to the stream, as [sending files](#send-files-to-the-host) does.
- **Mac:** turn on one more switch in System Settings before the first paste: see
  [Allow pasting on a Mac](#allow-pasting-on-a-mac).
- **FUSE:** a Linux side you paste on needs the `fuse3` package, which most Linux desktops install.
  Without it, the files' paths arrive as text.
- **A [gamescope](/docs/gamescope) screen** takes no files. Its clipboard holds plain text only.

### Allow pasting on a Mac

macOS keeps files of other apps out of the Finder until you allow the app that brings them. The
first time you copy files on the host, a line over the stream says so. To allow it:

1. Choose **Open System Settings** in that line. Punktfunk is in the list you need only after this.
2. Choose ⓘ beside **File Providers** if the list isn't open yet.
3. Turn on **Punktfunk**.

Until you close System Settings, the Finder's sidebar shows an empty **Punktfunk** folder. macOS lists
no app without one.

Then paste. If you still get the files' paths as text, copy the files on the host again. You do this
once for each Mac. Until then, you can still [drag files out of the host](#drag-files-out-of-the-host).

When you paste in an app other than the Finder, macOS can ask once whether that app may open files
from Punktfunk. Choose **Allow**.

You chose **Don't warn again** and want to allow it now? Turn **Stream → Share Clipboard** off and on
again, then copy files on the host.

## Drag files out of the host

On a Mac, drag files or folders out of a file manager on the host, past the edge of the stream,
and drop them in the Finder or in another app. They are copied to where you drop them.

Three things must be on:

1. **On the host:** **Shared clipboard** is set to **Text and files**.
2. **For your device:** its [access level](/docs/access-levels) includes **Clipboard**.
3. **In the stream:** the mouse is in the **Desktop** [mouse mode](/docs/input#mouse-modes), where
   the pointer leaves the stream freely. **⌃⌥⇧M** switches to it.

The app's own clipboard switch plays no part, because you choose each file yourself.

- **The host** must run KDE Plasma, Sway, Hyprland, niri or another wlroots desktop. On GNOME, on
  a [gamescope](/docs/gamescope) screen, on Windows and on a Mac host, nothing happens at the edge.
- **A file is copied when you drop it.** A line over the stream says how far the copy is.
- **Back on the stream,** the drag goes on where you left it, so you can still drop the files on
  the host.
- **To stop:** **Stream → Stop Copying Files**. Or open
  [quick actions](/docs/shortcuts#the-quick-action-dial), choose the button in the middle, then
  **Stop copying files**. A file that was cut off leaves nothing behind.
- **Speed:** a copy gives way to the stream, as [sending files](#send-files-to-the-host) does.
- **Drag the files while you stream.** They are read from the host when you drop them, so the
  stream must still be running.

## The switch does nothing, or is grayed out [#why-the-toggle-does-nothing-or-is-greyed-out]

### Nothing arrives in either direction [#nothing-crosses-in-either-direction]

Work down this list:

| Cause | Fix |
|---|---|
| The host's **Shared clipboard** is **Off** | Step 1 in [Turn it on](#turn-it-on). |
| The web console shows **Set by PUNKTFUNK_CLIPBOARD in host.env.** | Change or remove that line, then restart the host ([Configuration](/docs/configuration)). |
| Your device's access level lacks **Clipboard** | Step 2. |
| The app's switch is off for this host, or you changed it while streaming | Step 3, then reconnect. |
| You're on an Apple TV | tvOS gives apps no clipboard. |
| A picture doesn't arrive from a gamescope screen | gamescope's clipboard holds text only. |
| The host's desktop offers no clipboard | The host log says `clipboard backend unavailable`. Stream another desktop instead. |

The host writes a `clipboard control` line for each stream, with what it decided. Where the log is:
[Troubleshooting](/docs/troubleshooting).

### **Share Clipboard** is grayed out on the Mac

You aren't streaming, the host's **Shared clipboard** is **Off**, or your device's access level
lacks **Clipboard**.

### A copied password doesn't arrive

That is on purpose: a copy that a password manager marks as secret is never sent.

### An image copied on Windows doesn't arrive on the host

The app you copied from put only a bitmap on the clipboard, and the Windows app sends images as
PNG. Copy the image from an app that offers PNG.
