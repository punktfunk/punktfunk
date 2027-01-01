---
title: Recording a capture for a bug report
description: Record how a stream runs from start to stop in the web console, read the graphs, and attach the file to a bug report.
---

The [stats overlay](/docs/stats) shows only the last second. A capture records the same stream on the
host from start to stop, so a bug report can show where the time went.

In the [web console](/docs/web-console), open **Diagnostics** → **Performance**:

1. Click **Start capture**. It doesn't slow down the stream.
2. Stream until the problem happens. The graphs fill in as you play.
3. Click **Stop and save**. The recording appears under **Recordings** and stays there after the host
   restarts.
4. Click **Download** next to the recording, and attach the `.json` file to your
   [report](/docs/report-an-issue).

On a host with seats, first pick the seat you stream on in the list at the top right. Each seat keeps
its own recordings. A seat is in the list while it is running.

## Read the graphs

**Latency by stage** stacks the time that each stage on the host takes per frame. The dashed line is the
length of one frame at the stream's rate. A single stage that comes near it is too slow for that rate.
The solid line is the host's total, from capture to send. Which stages you see depends on the host and
the app:

| Stream | Stages, in order |
|---|---|
| Punktfunk app, Linux or Mac host | Queue, Capture, Submit, Encode, Send |
| Punktfunk app, Windows host | Pool, Encode, Hand-off, Copy, Send |
| Moonlight | Capture, Encode, Packetize, Send, Send spread. From a Windows host, the Windows stages and Send spread |

On a Windows host, **Pool** and **Encode** happen in the display driver, and **Hand-off** passes the
frame from the driver to the host. A single **Driver** stage replaces the three when the driver doesn't
report them.

The other graphs show the frame rate, the bitrate beside its target, lost and dropped data, and the
round trip to the device. With a Punktfunk app you also see what it costs to pack and encrypt each
frame. The **Encoder** column names the encoder and the graphics card.

Three more graphs show the connection minute by minute: **Packets lost per minute**, **Bitrate per
minute** and **Recovery per minute**. Recovery counts what the device asked for after a loss, and what
the host sent again.

**Delete** removes a recording. The files are on the host in `~/.config/punktfunk/captures/`, on Windows
in `%ProgramData%\punktfunk\captures\`.
