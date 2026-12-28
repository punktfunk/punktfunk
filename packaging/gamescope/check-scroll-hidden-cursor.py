#!/usr/bin/env python3
"""Check that a scroll reaches the place under the pointer after gamescope hides the cursor.

Maps a window with Steam's app id, moves the pointer into it over EIS and turns the wheel without
moving the pointer, for longer than the cursor's hide delay. Then waits until the cursor is hidden
and turns the wheel once more. Does the same with a window that has a game's app id.
Prints FAIL when a wheel turn arrives anywhere else than under the pointer, when a visible cursor
hides during a scroll, or when a scroll shows a cursor that was hidden over the game.

Needs libei and python-xlib. Run it as the child of a headless gamescope and read what it prints:
gamescope does not pass its child's exit status on, and logs more lines after it.

Usage: punktfunk-gamescope --backend headless -W 1280 -H 720 --hide-cursor-delay 1000 -- \\
           check-scroll-hidden-cursor.py
"""

import ctypes
import os
import sys
import time
from ctypes import c_char_p, c_double, c_int, c_int32, c_uint32, c_uint64, c_void_p

from Xlib import X, Xatom, Xcursorfont, display

STEAM_APP_ID, GAME_APP_ID = 769, 480
WHEEL_BUTTONS = (4, 5)
# libei.h: ei_event_type, ei_device_capability.
EI_EVENT_SEAT_ADDED, EI_EVENT_DEVICE_RESUMED = 3, 8
EI_CAPS = (1 << 0, 1 << 4, 1 << 5)  # pointer, scroll, button
SCROLL_SECONDS = 3.0
HIDE_SECONDS = 2.0


class Pointer:
    """A sender on gamescope's EIS socket with its pointer device."""

    def __init__(self, socket):
        self.lib = ctypes.CDLL("libei.so.1")
        for name, restype, argtypes in (
            ("ei_new_sender", c_void_p, [c_void_p]),
            ("ei_configure_name", None, [c_void_p, c_char_p]),
            ("ei_setup_backend_socket", c_int, [c_void_p, c_char_p]),
            ("ei_dispatch", None, [c_void_p]),
            ("ei_get_event", c_void_p, [c_void_p]),
            ("ei_event_get_type", c_int, [c_void_p]),
            ("ei_event_get_seat", c_void_p, [c_void_p]),
            ("ei_event_get_device", c_void_p, [c_void_p]),
            ("ei_event_unref", c_void_p, [c_void_p]),
            ("ei_device_ref", c_void_p, [c_void_p]),
            ("ei_device_start_emulating", None, [c_void_p, c_uint32]),
            ("ei_device_pointer_motion", None, [c_void_p, c_double, c_double]),
            ("ei_device_scroll_discrete", None, [c_void_p, c_int32, c_int32]),
            ("ei_device_frame", None, [c_void_p, c_uint64]),
            ("ei_now", c_uint64, [c_void_p]),
        ):
            fn = getattr(self.lib, name)
            fn.restype, fn.argtypes = restype, argtypes
        self.ei = self.lib.ei_new_sender(None)
        self.lib.ei_configure_name(self.ei, b"punktfunk scroll check")
        err = self.lib.ei_setup_backend_socket(self.ei, socket.encode())
        if err:
            sys.exit(f"connect {socket}: errno {-err}")
        self.device = None
        deadline = time.monotonic() + 5
        while self.device is None:
            if time.monotonic() > deadline:
                sys.exit(f"{socket} offered no pointer within 5 s")
            self.pump()
            time.sleep(0.05)
        self.lib.ei_device_start_emulating(self.device, 1)

    def pump(self):
        self.lib.ei_dispatch(self.ei)
        while event := self.lib.ei_get_event(self.ei):
            kind = self.lib.ei_event_get_type(event)
            if kind == EI_EVENT_SEAT_ADDED:
                # Variadic and NULL-terminated, so it takes no argtypes.
                self.lib.ei_seat_bind_capabilities(
                    c_void_p(self.lib.ei_event_get_seat(event)),
                    *(c_int(cap) for cap in EI_CAPS),
                    c_void_p(None),
                )
            elif kind == EI_EVENT_DEVICE_RESUMED:
                self.device = self.lib.ei_device_ref(self.lib.ei_event_get_device(event))
            self.lib.ei_event_unref(event)

    def frame(self):
        self.lib.ei_device_frame(self.device, self.lib.ei_now(self.ei))
        self.pump()

    def move(self, dx, dy):
        self.lib.ei_device_pointer_motion(self.device, dx, dy)
        self.frame()

    def wheel(self):
        self.lib.ei_device_scroll_discrete(self.device, 0, 120)
        self.frame()


