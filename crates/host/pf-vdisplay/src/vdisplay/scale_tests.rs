//! Each compositor's scale order, pinned as data: the scale the host asks a new display's
//! compositor for, from what a create knows. `None` leaves the scale the compositor shows.
//!
//! `scale_rows` hands each row to that compositor's own function through an adapter built where
//! the backend builds: the Linux rows run on Linux, the Windows rows on Windows, the macOS rows
//! on a Mac. An adapter only passes arguments; a rule an answer needs lives in the backend's
//! function. A row that pins an accident or a decision says which in its verdict.
//!
//! `predict_rows` puts the scale an arrangement pass keeps room for, before a screen is built,
//! beside the scale a fresh create settles at: nothing saved, no operator's scale, the output
//! shown at 1, then the backend's own snap.

use crate::{Compositor, DisplayKind, VirtualDisplay};

const KWIN: DisplayKind = DisplayKind::Own(Compositor::Kwin);
const MUTTER: DisplayKind = DisplayKind::Own(Compositor::Mutter);
const HYPRLAND: DisplayKind = DisplayKind::Own(Compositor::Hyprland);
const NIRI: DisplayKind = DisplayKind::Own(Compositor::Niri);
const SWAY: DisplayKind = DisplayKind::Own(Compositor::Wlroots);
const MANGO: DisplayKind = DisplayKind::Own(Compositor::Mango);
const UMBRIEL: DisplayKind = DisplayKind::Own(Compositor::Umbriel);
const GAMESCOPE: DisplayKind = DisplayKind::Own(Compositor::Gamescope);
const WINDOWS: DisplayKind = DisplayKind::Own(Compositor::Windows);
const MIRROR: DisplayKind = DisplayKind::Mirror(Compositor::Kwin);
#[cfg(target_os = "macos")]
const MACOS: DisplayKind = DisplayKind::Own(Compositor::MacOs);

const FHD: (u32, u32) = (1920, 1080);
const UHD: (u32, u32) = (3840, 2160);
const LAPTOP: (u32, u32) = (2560, 1600);
/// 27-inch glass: 4K on it fits at 1.5.
const INCH_27: Option<(u16, u16)> = Some((598, 336));
/// A 13-inch laptop's glass: its 2560x1600 fits at 1.75.
const INCH_13: Option<(u16, u16)> = Some((286, 179));
const INCH_32: Option<(u16, u16)> = Some((708, 398));

/// What a create knows when it picks a scale.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Copy)]
struct Given {
    /// The display's size in pixels.
    px: (u32, u32),
    /// The picture's size on the client's glass, in millimetres.
    mm: Option<(u16, u16)>,
    /// The whole monitor the picture is on, in millimetres. macOS reads it.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    monitor_mm: Option<(u16, u16)>,
    /// The scale the operator set for the device.
    operators: Option<f64>,
    /// The scale saved in the scale map under this display's key.
    saved: Option<f64>,
    /// The scale the compositor shows the output at. `None`: the read failed.
    shown: Option<f64>,
    /// KWin: the scale the host set last on any KWin output.
    last: Option<f64>,
    /// KWin: whether other outputs of ours exist. `None`: the read failed.
    others: Option<bool>,
    /// KWin: whether two outputs of ours were ever seen together.
    apart: bool,
}

const NOTHING: Given = Given {
    px: FHD,
    mm: None,
    monitor_mm: None,
    operators: None,
    saved: None,
    shown: None,
    last: None,
    others: None,
    apart: false,
};
/// A fresh output, shown at 1 and alone, on glass where it fits at 1.5.
const GLASS: Given = Given {
    px: UHD,
    mm: INCH_27,
    shown: Some(1.0),
    others: Some(false),
    ..NOTHING
};
const OPERATORS: Given = Given {
    operators: Some(2.0),
    shown: Some(1.0),
    others: Some(false),
    ..NOTHING
};
const SAVED: Given = Given {
    saved: Some(1.25),
    shown: Some(1.0),
    others: Some(false),
    ..NOTHING
};
const SHOWN: Given = Given {
    shown: Some(1.25),
    ..GLASS
};
const ALL: Given = Given {
    monitor_mm: INCH_32,
    operators: Some(2.0),
    saved: Some(1.25),
    shown: Some(1.25),
    last: Some(1.25),
    ..GLASS
};

const ORDERS_DIFFER: &str = "accident: on Mutter a scale set in the desktop beats the \
                             operator's, on niri the operator's beats a scale from niri's \
                             config; both kept";
