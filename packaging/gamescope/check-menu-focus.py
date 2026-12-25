#!/usr/bin/env python3
"""Check that gamescope leaves the X keyboard focus on a menu its client focused.

Maps a window with a focused subwindow, then override-redirect menus, and focuses each menu's
subwindow as it maps. Steam's desktop client does the same and closes a menu that loses focus.
Every second menu shrinks to 1x1 before it closes.
Then hides the focused subwindow and shows another one while a menu is open.
Then closes a menu and opens the next under the pointer, as a second right-click does.
Prints FAIL when the focus leaves the open menu, or does not return to the window once the menu
closes.

Needs python-xlib. Run it as the child of a headless gamescope and read what it prints: gamescope
does not pass its child's exit status on, and logs more lines after it.

Usage: punktfunk-gamescope --backend headless -W 1280 -H 720 -- check-menu-focus.py
"""

import random
import sys
import time

from Xlib import X, Xutil, display

SETTLE_SECONDS = 0.5
MENUS = 8
SWITCHES = 400


def create(d, parent, x, y, width, height, override=False):
    screen = d.screen()
    return parent.create_window(
        x, y, width, height, 0, screen.root_depth, X.InputOutput, X.CopyFromParent,
        background_pixel=screen.white_pixel, override_redirect=override,
        event_mask=X.StructureNotifyMask,
    )


def open_window(d, x, y, width, height, override=False):
    """Map a window with one subwindow, which is what takes the focus in Steam's windows.

    A menu has a fixed size, as Steam's do. gamescope takes an override-redirect window with one
    subwindow and no fixed size for an old fullscreen game.
    """
    window = create(d, d.screen().root, x, y, width, height, override)
    if override:
        window.set_wm_normal_hints(
            flags=Xutil.PMinSize | Xutil.PMaxSize,
            min_width=width, min_height=height, max_width=width, max_height=height,
        )
    child = create(d, window, 0, 0, width, height)
    child.map()
    window.map()
    return window, child


def focus_id(d):
    focus = d.get_input_focus().focus
    return focus if isinstance(focus, int) else focus.id


def main():
    d = display.Display()
    window, child = open_window(d, 0, 0, 1280, 720)
    d.sync()
    time.sleep(1)
    child.set_input_focus(X.RevertToParent, X.CurrentTime)
    d.sync()
    time.sleep(1)
    if focus_id(d) != child.id:
        print("FAIL: the window's subwindow never got the focus")
        return 1

    for n in range(1, MENUS + 1):
        menu, item = open_window(d, 20 * n, 34, 238, 235, override=True)
        item.set_input_focus(X.RevertToParent, X.CurrentTime)
        d.sync()
        time.sleep(SETTLE_SECONDS)
        if focus_id(d) != item.id:
            print("FAIL: menu %d lost the focus while it was open" % n)
            return 1
        if n % 2 == 0:
            # A menu that shrinks away first. gamescope does not count a 1x1 window as a menu.
            menu.configure(width=1, height=1)
            d.sync()
            time.sleep(SETTLE_SECONDS)
        menu.unmap()
        d.sync()
        time.sleep(SETTLE_SECONDS)
        if focus_id(d) not in (window.id, child.id):
            print("FAIL: the focus did not return to the window after menu %d" % n)
            return 1

    # A menu that swaps the focused subwindow for another one, then a menu over that one.
    view = create(d, window, 0, 0, 1280, 720)
    for focused in (child, view):
        focused.set_input_focus(X.RevertToParent, X.CurrentTime)
        d.sync()
        time.sleep(SETTLE_SECONDS)
        menu, item = open_window(d, 20, 34, 238, 235, override=True)
        item.set_input_focus(X.RevertToParent, X.CurrentTime)
        d.sync()
        time.sleep(SETTLE_SECONDS)
        child.unmap()
        view.map()
        menu.unmap()
        d.sync()
        time.sleep(SETTLE_SECONDS)
        if focus_id(d) not in (window.id, view.id):
            print("FAIL: the focus did not return to the window after a menu swapped its subwindow")
            return 1

    # With the grab, gamescope sees the switch only once the next menu holds the focus. Without it,
    # the next menu can open while gamescope decides about the last one.
    pointer = d.screen().root.query_pointer()
    menu = None
    for switch in range(SWITCHES):
        grab = switch % 4 == 0
        if grab:
            d.grab_server()
        if menu:
            menu.unmap()
            d.flush()
        if not grab:
            time.sleep(random.random() * 0.002)
        menu, item = open_window(
            d, pointer.root_x - 20, pointer.root_y - 20, 238, 235, override=True
        )
        item.set_input_focus(X.RevertToParent, X.CurrentTime)
        if grab:
            d.ungrab_server()
        d.sync()
        time.sleep(0.05)
        if focus_id(d) != item.id:
            print("FAIL: a menu under the pointer lost the focus as the last one closed")
            return 1

    print("ok: each menu kept the focus and gave it back")
    return 0


if __name__ == "__main__":
    sys.exit(main())
