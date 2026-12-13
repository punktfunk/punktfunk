//! What each system's arranger answers on one desk, beside what the shared plan answers when
//! that system hands it its displays. A row is a desk and four answers, one per display in the
//! desk's order: `None` leaves the display where it is, else the place it moves to.
//!
//! The two answers of today come from copies of the Windows manager's group layout
//! (`apply_group_layout` in `windows/manager.rs`) and of macOS's `place_further` (`macos.rs`),
//! which a test can't call on every system. A row whose two Windows answers differ says what a
//! user of a Windows host sees change.

use super::*;
use crate::client_screens::{place_groups, Beside, Shown};
use crate::layout::{arrange, pin};
use crate::policy::{Layout, LayoutMode, Position};

/// Does Windows bring a display it knows back to its place? Set to what a Windows box shows.
const WINDOWS_RESTORES: bool = false;

/// The plan's name for each device.
const NAMES: [&str; 3] = ["aa", "bb", "cc"];

/// One display of ours. A desk lists them in the order the host made them, and the n-th, from
/// 1, has identity slot n on Windows.
#[derive(Clone, Copy)]
struct Display {
    /// The device, a position in the desk's `devices`.
    device: usize,
    /// The client screen it shows: its index in that device's list.
    index: u8,
    /// Where it sits now, at its size: pixels on Windows, points on a Mac.
    at: Rect,
    /// Made by the change the desk describes.
    new: bool,
}

/// One device: its client's screens, screen 0 first, and what the arrangement record says.
struct Device {
    asks: &'static [ScreenAsk],
    /// Not the arrangement the host last arranged this device from.
    changed: bool,
    /// The host arranged this device on exactly this set of outputs before.
    restored: bool,
}

/// What happened just before the arrangers run.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    /// The displays marked `new` were made.
    Join,
    /// A display left; the desk lists the ones still there.
    Leave,
    /// The client of each device marked `changed` moved a screen.
    Move,
    /// The console saved a layout.
    Save,
}

/// What happened, the displays of ours, the devices they show, the host's own lit monitors
/// (the player's on Windows, the Mac's own on macOS) and the console's manual layout as
/// (identity slot, x, y); no pin is the automatic row.
struct Desk {
    change: Change,
    displays: &'static [Display],
    devices: &'static [Device],
    lit: &'static [Rect],
    pins: &'static [(u32, i32, i32)],
}

type Answer = &'static [Option<(i32, i32)>];

struct Row {
    label: &'static str,
    desk: Desk,
    /// Windows today, then the plan with Windows' members.
    windows: [Answer; 2],
    /// macOS today, then the plan with macOS's members.
    mac: [Answer; 2],
    /// What a Windows user sees change; set exactly when what Windows did today, which refuses a
    /// layout with no display at the origin, differs from the plan.
    verdict: Option<&'static str>,
    /// The plan with Windows' members when Windows brings a known display back, if that differs.
    windows_restoring: Option<Answer>,
}

const fn row(
    label: &'static str,
    desk: Desk,
    windows: [Answer; 2],
    mac: [Answer; 2],
    verdict: Option<&'static str>,
) -> Row {
    Row {
        label,
        desk,
        windows,
        mac,
        verdict,
        windows_restoring: None,
    }
}

impl Row {
    const fn restoring(self, answer: Answer) -> Row {
        Row {
            windows_restoring: Some(answer),
            ..self
        }
    }
}

const fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

const fn ask(index: u8, x: i32, y: i32, w: u32, h: u32) -> ScreenAsk {
    ScreenAsk {
        index,
        x,
        y,
        w,
        h,
        area: None,
        panel_mm: None,
    }
}

const fn on(device: usize, index: u8, at: Rect) -> Display {
    Display {
        device,
        index,
        at,
        new: false,
    }
}

const fn made(device: usize, index: u8, at: Rect) -> Display {
    Display {
        new: true,
        ..on(device, index, at)
    }
}

/// A device the host has no record of.
const fn fresh(asks: &'static [ScreenAsk]) -> Device {
    Device {
        asks,
        changed: true,
        restored: false,
    }
}

/// A device arranged from this list before, on another set of outputs.
const fn steady(asks: &'static [ScreenAsk]) -> Device {
    Device {
        asks,
        changed: false,
        restored: false,
    }
}

/// A device arranged from this list on exactly this set of outputs before.
const fn returning(asks: &'static [ScreenAsk]) -> Device {
    Device {
        asks,
        changed: false,
        restored: true,
    }
}

/// A device whose client moved a screen since the host last arranged this set of outputs.
const fn moving(asks: &'static [ScreenAsk]) -> Device {
    Device {
        asks,
        changed: true,
        restored: true,
    }
}