const OVERWRITES: &str = "accident: Hyprland sets its scale over one its config gave";
const REAPPLIES: &str = "wanted: a rebuild applies the operator's scale again over any shown scale";

struct Row {
    kind: DisplayKind,
    label: &'static str,
    given: Given,
    /// The scale the host asks the compositor for. `None` leaves the one shown.
    want: Option<f64>,
    verdict: Option<&'static str>,
}

const fn row(kind: DisplayKind, label: &'static str, given: Given, want: Option<f64>) -> Row {
    Row {
        kind,
        label,
        given,
        want,
        verdict: None,
    }
}

impl Row {
    const fn because(self, verdict: &'static str) -> Row {
        Row {
            verdict: Some(verdict),
            ..self
        }
    }
}

const ROWS: &[Row] = &[
    row(KWIN, "nothing known", NOTHING, None),
    row(KWIN, "glass only", GLASS, Some(1.5)),
    row(KWIN, "operator's only", OPERATORS, None),
    row(KWIN, "saved only, shown at 1 by the player", SAVED, None),
    row(KWIN, "shown not 1", SHOWN, None),
    row(KWIN, "all at once", ALL, Some(1.5)),
    row(
        KWIN,
        "a scale the player set stays",
        Given {
            saved: Some(1.5),
            last: Some(1.5),
            shown: Some(2.0),
            ..GLASS
        },
        None,
    ),
    row(
        KWIN,
        "the host's own scale follows new glass",
        Given {
            px: LAPTOP,
            mm: INCH_13,
            saved: Some(1.5),
            shown: Some(1.5),
            ..GLASS
        },
        Some(1.75),
    ),
    row(
        KWIN,
        "the host's own scale goes back to 1 with no glass",
        Given {
            saved: Some(1.5),
            shown: Some(1.5),
            others: Some(false),
            ..NOTHING
        },
        Some(1.0),
    ),
    row(
        KWIN,
        "the host's own scale already fits",
        Given {
            saved: Some(1.5),
            shown: Some(1.5),
            ..GLASS
        },
        None,
    ),
    row(
        KWIN,
        "the last scale counts on a lone output",
        Given {
            last: Some(1.25),
            shown: Some(1.25),
            ..GLASS
        },
        Some(1.5),
    ),
    row(
        KWIN,
        "the last scale beside another output of ours",
        Given {
            last: Some(1.25),
            shown: Some(1.25),
            others: Some(true),
            ..GLASS
        },
        None,
    ),
    row(
        KWIN,
        "the last scale once two were seen together",
        Given {
            last: Some(1.25),
            shown: Some(1.25),
            apart: true,
            ..GLASS
        },
        None,
    ),
    row(
        KWIN,
        "the last scale with the other outputs unread",
        Given {
            last: Some(1.25),
            shown: Some(1.25),
            others: None,
            ..GLASS
        },
        None,
    ),
    row(MUTTER, "nothing known", NOTHING, None),
    row(MUTTER, "glass only", GLASS, Some(1.5)),
    row(MUTTER, "operator's only", OPERATORS, Some(2.0)),
    row(MUTTER, "saved only", SAVED, Some(1.25)),
    row(MUTTER, "shown not 1", SHOWN, Some(1.5)),
    row(MUTTER, "all at once", ALL, Some(1.25)).because(ORDERS_DIFFER),
    row(
        MUTTER,
        "the operator's over the glass",
        Given {
            operators: Some(2.0),
            ..GLASS
        },
        Some(2.0),
    ),
    row(HYPRLAND, "nothing known", NOTHING, Some(1.0)),
    row(HYPRLAND, "glass only", GLASS, Some(1.5)),
    row(HYPRLAND, "operator's only", OPERATORS, Some(1.0)),
    row(HYPRLAND, "saved only", SAVED, Some(1.0)),
    row(HYPRLAND, "shown not 1", SHOWN, Some(1.5)).because(OVERWRITES),
    row(HYPRLAND, "all at once", ALL, Some(1.5)).because(OVERWRITES),
    row(
        HYPRLAND,
        "a size the snap moves",
        Given {
            px: LAPTOP,
            mm: INCH_13,
            ..GLASS
        },
        Some(200.0 / 120.0),
    ),
    row(NIRI, "nothing known", NOTHING, None),
    row(NIRI, "glass only", GLASS, Some(1.5)),
    row(NIRI, "operator's only", OPERATORS, Some(2.0)),
    row(NIRI, "saved only", SAVED, None),
    row(NIRI, "shown not 1", SHOWN, None),
    row(NIRI, "all at once", ALL, Some(2.0)).because(ORDERS_DIFFER),
    row(
        NIRI,
        "glass, shown unread",
        Given {
            shown: None,
            ..GLASS
        },
        None,
    ),
    row(
        NIRI,
        "a rebuild over a scale set by hand",
        Given {
            shown: Some(1.5),
            ..OPERATORS
        },
        Some(2.0),
    )
    .because(REAPPLIES),
    row(SWAY, "nothing known", NOTHING, None),
    row(SWAY, "glass only", GLASS, Some(1.5)),
    row(SWAY, "operator's only", OPERATORS, None),
    row(SWAY, "saved only", SAVED, None),
    row(SWAY, "shown not 1", SHOWN, None),
    row(SWAY, "all at once", ALL, None),
    row(
        SWAY,
        "glass, shown unread",
        Given {
            shown: None,
            ..GLASS
        },
        None,
    ),
    row(MANGO, "nothing known", NOTHING, None),
    row(MANGO, "glass only", GLASS, None),
    row(MANGO, "operator's only", OPERATORS, None),
    row(MANGO, "saved only", SAVED, None),
    row(MANGO, "shown not 1", SHOWN, None),
    row(MANGO, "all at once", ALL, None),
    row(UMBRIEL, "nothing known", NOTHING, None),
    row(UMBRIEL, "glass only", GLASS, None),
    row(UMBRIEL, "operator's only", OPERATORS, None),
    row(UMBRIEL, "saved only", SAVED, None),
    row(UMBRIEL, "shown not 1", SHOWN, None),
    row(UMBRIEL, "all at once", ALL, None),
    row(GAMESCOPE, "nothing known", NOTHING, None),
    row(GAMESCOPE, "glass only", GLASS, None),
    row(GAMESCOPE, "operator's only", OPERATORS, None),
    row(GAMESCOPE, "saved only", SAVED, None),
    row(GAMESCOPE, "shown not 1", SHOWN, None),
    row(GAMESCOPE, "all at once", ALL, None),
    row(MIRROR, "nothing known", NOTHING, None),
    row(MIRROR, "glass only", GLASS, None),
    row(MIRROR, "operator's only", OPERATORS, None),
    row(MIRROR, "saved only", SAVED, None),
    row(MIRROR, "shown not 1", SHOWN, None),
    row(MIRROR, "all at once", ALL, None),
    row(WINDOWS, "nothing known", NOTHING, None),
    row(WINDOWS, "glass only", GLASS, None),
    row(WINDOWS, "operator's only", OPERATORS, None),
    row(WINDOWS, "saved only", SAVED, Some(1.25)),
    row(WINDOWS, "shown not 1", SHOWN, None),
    row(WINDOWS, "all at once", ALL, Some(1.25)),
    row(
        WINDOWS,
        "a saved scale in whole percent",
        Given {
            saved: Some(1.337),
            ..NOTHING
        },
        Some(1.34),
    ),
];

