---
title: Recording a capture for a bug report
description: Record a whole stream run in the web console, read the latency by stage, and attach the file to a bug report.
---

A capture records how a stream performed over a whole run, so a bug report can show where the time
went.

The overlay only shows the last second. To record a whole run, use **Diagnostics** → **Performance** in the
[web console](/docs/web-console):

1. Press **Start capture**. Arming it costs the stream nothing.
2. Reproduce the problem. The live graphs fill in as it runs.
3. Press **Stop and save**. The recording appears under **Recordings** and survives a host restart.

**Latency by stage** stacks the host's stages against a dashed line at one frame for the stream's
rate. A stage near the line is using most of its frame. The stages depend on how the host encodes:

| Path | Stages |
|---|---|
| Native, Linux or Mac host | Queue, Capture, Submit, Encode, Send |
| Native, Windows host | Pool (in the display driver, from the frame's present until its encode starts), Encode, Hand-off (driver to host), Copy, Send. One **Driver** stage replaces the first three when the driver doesn't report them. |
| GameStream (Moonlight clients) | Capture, Encode, Packetize, Send, Send spread; from a Windows host, the Windows stages plus Send spread |

The other graphs show frame rate, bitrate against the encoder's target, drops, the round trip and,
on a native stream, the cost of sealing each frame. The header names the encoder backend and GPU.

**Download** saves a recording as a `.json` file to attach to a report; **Delete** removes it.
Recordings live on the host in `~/.config/punktfunk/captures/`
(`%ProgramData%\punktfunk\captures\` on Windows).