const QHD: &[ScreenAsk] = &[ask(0, 0, 0, 2560, 1440)];
const FHD: &[ScreenAsk] = &[ask(0, 0, 0, 1920, 1080)];
const RIGHT: &[ScreenAsk] = &[ask(0, 0, 0, 2560, 1440), ask(1, 2560, 0, 1920, 1080)];
const LEFT: &[ScreenAsk] = &[ask(0, 0, 0, 2560, 1440), ask(1, -1920, 0, 1920, 1080)];
const ABOVE: &[ScreenAsk] = &[ask(0, 0, 0, 2560, 1440), ask(1, 0, -1080, 1920, 1080)];
const BELOW: &[ScreenAsk] = &[ask(0, 0, 0, 2560, 1440), ask(1, 0, 1440, 1920, 1080)];
const CORNER: &[ScreenAsk] = &[ask(0, 0, 0, 2560, 1440), ask(1, 0, 0, 1920, 1080)];
/// A client's 2560×1440 monitor, a 4K at 150 % right of it and a MacBook at 200 % right of that.
const MIXED: &[ScreenAsk] = &[
    ask(0, 0, 0, 2560, 1440),
    ask(1, 2560, 0, 3840, 2160),
    ask(2, 5120, 0, 3024, 1964),
];
/// The same monitors, listed with the MacBook before the 4K.
const LISTED: &[ScreenAsk] = &[
    ask(0, 0, 0, 2560, 1440),
    ask(1, 5120, 0, 3024, 1964),
    ask(2, 2560, 0, 3840, 2160),
];
/// [`MIXED`] with places no desktop can hold.
const ABSURD: &[ScreenAsk] = &[
    ask(0, 0, 0, 2560, 1440),
    ask(1, i32::MIN, 0, 3840, 2160),
    ask(2, 5120, i32::MAX, 3024, 1964),
];

/// The player's monitor on a Windows host.
const MONITOR: &[Rect] = &[r(0, 0, 1920, 1080)];
/// A MacBook host's built-in monitor, in points.
const BUILT_IN: &[Rect] = &[r(0, 0, 1512, 982)];