#[cfg(target_os = "macos")]
const MACOS_ROWS: &[Row] = &[
    row(MACOS, "nothing known", NOTHING, Some(1.0)),
    row(MACOS, "glass only", GLASS, Some(2.0)),
    row(MACOS, "operator's only", OPERATORS, Some(1.0)),
    row(MACOS, "saved only", SAVED, Some(1.0)),
    row(MACOS, "shown not 1", SHOWN, Some(2.0)),
    row(MACOS, "all at once", ALL, Some(2.0)),
    row(
        MACOS,
        "a window on a 32-inch 4K takes its monitor's",
        Given {
            px: (2400, 1350),
            mm: Some((443, 249)),
            monitor_mm: INCH_32,
            ..NOTHING
        },
        Some(2.0),
    ),
    row(
        MACOS,
        "27-inch 1440p",
        Given {
            px: (2560, 1440),
            mm: INCH_27,
            ..NOTHING
        },
        Some(1.0),
    ),
];
#[cfg(not(target_os = "macos"))]
const MACOS_ROWS: &[Row] = &[];

#[test]
fn scale_rows() {
    let mut ran = 0;
    for row in ROWS.iter().chain(MACOS_ROWS) {
        let Some(asked) = asked(row.kind, &row.given) else {
            continue;
        };
        ran += 1;
        let (kind, label, verdict) = (row.kind, row.label, row.verdict.unwrap_or("-"));
        assert_eq!(asked, row.want, "{kind:?}, {label} ({verdict})");
    }
    assert!(ran > 0, "no backend of this OS has a row");
}

