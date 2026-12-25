---
title: Reporting an Issue
description: Send a client's log to its host, download one file about the stream from the web console, and attach it to a bug report.
---

The web console puts everything about a stream in one file: the host's logs, your device's log and the
bitrate record. Attach it to a bug report.

> **Security problem?** Don't open a public issue — email **security@punktfunk.com**
> ([SECURITY.md](https://git.unom.io/unom/punktfunk/src/branch/main/SECURITY.md)).

## 1. Reproduce it, and keep the app open

The app keeps its log in memory and loses it when you quit. Send the log before you close the app
that saw the problem, and note roughly when it happened.

## 2. Send the client's log to the host

No stream needs to be running.

| Client | Where |
| --- | --- |
| Linux, Windows, Android, iPhone, iPad, Mac, Apple Vision Pro | The info button on the host card, or **Host details…** in the card's menu → **Send logs to host** |
| Apple TV | Press and hold the host card → **Host details…** → **Send logs to host** |
| Console home (Steam Deck Gaming Mode, TV, controller) | The host's options → **Host details…** → **Logs** → **Send logs to host** |

It works only for a **paired** host that is **online**, and sends up to the newest 4096 lines at
debug detail. If the upload fails, the host's management port (TCP 47990) is probably blocked: see
[Ports](/docs/ports), or take the log [by hand](#logs-without-the-console).

## 3. Download the file from the web console

1. In the [web console](/docs/web-console), open **Home** and expand the stream under **Recent
   streams**.
2. Press **Report a problem**. The dialog says whether the device's log has arrived.
3. Press **Download file**.

The host lists the last eight streams since it started. For an older one, or a problem without a
stream, press **Report a problem** under **Diagnostics** → **Troubleshooting**: that file covers the
whole host.

You get `punktfunk-diagnostics-YYYYMMDD-HHMMSS.zip`, under 10 MB, with:

- the host's logs and settings, its health checks and its GPU
- the stream's bitrate record: what every frame cost and why the bitrate moved
- the logs the device sent since the stream began
- on Linux, the gamescope log and the system's log for the time of the stream
- on Windows, the system's errors and warnings for that time
- the [performance recording](/docs/stats#recording-a-capture-for-a-bug-report), if you made one

**It names your devices, IP addresses and games**, and holds what your own hooks and plugins print.
Punktfunk's passwords, keys and pairing PINs stay out of it.

## 4. File the report

**Open bug form** in the same dialog leads to
[improve unom](https://improve.unom.io/p/punktfunk/new?kind=bug), with your versions filled in. You
need a free unom account. Attach the file there: only you and the Punktfunk team can open it. You can
also vote for bugs that hit you too and follow what happens to yours.

Or post in the `bug-reports` forum on [Discord](https://discord.gg/wzEGg9y45z). Everyone there can
open a file you attach.

Either way the title and text of your report are public, on improve unom and on our
[tracker](https://git.unom.io/unom/punktfunk/issues), so keep host names and addresses out of them.
Include:

- host and client versions (the console's **Host** page; the first line of each client log)
- host OS and desktop, GPU, the client device, wired or Wi-Fi
- what you did, what you expected, what happened, and when
- the file from step 3

For stutter or lag, add a [performance recording](/docs/stats#recording-a-capture-for-a-bug-report).

## Logs without the console

| Where | How |
| --- | --- |
| Linux host | `journalctl --user -u punktfunk-host` |
| Windows host | `%ProgramData%\punktfunk\logs\` (`host.log`, `service.log`, `web.log`) from an **elevated** PowerShell |
| Mac host | **Open Logs Folder** in the menu bar item (`~/.config/punktfunk/logs/`, `host.log`) |
| Windows client | **Settings → About → Diagnostics → Open log folder** |
| Mac, iPhone, iPad | Console.app on a Mac, subsystem `io.unom.punktfunk` |
| Android | `adb logcat`, tag `punktfunk` |
| Linux client | Start it from a terminal; it logs there |

These follow `RUST_LOG` (info by default), so they hold less than the uploads above, which keep
debug detail.