static ROWS: &[Row] = &[
    row(
        "one display alone, at the origin",
        Desk {
            change: Change::Join,
            displays: &[made(0, 0, r(0, 0, 2560, 1440))],
            devices: &[fresh(QHD)],
            lit: &[],
            pins: &[],
        },
        [&[None], &[None]],
        [&[None], &[None]],
        None,
    ),
    row(
        "one display alone, away from the origin",
        Desk {
            change: Change::Join,
            displays: &[made(0, 0, r(1920, 0, 2560, 1440))],
            devices: &[fresh(QHD)],
            lit: &[],
            pins: &[],
        },
        [&[None], &[Some((0, 0))]],
        [&[None], &[Some((0, 0))]],
        Some("A display alone on the desktop moves to the origin. Today it stays where Windows put it."),
    ),
    row(
        "one display right of the player's monitor",
        Desk {
            change: Change::Join,
            displays: &[made(0, 0, r(1920, 0, 2560, 1440))],
            devices: &[fresh(QHD)],
            lit: MONITOR,
            pins: &[],
        },
        [&[None], &[None]],
        [&[None], &[None]],
        None,
    ),
    row(
        "one display on top of the player's monitor",
        Desk {
            change: Change::Join,
            displays: &[made(0, 0, r(0, 0, 2560, 1440))],
            devices: &[fresh(QHD)],
            lit: MONITOR,
            pins: &[],
        },
        [&[None], &[Some((1920, 0))]],
        [&[None], &[Some((1920, 0))]],
        Some("A display Windows put on top of the player's monitor moves right of it. Today it stays on top."),
    ),
    row(
        "a second device's display joins right of the first device's display",
        Desk {
            change: Change::Join,
            displays: &[on(0, 0, r(0, 0, 2560, 1440)), made(1, 0, r(2560, 0, 1920, 1080))],
            devices: &[steady(QHD), fresh(FHD)],
            lit: &[],
            pins: &[],
        },
        [&[None, None], &[None, None]],
        [&[None, None], &[None, None]],
        None,
    ),
    row(
        "a second device's display joins, both right of the player's monitor",
        Desk {
            change: Change::Join,
            displays: &[
                on(0, 0, r(1920, 0, 2560, 1440)),
                made(1, 0, r(4480, 0, 1920, 1080)),
            ],
            devices: &[steady(QHD), fresh(FHD)],
            lit: MONITOR,
            pins: &[],
        },
        [&[Some((0, 0)), Some((2560, 0))], &[None, None]],
        [&[None, None], &[None, None]],
        Some("Both displays stay right of the player's monitor. Today the row starts at the origin, on top of the monitor."),
    ),
    row(
        "a further screen right of its first screen, beside the host's own monitor",
        Desk {
            change: Change::Join,
            displays: &[
                made(0, 0, r(1512, 0, 2560, 1440)),
                made(0, 1, r(4072, 0, 1920, 1080)),
            ],
            devices: &[fresh(RIGHT)],
            lit: BUILT_IN,
            pins: &[],
        },
        [&[Some((0, 0)), Some((2560, 0))], &[None, None]],
        [&[None, None], &[None, None]],
        Some("Both screens stay right of the host's own monitor. Today the row starts at the origin, on top of that monitor."),
    ),
    row(
        "a further screen right of its first screen, on a host with no monitor of its own",
        Desk {
            change: Change::Join,
            displays: &[made(0, 0, r(0, 0, 2560, 1440)), made(0, 1, r(2560, 0, 1920, 1080))],
            devices: &[fresh(RIGHT)],
            lit: &[],
            pins: &[],
        },
        [&[None, None], &[None, None]],
        [&[None, None], &[None, None]],
        None,
    ),
    row(
        "a further screen left of its first screen, beside the host's own monitor",
        Desk {
            change: Change::Join,
            displays: &[
                made(0, 0, r(1512, 0, 2560, 1440)),
                made(0, 1, r(4072, 0, 1920, 1080)),
            ],
            devices: &[fresh(LEFT)],
            lit: BUILT_IN,
            pins: &[],
        },
        [&[Some((0, 0)), Some((-1920, 0))], &[None, Some((-408, 982))]],
        [&[None, Some((-408, 982))], &[None, Some((-408, 982))]],
        Some("The first screen stays right of the host's own monitor, and the left screen slides down below that monitor. Today the first screen moves on top of the host's monitor."),
    ),
    row(
        "a further screen left of its first screen, on a host with no monitor of its own",
        Desk {
            change: Change::Join,
            displays: &[made(0, 0, r(0, 0, 2560, 1440)), made(0, 1, r(2560, 0, 1920, 1080))],
            devices: &[fresh(LEFT)],
            lit: &[],
            pins: &[],
        },
        [&[None, Some((-1920, 0))], &[None, Some((-1920, 0))]],
        [&[None, Some((-1920, 0))], &[None, Some((-1920, 0))]],
        None,
    ),
    row(
        "a further screen above its first screen, beside the host's own monitor",
        Desk {
            change: Change::Join,
            displays: &[
                made(0, 0, r(1512, 0, 2560, 1440)),
                made(0, 1, r(4072, 0, 1920, 1080)),
            ],
            devices: &[fresh(ABOVE)],
            lit: BUILT_IN,
            pins: &[],
        },
        [&[Some((0, 0)), Some((0, -1080))], &[None, Some((1512, -1080))]],
        [&[None, Some((1512, -1080))], &[None, Some((1512, -1080))]],
        Some("The first screen stays right of the host's own monitor, with the upper screen above it. Today the first screen moves on top of the host's monitor."),
    ),
    row(
        "a further screen above its first screen, on a host with no monitor of its own",
        Desk {
            change: Change::Join,
            displays: &[made(0, 0, r(0, 0, 2560, 1440)), made(0, 1, r(2560, 0, 1920, 1080))],
            devices: &[fresh(ABOVE)],
            lit: &[],
            pins: &[],
        },
        [&[None, Some((0, -1080))], &[None, Some((0, -1080))]],
        [&[None, Some((0, -1080))], &[None, Some((0, -1080))]],
        None,
    ),
    row(
        "a further screen at its first screen's own corner, beside the host's own monitor",
        Desk {
            change: Change::Join,
            displays: &[
                made(0, 0, r(1512, 0, 2560, 1440)),
                made(0, 1, r(4072, 0, 1920, 1080)),
            ],
            devices: &[fresh(CORNER)],
            lit: BUILT_IN,
            pins: &[],
        },
        [&[Some((0, 0)), Some((2560, 0))], &[None, None]],
        [&[None, None], &[None, None]],
        Some("Both screens stay right of the host's own monitor. Today the row starts at the origin, on top of that monitor."),
    ),
    row(
        "a further screen at its first screen's own corner, on a host with no monitor of its own",
        Desk {
            change: Change::Join,
            displays: &[made(0, 0, r(0, 0, 2560, 1440)), made(0, 1, r(2560, 0, 1920, 1080))],
            devices: &[fresh(CORNER)],
            lit: &[],
            pins: &[],
        },
        [&[None, None], &[None, None]],
        [&[None, None], &[None, None]],
        None,
    ),
    row(
        "a further screen at its first screen's own corner joins past another device's display",
        Desk {
            change: Change::Join,
            displays: &[
                on(0, 0, r(0, 0, 2560, 1440)),
                on(1, 0, r(2560, 0, 1920, 1080)),
                made(0, 1, r(4480, 0, 1920, 1080)),
            ],
            devices: &[fresh(CORNER), steady(FHD)],
            lit: &[],
            pins: &[],
        },
        [&[None, None, None], &[None, None, None]],
        [&[None, None, None], &[None, None, None]],
        None,
    ),
    row(
        "a client moves its further screen to its first screen's own corner, beside the host's own monitor",
        Desk {
            change: Change::Move,
            displays: &[
                on(0, 0, r(1512, 0, 2560, 1440)),
                on(0, 1, r(1512, 1440, 1920, 1080)),
            ],
            devices: &[moving(CORNER)],
            lit: BUILT_IN,
            pins: &[],
        },
        [&[None, None], &[None, Some((4072, 0))]],
        [&[None, Some((4072, 0))], &[None, Some((4072, 0))]],
        Some("A screen its client moves to the first screen's corner goes right of the first screen. Today it stays where it was."),
    ),
    row(
        "a client moves its further screen to its first screen's own corner, on a host with no monitor of its own",
        Desk {
            change: Change::Move,
            displays: &[on(0, 0, r(0, 0, 2560, 1440)), on(0, 1, r(0, 1440, 1920, 1080))],
            devices: &[moving(CORNER)],
            lit: &[],
            pins: &[],
        },
        [&[None, None], &[None, Some((2560, 0))]],
        [&[None, Some((2560, 0))], &[None, Some((2560, 0))]],
        Some("A screen its client moves to the first screen's corner goes right of the first screen. Today it stays where it was."),
    ),
    row(
        "the console pins a first screen below the host's own monitor",
        Desk {
            change: Change::Join,
            displays: &[
                made(0, 0, r(1512, 0, 2560, 1440)),
                made(0, 1, r(4072, 0, 1920, 1080)),
            ],
            devices: &[fresh(RIGHT)],
            lit: BUILT_IN,
            pins: &[(1, 0, 982)],
        },
        [&[Some((0, 982)), Some((2560, 982))], &[Some((0, 982)), Some((2560, 982))]],
        [&[None, None], &[None, None]],
        None,
    ),
    row(
        "the console pins the first screen at the origin elsewhere, on a host with no monitor of its own",
        Desk {
            change: Change::Join,
            displays: &[made(0, 0, r(0, 0, 2560, 1440)), made(0, 1, r(2560, 0, 1920, 1080))],
            devices: &[fresh(RIGHT)],
            lit: &[],
            pins: &[(1, 1920, 0)],
        },
        [&[Some((1920, 0)), Some((4480, 0))], &[None, None]],
        [&[None, None], &[None, None]],
        None,
    ),
    row(
        "the console pins a further screen below its first screen, beside the host's own monitor",
        Desk {
            change: Change::Join,
            displays: &[
                made(0, 0, r(1512, 0, 2560, 1440)),
                made(0, 1, r(4072, 0, 1920, 1080)),
            ],
            devices: &[fresh(RIGHT)],
            lit: BUILT_IN,
            pins: &[(2, 1512, 1440)],
        },
        [&[Some((3432, 0)), Some((1512, 1440))], &[Some((3432, 0)), Some((1512, 1440))]],
        [&[None, None], &[None, None]],
        None,
    ),
    row(
        "the console pins a further screen below its first screen, on a host with no monitor of its own",
        Desk {
            change: Change::Join,
            displays: &[made(0, 0, r(0, 0, 2560, 1440)), made(0, 1, r(2560, 0, 1920, 1080))],
            devices: &[fresh(RIGHT)],
            lit: &[],
            pins: &[(2, 0, 1440)],
        },
        [&[Some((1920, 0)), Some((0, 1440))], &[None, Some((0, 1440))]],
        [&[None, None], &[None, None]],
        Some("The pinned screen goes to its pin below the first screen, which stays at the origin. Today Windows refuses the layout, which leaves no display at the origin, and nothing moves."),
    ),
    row(
        "a third display joins a manual layout that pins one display and leaves one left of the pin",
        Desk {
            change: Change::Join,
            displays: &[
                on(0, 0, r(1920, 0, 2560, 1440)),
                on(1, 0, r(0, 0, 1920, 1080)),
                made(2, 0, r(4480, 0, 1920, 1080)),
            ],
            devices: &[steady(QHD), steady(FHD), fresh(FHD)],
            lit: &[],
            pins: &[(1, 1920, 0)],
        },
        [&[None, Some((4480, 0)), Some((6400, 0))], &[None, None, None]],
        [&[None, None, None], &[None, None, None]],
        None,
    ),
    row(
        "the middle display of a row of three leaves",
        Desk {
            change: Change::Leave,
            displays: &[on(0, 0, r(0, 0, 2560, 1440)), on(1, 0, r(4480, 0, 1920, 1080))],
            devices: &[steady(QHD), steady(FHD)],
            lit: &[],
            pins: &[],
        },
        [&[None, Some((2560, 0))], &[None, Some((2560, 0))]],
        [&[None, None], &[None, Some((2560, 0))]],
        None,
    ),
    row(
        "the display at the origin of a row of three leaves",
        Desk {
            change: Change::Leave,
            displays: &[on(0, 0, r(2560, 0, 1920, 1080)), on(1, 0, r(4480, 0, 1920, 1080))],
            devices: &[steady(FHD), steady(FHD)],
            lit: &[],
            pins: &[],
        },
        [&[Some((0, 0)), Some((1920, 0))], &[None, None]],
        [&[None, None], &[None, None]],
        Some("The two displays left stay where they are. Today they slide left to close the gap at the origin."),
    ),
    row(
        "a host with no monitor of its own, its second display made primary, then a third display joins",
        Desk {
            change: Change::Join,
            displays: &[
                on(0, 0, r(-2560, 0, 2560, 1440)),
                on(1, 0, r(0, 0, 1920, 1080)),
                made(2, 0, r(1920, 0, 1920, 1080)),
            ],
            devices: &[steady(QHD), steady(FHD), fresh(FHD)],
            lit: &[],
            pins: &[],
        },
        [&[Some((0, 0)), Some((2560, 0)), Some((4480, 0))], &[None, None, None]],
        [&[None, None, None], &[None, None, None]],
        Some("The display made primary in Windows' settings keeps the origin, and the new one joins the end of the row. Today the group goes back in a row from the origin, and the first display takes the origin and the primary."),
    ),
    row(
        "a display moved by hand below another, then a third display joins",
        Desk {
            change: Change::Join,
            displays: &[
                on(0, 0, r(0, 0, 2560, 1440)),
                on(1, 0, r(0, 1440, 1920, 1080)),
                made(2, 0, r(2560, 0, 1920, 1080)),
            ],
            devices: &[steady(QHD), steady(FHD), fresh(FHD)],
            lit: &[],
            pins: &[],
        },
        [&[None, Some((2560, 0)), Some((4480, 0))], &[None, None, None]],
        [&[None, None, None], &[None, None, None]],
        Some("A display moved by hand in Windows' settings stays where it was put. Today the next display to join puts it back in the row."),
    ),
    row(
        "a device reconnects to a set of displays arranged before, beside the host's own monitor, its further screen back below its first screen",
        Desk {
            change: Change::Join,
            displays: &[
                made(0, 0, r(1512, 0, 2560, 1440)),
                made(0, 1, r(1512, 1440, 1920, 1080)),
            ],
            devices: &[returning(RIGHT)],
            lit: BUILT_IN,
            pins: &[],
        },
        [&[Some((0, 0)), Some((2560, 0))], &[None, Some((4072, 0))]],
        [&[None, Some((4072, 0))], &[None, Some((4072, 0))]],
        Some("The first screen stays right of the host's own monitor. Today it moves on top of that monitor."),
    )
    .restoring(&[None, None]),
    row(
        "a device reconnects to a set of displays arranged before, on a host with no monitor of its own, its further screen back below its first screen",
        Desk {
            change: Change::Join,
            displays: &[made(0, 0, r(0, 0, 2560, 1440)), made(0, 1, r(0, 1440, 1920, 1080))],
            devices: &[returning(RIGHT)],
            lit: &[],
            pins: &[],
        },
        [&[None, Some((2560, 0))], &[None, Some((2560, 0))]],
        [&[None, Some((2560, 0))], &[None, Some((2560, 0))]],
        None,
    )
    .restoring(&[None, None]),
    row(
        "a client moves its further screen below its first screen, beside the host's own monitor",
        Desk {
            change: Change::Move,
            displays: &[
                on(0, 0, r(1512, 0, 2560, 1440)),
                on(0, 1, r(4072, 0, 1920, 1080)),
            ],
            devices: &[moving(BELOW)],
            lit: BUILT_IN,
            pins: &[],
        },
        [&[Some((0, 0)), Some((0, 1440))], &[None, Some((1512, 1440))]],
        [&[None, Some((1512, 1440))], &[None, Some((1512, 1440))]],
        Some("The first screen stays right of the host's own monitor and the moved screen goes below it. Today the first screen moves on top of the host's monitor."),
    ),
    row(
        "a client moves its further screen below its first screen, on a host with no monitor of its own",
        Desk {
            change: Change::Move,
            displays: &[on(0, 0, r(0, 0, 2560, 1440)), on(0, 1, r(2560, 0, 1920, 1080))],
            devices: &[moving(BELOW)],
            lit: &[],
            pins: &[],
        },
        [&[None, Some((0, 1440))], &[None, Some((0, 1440))]],
        [&[None, Some((0, 1440))], &[None, Some((0, 1440))]],
        None,
    ),
    row(
        "the console saves a layout that swaps two displays",
        Desk {
            change: Change::Save,
            displays: &[on(0, 0, r(0, 0, 2560, 1440)), on(1, 0, r(2560, 0, 1920, 1080))],
            devices: &[steady(QHD), steady(FHD)],
            lit: &[],
            pins: &[(1, 1920, 0), (2, 0, 0)],
        },
        [&[None, None], &[Some((1920, 0)), Some((0, 0))]],
        [&[None, None], &[None, None]],
        Some("A layout saved in the console applies at once. Today it waits until a display joins or leaves."),
    ),
    row(
        "a client names where its two further screens sit, all on the row with another device's display at its end",
        Desk {
            change: Change::Move,
            displays: &[
                on(0, 0, r(0, 0, 2560, 1440)),
                on(0, 1, r(2560, 0, 3024, 1964)),
                on(0, 2, r(5584, 0, 3840, 2160)),
                on(1, 0, r(9424, 0, 1920, 1080)),
            ],
            devices: &[moving(LISTED), steady(FHD)],
            lit: &[],
            pins: &[],
        },
        [
            &[None, Some((6400, 0)), Some((2560, 0)), None],
            &[None, Some((6400, 0)), Some((2560, 0)), None],
        ],
        [
            &[None, Some((6400, 0)), Some((2560, 0)), None],
            &[None, Some((6400, 0)), Some((2560, 0)), None],
        ],
        None,
    ),
    row(
        "a client names where its further screen sits, and another device's display is in that place",
        Desk {
            change: Change::Move,
            displays: &[
                on(0, 0, r(0, 0, 2560, 1440)),
                on(1, 0, r(2560, 0, 1920, 1080)),
                on(0, 2, r(4480, 0, 3840, 2160)),
            ],
            devices: &[moving(LISTED), steady(FHD)],
            lit: &[],
            pins: &[],
        },
        [&[None, None, Some((2560, 1080))], &[None, None, Some((2560, 1080))]],
        [&[None, None, Some((2560, 1080))], &[None, None, Some((2560, 1080))]],
        None,
    ),
    row(
        "a client names where its further screens sit, and the console pins one of them",
        Desk {
            change: Change::Move,
            displays: &[
                on(0, 0, r(0, 0, 2560, 1440)),
                on(0, 1, r(-3024, 500, 3024, 1964)),
                on(0, 2, r(5584, 0, 3840, 2160)),
            ],
            devices: &[moving(LISTED)],
            lit: &[],
            pins: &[(2, -3024, 500)],
        },
        [&[None, None, Some((2560, 0))], &[None, None, Some((2560, 0))]],
        [&[None, Some((6400, 0)), Some((2560, 0))], &[None, Some((6400, 0)), Some((2560, 0))]],
        None,
    ),
    row(
        "a further screen's first screen leaves",
        Desk {
            change: Change::Leave,
            displays: &[on(1, 0, r(0, 0, 1920, 1080)), on(0, 1, r(1920, 0, 3840, 2160))],
            devices: &[steady(MIXED), steady(FHD)],
            lit: &[],
            pins: &[],
        },
        [&[None, None], &[None, None]],
        [&[None, None], &[None, None]],
        None,
    ),
    row(
        "a client's list no longer names one of its further screens",
        Desk {
            change: Change::Move,
            displays: &[on(0, 0, r(0, 0, 2560, 1440)), on(0, 5, r(2560, 0, 3840, 2160))],
            devices: &[moving(MIXED)],
            lit: &[],
            pins: &[],
        },
        [&[None, None], &[None, None]],
        [&[None, None], &[None, None]],
        None,
    ),
    row(
        "a client sends places no desktop can hold",
        Desk {
            change: Change::Move,
            displays: &[
                on(0, 0, r(0, 0, 2560, 1440)),
                on(0, 1, r(2560, 0, 3840, 2160)),
                on(0, 2, r(6400, 0, 3024, 1964)),
            ],
            devices: &[moving(ABSURD)],
            lit: &[],
            pins: &[],
        },
        [
            &[None, Some((-3840, 0)), Some((2560, 1440))],
            &[None, Some((-3840, 0)), Some((2560, 1440))],
        ],
        [
            &[None, Some((-3840, 0)), Some((2560, 1440))],
            &[None, Some((-3840, 0)), Some((2560, 1440))],
        ],
        None,
    ),
    row(
        "the console pins a first screen at the edge of the desktop",
        Desk {
            change: Change::Move,
            displays: &[
                on(0, 0, r(i32::MAX - 10, 0, 2560, 1440)),
                on(0, 1, r(0, 0, 3840, 2160)),
            ],
            devices: &[moving(ABSURD)],
            lit: &[],
            pins: &[(1, i32::MAX - 10, 0)],
        },
        [&[None, Some((i32::MAX, 0))], &[None, None]],
        [&[None, None], &[Some((3840, 0)), None]],
        None,
    ),
];

