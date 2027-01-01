#!/usr/bin/env python3
"""Check that a capture that attaches again gets a frame of a window that stands still.

Maps a window that never draws after its first picture. Then a reader takes one frame from the
capture node and leaves, several times over. Prints FAIL when a reader gets no frame.

Needs python-xlib, pw-dump and GStreamer's pipewiresrc. Run it as the child of a headless gamescope
and read its last line: gamescope does not pass its child's exit status on.

Usage: punktfunk-gamescope --backend headless -W 1280 -H 720 -- check-capture-reattach.py
"""

import json
import os
import subprocess
import time

from Xlib import X, display

READERS = 5
# The host waits this long for the first frame of a display it kept.
FRAME_SECONDS = 2.5


def still_window(d):
    """Map a full-screen window of one color; returns it."""
    screen = d.screen()
    size = screen.root.get_geometry()
    window = screen.root.create_window(
        0, 0, size.width, size.height, 0, screen.root_depth, X.InputOutput, X.CopyFromParent,
        background_pixel=screen.white_pixel,
    )
    window.map()
    d.sync()
    return window


def ancestors():
    pid = os.getpid()
    while pid > 1:
        yield pid
        with open(f"/proc/{pid}/stat") as stat:
            pid = int(stat.read().rsplit(")", 1)[1].split()[1])


def capture_node():
    """The capture node of the gamescope this runs under."""
    props = {o["id"]: (o.get("info") or {}).get("props") or {}
             for o in json.loads(subprocess.check_output(["pw-dump"]))}
    ours = set(ancestors())
    return next(i for i, p in props.items() if p.get("node.name") == "gamescope-capture"
                and props[p["client.id"]].get("application.process.id") in ours)


def first_frame(node):
    """Seconds until a new reader of `node` holds one frame, or None. A reader that breaks raises."""
    start = time.monotonic()
    try:
        subprocess.run(
            ["gst-launch-1.0", "-q", "pipewiresrc", f"path={node}", "num-buffers=1", "!",
             "video/x-raw", "!", "fakesink", "sync=false", "enable-last-sample=false"],
            check=True, timeout=FRAME_SECONDS)
    except subprocess.TimeoutExpired:
        return None
    return time.monotonic() - start


def main():
    d = display.Display()
    window = still_window(d)
    time.sleep(2)
    node = capture_node()
    missed = 0
    for n in range(1, READERS + 1):
        took = first_frame(node)
        missed += took is None
        print(f"reader {n}: " + ("no frame" if took is None else f"a frame after {took:.2f} s"))
        time.sleep(0.5)
    window.destroy()
    print(f"FAIL: {missed} of {READERS} readers got no frame" if missed else "ok")


if __name__ == "__main__":
    main()