/// What the host asks `kind`'s compositor for, by that backend's own function. `None` where
/// that backend is not built.
fn asked(kind: DisplayKind, given: &Given) -> Option<Option<f64>> {
    let DisplayKind::Own(compositor) = kind else {
        return Some(None);
    };
    match compositor {
        #[cfg(target_os = "linux")]
        Compositor::Kwin => {
            let last = crate::kwin::last_for(given.others, given.apart, given.last);
            let fits = fits(given);
            let at = given.shown;
            Some(at.and_then(|at| crate::kwin::scale_to_set(at, given.saved, last, fits)))
        }
        #[cfg(target_os = "linux")]
        Compositor::Mutter => Some(crate::mutter::scale_to_set(
            given.saved,
            given.operators,
            fits(given),
        )),
        #[cfg(target_os = "linux")]
        Compositor::Hyprland => {
            let mode = crate::Mode {
                width: given.px.0,
                height: given.px.1,
                refresh_hz: 0,
                refresh_mhz: 0,
            };
            Some(Some(crate::hyprland::clean_scale(fits(given), mode)))
        }
        #[cfg(target_os = "linux")]
        Compositor::Niri => Some(crate::niri::scale_to_set(
            given.operators,
            given.shown,
            fits(given),
        )),
        #[cfg(target_os = "linux")]
        Compositor::Wlroots => Some(crate::wlroots::scale_to_set(given.shown, fits(given))),
        // Their create sets no scale.
        #[cfg(target_os = "linux")]
        Compositor::Mango | Compositor::Umbriel | Compositor::Gamescope => Some(None),
        #[cfg(target_os = "windows")]
        Compositor::Windows => {
            let percent = crate::manager::percent_to_set(given.saved);
            Some(percent.map(|p| f64::from(p) / 100.0))
        }
        #[cfg(target_os = "macos")]
        Compositor::MacOs => {
            let glass = crate::panel_scale::Glass {
                picture: given.mm,
                monitor: given.monitor_mm,
            };
            let backing = crate::panel_scale::backing_for_panel(given.px, glass);
            Some(Some(f64::from(backing)))
        }
        _ => None,
    }
}

/// The panel rule on the row's size and glass, as each Linux create calls it.
#[cfg(target_os = "linux")]
fn fits(given: &Given) -> Option<f64> {
    crate::panel_scale::for_panel(given.px, given.mm)
}

/// The arrangement's room for a screen still to build, beside a fresh create's scale.
struct Predict {
    kind: DisplayKind,
    px: (u32, u32),
    mm: Option<(u16, u16)>,
    /// `start_scale`: the scale the pass keeps room for.
    predicted: f64,
    /// The scale a fresh create settles at.
    settled: f64,
    /// Why the two differ, where they do.
    verdict: Option<&'static str>,
}

const fn predict(
    kind: DisplayKind,
    px: (u32, u32),
    mm: Option<(u16, u16)>,
    predicted: f64,
    settled: f64,
) -> Predict {
    Predict {
        kind,
        px,
        mm,
        predicted,
        settled,
        verdict: None,
    }
}

impl Predict {
    const fn because(self, verdict: &'static str) -> Predict {
        Predict {
            verdict: Some(verdict),
            ..self
        }
    }
}

const SNAP_LEFT_OUT: &str = "accident, harmless: the room kept leaves Mutter's snap out, a \
                             logical pixel or two";

