---
title: Report an issue
description: Send the app's log to the host, download one file about the stream from the web console, and attach it to a bug report.
---

The web console puts everything about a stream in one file: the host's logs, your device's log and a
record of the bitrate. Attach that file to a bug report.

> **Security problem?** Don't open a public issue. Email **security@punktfunk.com**
> ([SECURITY.md](https://git.unom.io/unom/punktfunk/src/branch/main/SECURITY.md)).

## 1. Make it happen again, and keep the app open [#1-reproduce-it-and-keep-the-app-open]

Most apps keep their log only until you quit them. Send the log before you close the app, and note
roughly when the problem happened.

## 2. Send the app's log to the host [#2-send-the-clients-log-to-the-host]

You don't need a running stream. The host has to be paired and online.

| App | Where |
| --- | --- |
| Linux, Windows, Android, iPhone, iPad, Mac, Apple Vision Pro | The info button on the host card, or **Host details…** in the card's menu → **Send logs to host** |
| Apple TV | Press and hold the host card → **Host details…** → **Send logs to host** |
| LG TV, PlayStation 5, Nintendo Switch, and the [controller interface](/docs/how-it-works#words-used-here) on a Steam Deck, TV or PC | The host's options → **Host details…** → **Logs** → **Send logs to host** |
| Web browser | **Host actions**, the server button at the top of the library → **Send logs to host** |

If sending fails, a firewall probably blocks TCP port 47990 on the host: see [Ports](/docs/ports). You
can also take the log [by hand](#logs-without-the-console).

## 3. Download the file from the web console

1. In the [web console](/docs/web-console), open **Home** and expand the stream under **Recent
   streams**. The list holds the last eight streams since the host started.
2. Choose **Report a problem**. The dialog says whether your device's log has arrived.
3. Choose **Download file**.

For an older stream, or a problem without a stream, choose **Report a problem** under **Diagnostics** →
**Troubleshooting**. That file covers the whole host.

You get a zip file under 10 MB. It holds:

- the host's logs, settings and health checks, and which graphics card it has
- on a host with seats, the log of each seat that is running, or for a stream on a seat, that seat's
  own logs
- a record of the stream's bitrate and why it changed
- the logs your device sent since the stream began
- the system's own log for the time of the stream, on Linux and Windows
- the [performance recording](/docs/stats-capture), if you made one

**The file names your devices, IP addresses and games**, and holds what your own hooks and plugins
print. Punktfunk's passwords, keys and pairing PINs aren't in it.

## 4. File the report

**Open bug form** in the same dialog opens
[improve unom](https://improve.unom.io/p/punktfunk/new?kind=bug), our board for bugs and ideas, with
your versions filled in. You need a free unom account. Attach the file there: only you and the Punktfunk
team can open it. You can also vote for bugs that others reported.

Or post in the `bug-reports` forum on [Discord](https://discord.gg/wzEGg9y45z). Everyone there can open a
file you attach.

The title and text of your report are public either way, on improve unom and on our
[tracker](https://git.unom.io/unom/punktfunk/issues). Leave names and addresses of your computers out of
them.

### What to include

- the versions of the host and the app. The console's **Host** page shows the host's version.
- the host's operating system, desktop and graphics card
- the device you play on, and whether it uses a cable or Wi-Fi
- what you did, what you expected, what happened, and when
- the file from step 3
- for stutter or lag, a [performance recording](/docs/stats-capture)

A problem with only the [PlayStation 5](https://github.com/punktfunk/client-ps5/issues),
[Nintendo Switch](https://github.com/punktfunk/client-switch/issues) or
[LG TV](https://github.com/punktfunk/client-webos/issues) app can also go to that app's own page on
GitHub.

## Logs without the console

| Where | How |
| --- | --- |
| Linux host | `journalctl --user -u punktfunk-host` |
| Windows host | `%ProgramData%\punktfunk\logs\`, in PowerShell opened with **Run as administrator**: `host.log`, `service.log` and `web.log` |
| Mac host | **Open Logs Folder** in the menu bar item: `host.log` |
| Windows app | **Settings** → **About** → **Diagnostics** → **Open log folder** |
| Linux app | Start the app from a terminal. It writes its log there |
| Mac, iPhone, iPad app | Console.app on a Mac. Search for `io.unom.punktfunk` |
| Android app | `adb logcat`, tag `punktfunk` |
| Nintendo Switch app | On the SD card: [Report a problem](/docs/nintendo-switch#report-a-problem) |

These logs hold less detail than the ones that the console and **Send logs to host** collect.