/// A screen still to build, at its mode: a pixel on Windows, a point on a Mac.
fn at_mode(a: &ScreenAsk) -> (i32, i32) {
    let side = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    (side(a.w), side(a.h))
}

/// The console's layout: manual when it pins a slot.
fn layout(desk: &Desk) -> Layout {
    let positions = (desk.pins.iter())
        .map(|&(slot, x, y)| (slot.to_string(), Position { x, y }))
        .collect();
    let mode = if desk.pins.is_empty() {
        LayoutMode::AutoRow
    } else {
        LayoutMode::Manual
    };
    Layout { mode, positions }
}

/// The identity a display was made for: the device's own for its screen 0.
fn identity(device: usize, index: u8) -> [u8; 32] {
    let device = device as u8;
    if index == 0 {
        [device + 1; 32]
    } else {
        [0x40 + 0x10 * device + index; 32]
    }
}

/// Whether a further screen's client placed it off its first screen's corner (the host's
/// `placed_off`). A screen its client's list no longer names keeps the record it had.
fn placed_off(asks: &[ScreenAsk], index: u8) -> bool {
    let first = asks[0];
    index != 0
        && (asks.iter().find(|a| a.index == index)).is_none_or(|a| (a.x, a.y) != (first.x, first.y))
}

/// Where each display ends up, `None` where that is where it is.
fn moved(desk: &Desk, to: impl Iterator<Item = (i32, i32)>) -> Vec<Option<(i32, i32)>> {
    (desk.displays.iter().zip(to))
        .map(|(d, p)| (p != (d.at.x, d.at.y)).then_some(p))
        .collect()
}