/// A Mutter row settles at Mutter's snap: under the `primary` and `exclusive` topologies the host
/// applies the monitor config itself, and the snap picks the scale it applies.
const PREDICT_ROWS: &[Predict] = &[
    predict(KWIN, FHD, None, 1.0, 1.0),
    predict(KWIN, UHD, INCH_27, 1.5, 1.5),
    predict(KWIN, LAPTOP, INCH_13, 1.75, 1.75),
    predict(MUTTER, FHD, None, 1.0, 1.0),
    predict(MUTTER, UHD, INCH_27, 1.5, 1.5),
    predict(MUTTER, LAPTOP, INCH_13, 1.75, 2560.0 / 1464.0).because(SNAP_LEFT_OUT),
    predict(HYPRLAND, FHD, None, 1.0, 1.0),
    predict(HYPRLAND, UHD, INCH_27, 1.5, 1.5),
    predict(HYPRLAND, LAPTOP, INCH_13, 200.0 / 120.0, 200.0 / 120.0),
    predict(NIRI, FHD, None, 1.0, 1.0),
    predict(NIRI, UHD, INCH_27, 1.5, 1.5),
    predict(NIRI, LAPTOP, INCH_13, 1.75, 1.75),
    predict(SWAY, FHD, None, 1.0, 1.0),
    predict(SWAY, UHD, INCH_27, 1.5, 1.5),
    predict(SWAY, LAPTOP, INCH_13, 1.75, 1.75),
    predict(MANGO, FHD, None, 1.0, 1.0),
    predict(MANGO, UHD, INCH_27, 1.0, 1.0),
    predict(MANGO, LAPTOP, INCH_13, 1.0, 1.0),
    predict(UMBRIEL, FHD, None, 1.0, 1.0),
    predict(UMBRIEL, UHD, INCH_27, 1.0, 1.0),
    predict(UMBRIEL, LAPTOP, INCH_13, 1.0, 1.0),
    predict(GAMESCOPE, FHD, None, 1.0, 1.0),
    predict(GAMESCOPE, UHD, INCH_27, 1.0, 1.0),
    predict(GAMESCOPE, LAPTOP, INCH_13, 1.0, 1.0),
    predict(MIRROR, FHD, None, 1.0, 1.0),
    predict(MIRROR, UHD, INCH_27, 1.0, 1.0),
    predict(MIRROR, LAPTOP, INCH_13, 1.0, 1.0),
    predict(WINDOWS, FHD, None, 1.0, 1.0),
    predict(WINDOWS, UHD, INCH_27, 1.0, 1.0),
    predict(WINDOWS, LAPTOP, INCH_13, 1.0, 1.0),
];

#[cfg(target_os = "macos")]
const NEVER_READ: &str = "never read: no arrangement pass runs on macOS";

#[cfg(target_os = "macos")]
const MACOS_PREDICT_ROWS: &[Predict] = &[
    predict(MACOS, FHD, None, 1.0, 1.0),
    predict(MACOS, UHD, INCH_27, 1.0, 2.0).because(NEVER_READ),
    predict(MACOS, LAPTOP, INCH_13, 1.0, 2.0).because(NEVER_READ),
];
#[cfg(not(target_os = "macos"))]
const MACOS_PREDICT_ROWS: &[Predict] = &[];

#[test]
fn predict_rows() {
    let mut ran = 0;
    for row in PREDICT_ROWS.iter().chain(MACOS_PREDICT_ROWS) {
        let (kind, px, mm) = (row.kind, row.px, row.mm);
        let (Some(predicted), Some(settled)) = (start_scale(kind, px, mm), settled(kind, px, mm))
        else {
            continue;
        };
        ran += 1;
        let at = format!("{kind:?}, {px:?} on {mm:?}");
        assert_eq!((predicted, settled), (row.predicted, row.settled), "{at}");
        let differ = predicted != settled;
        assert_eq!(
            row.verdict.is_some(),
            differ,
            "{at}: a verdict where they differ"
        );
    }
    assert!(ran > 0, "no backend of this OS has a row");
}

/// `kind`'s own `start_scale`. `None` where that backend is not built.
fn start_scale(kind: DisplayKind, px: (u32, u32), mm: Option<(u16, u16)>) -> Option<f64> {
    let vd: Box<dyn VirtualDisplay> = match kind {
        DisplayKind::Mirror(c) => {
            Box::new(crate::mirror::MirrorDisplay::new(c, "DP-1".into()).ok()?)
        }
        // The Windows backend answers the trait's default, and its constructor needs the driver.
        DisplayKind::Own(Compositor::Windows) => {
            Box::new(crate::fake::FakeDisplay::new("pf-vdisplay"))
        }
        #[cfg(target_os = "macos")]
        DisplayKind::Own(Compositor::MacOs) => Box::<crate::macos::OwnScreen>::default(),
        #[cfg(target_os = "linux")]
        DisplayKind::Own(c) => crate::backend(c).ok()?,
        #[cfg(not(target_os = "linux"))]
        DisplayKind::Own(_) => return None,
    };
    Some(vd.start_scale(px, mm))
}

/// The scale a fresh create of `kind` settles at: what it asks for, then its snap, else the 1
/// it shows. `None` where that backend is not built.
fn settled(kind: DisplayKind, px: (u32, u32), mm: Option<(u16, u16)>) -> Option<f64> {
    let fresh = Given {
        px,
        mm,
        shown: Some(1.0),
        others: Some(false),
        ..NOTHING
    };
    let asked = asked(kind, &fresh)?;
    #[cfg(target_os = "linux")]
    let asked = if kind == MUTTER {
        asked.map(|scale| crate::mutter::snap_integral_scale(scale, px.0, px.1))
    } else {
        asked
    };
    asked.or(fresh.shown)
}