def open_window(d, app_id):
    screen = d.screen()
    window = screen.root.create_window(
        0, 0, screen.width_in_pixels, screen.height_in_pixels, 0, screen.root_depth,
        X.InputOutput, X.CopyFromParent, background_pixel=screen.white_pixel,
        event_mask=X.ButtonPressMask | X.PointerMotionMask,
    )
    font = d.open_font("cursor")
    arrow = font.create_glyph_cursor(
        font, Xcursorfont.left_ptr, Xcursorfont.left_ptr + 1, (0, 0, 0), (65535, 65535, 65535)
    )
    window.change_attributes(cursor=arrow)
    window.map()
    d.sync()
    # gamescope reads the app id when it changes on a window it already knows.
    window.change_property(d.intern_atom("STEAM_GAME"), Xatom.CARDINAL, 32, [app_id])
    d.sync()
    time.sleep(1.0)
    return window


def cursor_shows(d):
    atom = d.intern_atom("GAMESCOPE_CURSOR_VISIBLE_FEEDBACK")
    value = d.screen().root.get_full_property(atom, Xatom.CARDINAL)
    return bool(value and value.value[0])


def wheel_places(d, seconds):
    """Where the wheel turns of the next `seconds` arrived."""
    places = set()
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        while d.pending_events():
            event = d.next_event()
            if event.type == X.ButtonPress and event.detail in WHEEL_BUTTONS:
                places.add((event.event_x, event.event_y))
        time.sleep(0.01)
    return places


def check(d, pointer, name, app_id):
    window = open_window(d, app_id)
    for _ in range(10):
        pointer.move(20.0, 15.0)
        time.sleep(0.02)
    wheel_places(d, 0.2)
    at = window.query_pointer()
    under = {(at.win_x, at.win_y)}
    ok = True

    places, hid = set(), False
    deadline = time.monotonic() + SCROLL_SECONDS
    while time.monotonic() < deadline:
        pointer.wheel()
        places |= wheel_places(d, 0.1)
        hid |= not cursor_shows(d)
    good = places == under and not hid
    print(f"{'ok' if good else 'FAIL'}: {name}, scroll without a motion: pointer at {under}, "
          f"wheel at {places}, cursor hid: {hid}")
    ok &= good

    wheel_places(d, HIDE_SECONDS)
    hidden = not cursor_shows(d)
    pointer.wheel()
    places = wheel_places(d, 0.3)
    # Steam's pointer comes back with the scroll. A game's hidden cursor is left alone.
    good = hidden and places == under and cursor_shows(d) == (app_id == STEAM_APP_ID)
    print(f"{'ok' if good else 'FAIL'}: {name}, scroll after the cursor hid ({hidden}): pointer at "
          f"{under}, wheel at {places}, cursor shows: {cursor_shows(d)}")
    window.destroy()
    d.sync()
    return ok and good


def main():
    d = display.Display()
    pointer = Pointer(os.environ["LIBEI_SOCKET"])
    results = [
        check(d, pointer, "Steam", STEAM_APP_ID),
        check(d, pointer, "a game", GAME_APP_ID),
    ]
    print("ok" if all(results) else "FAIL")


if __name__ == "__main__":
    main()