/// Whether a display sits at the origin once `answer` moves the desk's displays.
fn origin_taken(desk: &Desk, answer: &[Option<(i32, i32)>]) -> bool {
    let moved = (desk.displays.iter().enumerate())
        .map(|(i, d)| answer.get(i).copied().flatten().unwrap_or((d.at.x, d.at.y)));
    let lit = desk.lit.iter().map(|l| (l.x, l.y));
    moved.chain(lit).any(|at| at == (0, 0))
}

/// What Windows did with `answer`: it refuses a layout with no display at the origin, and then
/// nothing moves.
fn on_glass(desk: &Desk, answer: Answer) -> Answer {
    const NOTHING: &[Option<(i32, i32)>] = &[None; 8];
    if origin_taken(desk, answer) {
        answer
    } else {
        &NOTHING[..answer.len()]
    }
}

/// The Windows manager's `apply_group_layout`. Windows arranges the group when a display joins
/// or leaves, and when the host places a moved screen that sits off its first screen's corner.
fn windows_today(desk: &Desk) -> Vec<Option<(i32, i32)>> {
    let ds = desk.displays;
    let runs = match desk.change {
        Change::Join | Change::Leave => true,
        Change::Move => (ds.iter()).any(|d| {
            let device = &desk.devices[d.device];
            device.changed && placed_off(device.asks, d.index)
        }),
        Change::Save => false,
    };
    if !runs || ds.len() < 2 {
        return vec![None; ds.len()];
    }
    let layout_policy = layout(desk);
    let members: Vec<crate::layout::Member> = (0..ds.len())
        .map(|i| {
            let slot = i as u32 + 1;
            crate::layout::Member {
                identity_slot: (slot != 0).then_some(slot),
                width: ds[i].at.w,
            }
        })
        .collect();
    let mut placements = arrange(&members, &layout_policy);
    let shown: Vec<Shown> = (ds.iter().zip(&placements).zip(&members))
        .map(|((d, p), member)| {
            let asks = desk.devices[d.device].asks;
            Shown {
                rect: Rect {
                    x: p.x,
                    y: p.y,
                    w: d.at.w,
                    h: d.at.h,
                },
                fp: Some(identity(d.device, d.index)),
                pinned: pin(member, &layout_policy).is_some(),
                beside: placed_off(asks, d.index).then_some(Beside {
                    anchor: Some(identity(d.device, 0)),
                    index: d.index,
                    asks,
                }),
            }
        })
        .collect();
    let moves = place_groups(&shown);
    for (p, at) in placements.iter_mut().zip(moves) {
        *p = at.unwrap_or(*p);
    }
    moved(desk, placements.iter().map(|p| (p.x, p.y)))
}

