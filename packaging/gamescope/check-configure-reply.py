#!/usr/bin/env python3
"""Check that gamescope tells a window its real size when a ConfigureRequest changes nothing.

Maps a 1280x800 window with a game id, asks for fullscreen and sends a position-only
ConfigureWindow in the same flush, the order Steam's Big Picture window uses. gamescope resizes
the window to the output and answers the request with a synthetic ConfigureNotify. Prints FAIL
when the last ConfigureNotify names another size than the window has on the server.

Needs python-xlib. Run it as the child of a headless gamescope and read its last line: gamescope
does not pass its child's exit status on.

Usage: punktfunk-gamescope --backend headless -W 1920 -H 1200 -- check-configure-reply.py
"""

import select
import sys
import time

from Xlib import X, Xatom, display
from Xlib.protocol import event

NET_WM_STATE_ADD = 1
STEAM_APP_ID = 769
WATCH_SECONDS = 4.0


def main():
    d = display.Display()
    root = d.screen().root
    window = root.create_window(
        0, 0, 1280, 800, 0, d.screen().root_depth, X.InputOutput, X.CopyFromParent,
        background_pixel=d.screen().black_pixel, event_mask=X.StructureNotifyMask,
    )
    # With a game id gamescope resizes the window on fullscreen, not on map.
    window.change_property(d.intern_atom("STEAM_GAME"), Xatom.CARDINAL, 32, [STEAM_APP_ID])
    window.map()
    d.flush()

    told = None
    asked = False
    start = time.time()
    while time.time() - start < WATCH_SECONDS:
        if not d.pending_events():
            select.select([d.fileno()], [], [], 0.1)
            if not d.pending_events():
                d.sync()
                continue
        e = d.next_event()
        if e.type == X.MapNotify and not asked:
            asked = True
            state = d.intern_atom("_NET_WM_STATE")
            fullscreen = d.intern_atom("_NET_WM_STATE_FULLSCREEN")
            message = event.ClientMessage(
                window=window, client_type=state, data=(32, [NET_WM_STATE_ADD, fullscreen, 0, 1, 0])
            )
            root.send_event(message, event_mask=X.SubstructureRedirectMask | X.SubstructureNotifyMask)
            window.configure(x=0, y=0)
            d.flush()
        elif e.type == X.ConfigureNotify:
            told = (e.width, e.height)
            print("ConfigureNotify synthetic=%d %dx%d" % (1 if e.send_event else 0, e.width, e.height))

    g = window.get_geometry()
    real = (g.width, g.height)
    if not asked or told is None:
        print("FAIL: the window never mapped or heard no ConfigureNotify")
        return 1
    if told != real:
        print("FAIL: the window is %dx%d, the last ConfigureNotify said %dx%d" % (real + told))
        return 1
    print("ok: the window is %dx%d and was told so" % real)
    return 0


if __name__ == "__main__":
    sys.exit(main())
