#!/usr/bin/env python3
"""Check that a picture larger than the capture is filtered down, not sampled once per pixel.

Fills the screen with one-pixel stripes three pixels apart, which a capture at half the size cannot
show. A filter as wide as the ratio turns them into an almost even grey; one sample per pixel leaves
dark and bright columns. Prints the spread of one captured row, 0 to 127, and FAIL when it is
too large.

Needs python-xlib, pw-dump and GStreamer's pipewiresrc. Run it as the child of a headless gamescope
whose nested size is twice the output, and read its last line: gamescope does not pass its child's
exit status on.

Usage: punktfunk-gamescope --backend headless -w 2560 -h 1600 -W 1280 -H 800 -- check-capture-downscale.py
"""

import json
import os
import statistics
import subprocess
import tempfile
import threading
import time

from Xlib import X, display

WIDTH, HEIGHT = 1280, 800
FRAMES = 3
# `+pfhdr54` gives 120, Lanczos-3 about 6.
MAX_SPREAD = 40


def stripes(d):
    """Map a full-screen window tiled with one white pixel in three; returns it."""
    screen = d.screen()
    size = screen.root.get_geometry()
    tile = screen.root.create_pixmap(3, 1, screen.root_depth)
    gc = tile.create_gc(foreground=screen.black_pixel)
    tile.fill_rectangle(gc, 0, 0, 3, 1)
    gc.change(foreground=screen.white_pixel)
    tile.fill_rectangle(gc, 0, 0, 1, 1)
    window = screen.root.create_window(
        0, 0, size.width, size.height, 0, screen.root_depth, X.InputOutput, X.CopyFromParent,
        background_pixmap=tile,
    )
    window.map()
    d.sync()
    print(f"window {size.width}x{size.height}, capture {WIDTH}x{HEIGHT}")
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


def main():
    d = display.Display()
    window = stripes(d)
    done = threading.Event()

    def redraw():
        # The capture sends a frame only when the window has drawn one.
        while not done.wait(0.05):
            window.clear_area(0, 0, 0, 0)
            d.flush()

    threading.Thread(target=redraw, daemon=True).start()
    time.sleep(2)
    with tempfile.NamedTemporaryFile() as raw:
        subprocess.run(
            ["timeout", "20", "gst-launch-1.0", "-q", "pipewiresrc", f"path={capture_node()}",
             f"num-buffers={FRAMES}", "!", "videoconvert", "!",
             f"video/x-raw,format=GRAY8,width={WIDTH},height={HEIGHT}", "!",
             "filesink", f"location={raw.name}", "enable-last-sample=false"],
            check=True)
        picture = raw.read()[-WIDTH * HEIGHT:]
    done.set()
    row = picture[WIDTH * (HEIGHT // 2):][:WIDTH]
    # The filter reaches past the window's edge there.
    row = row[16:-16]
    spread = statistics.pstdev(row)
    print(f"grey {statistics.mean(row):.0f}, spread {spread:.1f}")
    print("ok" if len(picture) == WIDTH * HEIGHT and max(row) and spread <= MAX_SPREAD else "FAIL")


if __name__ == "__main__":
    main()