/// macOS's `place_further`, run for each device whose screen was just made or moved.
fn mac_today(desk: &Desk) -> Vec<Option<(i32, i32)>> {
    let ds = desk.displays;
    let mut rect: Vec<Rect> = ds.iter().map(|d| d.at).collect();
    for (device, dev) in desk.devices.iter().enumerate() {
        let runs = match desk.change {
            Change::Join => ds.iter().any(|d| d.device == device && d.new),
            Change::Move => dev.changed,
            Change::Leave | Change::Save => false,
        };
        if !runs {
            continue;
        }
        let asks = dev.asks;
        let ours: Vec<(usize, u8)> = (ds.iter().enumerate())
            .filter(|(_, d)| d.device == device)
            .map(|(id, d)| (id, d.index))
            .collect();
        let shown = |index: u8| ours.iter().find(|o| o.1 == index).map(|o| o.0);
        let Some(first) = shown(0) else {
            continue;
        };
        let spots: Vec<Spot> = (asks.iter())
            .map(|a| match shown(a.index) {
                Some(id) if id == first => Spot::At(rect[id]),
                Some(id) => Spot::Size(rect[id].w, rect[id].h),
                None => Spot::Unbuilt,
            })
            .collect();
        let mine = |id: &usize| ours.iter().any(|o| o.0 == *id);
        let others: Vec<Rect> = (0..ds.len())
            .filter(|id| !mine(id))
            .map(|id| rect[id])
            .chain(desk.lit.iter().copied())
            .collect();
        let placed = place_screens(asks, &spots, &others);
        let moves: Vec<(usize, i32, i32)> = (asks.iter().zip(&placed))
            .filter_map(|(a, p)| {
                let id = shown(a.index).filter(|&id| id != first)?;
                let p = p.as_ref()?;
                Some((id, p.x, p.y)).filter(|_| (p.x, p.y) != (rect[id].x, rect[id].y))
            })
            .collect();
        for (id, x, y) in moves {
            rect[id] = Rect { x, y, ..rect[id] };
        }
    }
    moved(desk, rect.iter().map(|r| (r.x, r.y)))
}

/// The members the Windows manager's slots hand the plan.
fn windows_members(desk: &Desk) -> Vec<Member<'static>> {
    let layout_policy = layout(desk);
    (desk.displays.iter().enumerate())
        .map(|(i, d)| {
            let slot = crate::layout::Member {
                identity_slot: Some(i as u32 + 1),
                width: 0,
            };
            Member {
                live: Some(d.at),
                pin: pin(&slot, &layout_policy),
                new: d.new,
                unused: false,
                screen: Some((NAMES[d.device], d.index)),
                was: None,
            }
        })
        .collect()
}

/// The members macOS's live set hands the plan: no pin, and a screen 0 is never new, since
/// macOS places it.
fn mac_members(desk: &Desk) -> Vec<Member<'static>> {
    (desk.displays.iter())
        .map(|d| Member {
            live: Some(d.at),
            new: d.new && d.index != 0,
            screen: Some((NAMES[d.device], d.index)),
            ..Default::default()
        })
        .collect()
}

/// The plan with `members`, on a desktop that brings a known display back when `restores`, and
/// whose primary is the display at the origin when `origin_is_primary`.
fn plan_with(
    desk: &Desk,
    members: &[Member],
    restores: bool,
    origin_is_primary: bool,
) -> Vec<Option<(i32, i32)>> {
    let clients: Vec<Client> = (desk.devices.iter().zip(NAMES))
        .map(|(d, device)| Client {
            device,
            asks: d.asks,
            changed: d.changed,
            restored: d.restored,
        })
        .collect();
    let desktop = Desktop {
        members,
        clients: &clients,
        lit: desk.lit,
        restores,
        origin_is_primary,
        unbuilt: &at_mode,
    };
    (plan(&desktop).into_iter())
        .map(|p| p.map(|p| (p.x, p.y)))
        .collect()
}

/// On a Mac the origin is the main display's place.
const MAC_ORIGIN_IS_PRIMARY: bool = true;

#[test]
fn placing_rows() {
    let windows_origin = crate::Compositor::Windows.placing().origin_is_primary;
    #[cfg(target_os = "macos")]
    assert_eq!(
        crate::Compositor::MacOs.placing().origin_is_primary,
        MAC_ORIGIN_IS_PRIMARY
    );
    for row in ROWS {
        let desk = &row.desk;
        let win = windows_members(desk);
        let got = [
            windows_today(desk),
            plan_with(desk, &win, WINDOWS_RESTORES, windows_origin),
            mac_today(desk),
            plan_with(desk, &mac_members(desk), false, MAC_ORIGIN_IS_PRIMARY),
        ];
        assert!(
            !origin_taken(desk, &[]) || origin_taken(desk, &got[1]),
            "{}: the plan leaves a display at the origin",
            row.label
        );
        let want = [row.windows[0], row.windows[1], row.mac[0], row.mac[1]];
        assert_eq!(got, want.map(<[_]>::to_vec), "{}", row.label);
        assert_eq!(
            plan_with(desk, &win, true, windows_origin),
            row.windows_restoring.unwrap_or(row.windows[1]),
            "{}: Windows brings a known display back",
            row.label
        );
        assert_ne!(row.windows_restoring, Some(row.windows[1]), "{}", row.label);
        assert_eq!(
            row.verdict.is_some(),
            on_glass(desk, row.windows[0]) != row.windows[1],
            "{}: a verdict exactly when what Windows did differs from the plan",
            row.label
        );
    }
}
