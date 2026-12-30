//! The desktop scale that fits the client's glass. A Linux compositor's virtual output takes a
//! scale and no physical size, so the host works the scale out here. Windows is handed the
//! size instead and picks its own. macOS is handed the size and picks nothing from it: its
//! display mode carries the pixels to a point, [`backing_for_panel`], which answers as macOS
//! does for a monitor.
//!
//! The Linux rule is the one Mutter and niri apply to a real monitor: the picture's density
//! over the density that reads as 100 %, to the nearest quarter. A 27-inch 4K panel gets 1.5.

/// A screen with a shorter diagonal is held close: a phone, a tablet, a laptop.
const DESK_FROM_INCHES: f64 = 20.0;
/// Pixels per inch that read as 100 % on a screen held close.
const NEAR_DPI: f64 = 135.0;
/// Pixels per inch that read as 100 % at a desk, where the eye is further away.
const DESK_DPI: f64 = 110.0;
/// The fewest logical pixels a scaled desktop keeps: 800x480.
const MIN_LOGICAL_AREA: f64 = 800.0 * 480.0;

/// The scale for a `px` picture that is `mm` large on the client. `None` leaves the screen
/// at 1: the client states no size, or the picture reads right unscaled.
pub(super) fn for_panel(px: (u32, u32), mm: Option<(u16, u16)>) -> Option<f64> {
    let (w_mm, h_mm) = mm.filter(|&(w, h)| w > 0 && h > 0)?;
    let (w, h) = (f64::from(px.0), f64::from(px.1));
    let diag_inches = f64::from(w_mm).hypot(f64::from(h_mm)) / 25.4;
    let reads_as_100 = if diag_inches < DESK_FROM_INCHES {
        NEAR_DPI
    } else {
        DESK_DPI
    };
    let ideal = w.hypot(h) / diag_inches / reads_as_100;
    (4..=16)
        .map(|quarters| f64::from(quarters) / 4.0)
        .filter(|scale| w * h / (scale * scale) >= MIN_LOGICAL_AREA)
        .min_by(|a, b| (a - ideal).abs().total_cmp(&(b - ideal).abs()))
        .filter(|scale| *scale > 1.0)
}

/// Points per inch macOS aims a monitor's desktop at.
const MAC_POINTS_PER_INCH: f64 = 110.0;
/// macOS reads a panel no longer than this as one with no size: a phone, a handheld.
const MAC_SIZED_ABOVE_INCHES: f64 = 6.5;
/// A monitor worked out from whole millimetres is this far off at most.
const MM_SLACK: f64 = 0.02;

use crate::Glass;

/// The monitor a picture is part of, as macOS would meet it: the pixels it holds at the
/// picture's density, long side first, and that side's inches. A picture with no size is a
/// monitor with none.
struct Monitor {
    long: f64,
    short: f64,
    long_inches: Option<f64>,
    /// The pixels are the picture's own, not worked out from millimetres.
    exact: bool,
}

impl Monitor {
    fn around(px: (u32, u32), glass: Glass) -> Monitor {
        let (w, h) = (f64::from(px.0), f64::from(px.1));
        let sized = |mm: Option<(u16, u16)>| {
            let (w, h) = mm.filter(|&(w, h)| w > 0 && h > 0)?;
            Some((f64::from(w), f64::from(h)))
        };
        let Some(picture) = sized(glass.picture) else {
            return Monitor {
                long: w.max(h),
                short: w.min(h),
                long_inches: None,
                exact: true,
            };
        };
        // A monitor is never smaller than the picture on it.
        let monitor =
            sized(glass.monitor).map_or(picture, |m| (m.0.max(picture.0), m.1.max(picture.1)));
        let (w, h) = (w * monitor.0 / picture.0, h * monitor.1 / picture.1);
        Monitor {
            long: w.max(h),
            short: w.min(h),
            long_inches: Some(monitor.0.max(monitor.1) / 25.4),
            exact: monitor == picture,
        }
    }

    /// At least `long`x`short` pixels, less [`MM_SLACK`] where they are worked out.
    fn holds(&self, long: f64, short: f64) -> bool {
        let slack = if self.exact { 1.0 } else { 1.0 - MM_SLACK };
        self.long >= long * slack && self.short >= short * slack
    }

    fn is_full_hd(&self) -> bool {
        let slack = if self.exact { 0.0 } else { MM_SLACK };
        (self.long / 1920.0 - 1.0).abs() <= slack && (self.short / 1080.0 - 1.0).abs() <= slack
    }
}

/// Pixels to a point for a macOS display of `px` on `glass`: 1 or 2, the default macOS gives
/// the monitor the picture is part of (WindowServer's mode list, macOS 27.2). A window takes
/// what its monitor takes, a picture with no monitor size is the whole monitor.
///
/// - A monitor of 3840x2160 or more: 2, at any size and with none.
/// - Fewer pixels: 2 where half the density is nearer [`MAC_POINTS_PER_INCH`] than all of
///   it, which is from 147 pixels per inch up. Never for 1920x1080.
/// - Fewer pixels and no size: 1, since macOS takes 72 pixels per inch.
///
/// A monitor up to [`MAC_SIZED_ABOVE_INCHES`] long has no size to macOS, so its picture
/// takes 2 from a fitted scale of 1.5 up ([`for_panel`]) instead.
///
/// 2 needs both sides of the picture to halve to whole points and 800x450 points of
/// desktop, the least macOS makes a default.
pub(super) fn backing_for_panel(px: (u32, u32), glass: Glass) -> u32 {
    let halves = px.0 % 2 == 0 && px.1 % 2 == 0;
    let roomy = px.0.max(px.1) / 2 >= 800 && px.0.min(px.1) / 2 >= 450;
    let monitor = Monitor::around(px, glass);
    let dense = match monitor.long_inches {
        Some(inches) if inches > MAC_SIZED_ABOVE_INCHES => {
            let ppi = monitor.long / inches;
            let halved_is_nearer =
                (ppi / 2.0 - MAC_POINTS_PER_INCH).abs() <= (ppi - MAC_POINTS_PER_INCH).abs();
            halved_is_nearer && !monitor.is_full_hd()
        }
        Some(_) => for_panel(px, glass.picture).is_some_and(|scale| scale >= 1.5),
        None => false,
    };
    if (monitor.holds(3840.0, 2160.0) || dense) && halves && roomy {
        2
    } else {
        1
    }
}

/// The size of a picture in a browser, as this host's rule reads it. A page can't measure its
/// glass: it states the size that makes [`for_panel`] answer the page's own scale. macOS reads
/// it by [`backing_for_panel`] instead.
pub fn size_from_page(mm: Option<(u16, u16)>) -> Option<(u16, u16)> {
    if cfg!(target_os = "macos") {
        mm.map(at_a_desk)
    } else {
        mm
    }
}

/// The size that reads at [`DESK_DPI`] as `mm` does by [`for_panel`]. macOS measures all glass
/// against that density, so glass held close grows: a page at 125 % is nearer 1 than 2.
fn at_a_desk((w, h): (u16, u16)) -> (u16, u16) {
    if f64::from(w).hypot(f64::from(h)) / 25.4 >= DESK_FROM_INCHES {
        return (w, h);
    }
    let grown = |side: u16| (f64::from(side) * NEAR_DPI / DESK_DPI).round() as u16;
    (grown(w), grown(h))
}

/// Whether two scales are the same setting. Compositors report a scale in 1/120 or 1/256 steps.
pub(super) fn same(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.01
}

#[cfg(test)]
mod tests {
    use super::*;

    /// niri's table for real panels, which follows Mutter's.
    #[test]
    fn real_panels_get_the_scale_a_desktop_gives_them() {
        let cases = [
            ((65, 129), (720, 1440), 1.5), // Librem 5: 2.0 leaves too little desktop
            ((64, 142), (1080, 2400), 2.5), // Pixel 6a
            ((286, 179), (2560, 1600), 1.75), // 13-inch MacBook
            ((303, 202), (2400, 1600), 1.5), // Surface Laptop Studio
            ((290, 180), (3840, 2400), 2.5), // XPS 9320
            ((509, 286), (3840, 2160), 1.75), // 23-inch 4K
            ((598, 336), (3840, 2160), 1.5), // 27-inch 4K
            ((708, 398), (3840, 2160), 1.25), // 32-inch 4K
            ((554, 312), (3840, 2160), 1.5), // 25-inch 4K, ideal 1.60
            ((260, 170), (2736, 1824), 2.0), // Surface Pro 6
        ];
        for (mm, px, want) in cases {
            assert_eq!(for_panel(px, Some(mm)), Some(want), "{px:?} on {mm:?}");
        }
    }

    #[test]
    fn a_size_holds_while_the_mode_changes() {
        let panel = Some((598, 336));
        assert_eq!(for_panel((3840, 2160), panel), Some(1.5));
        assert_eq!(for_panel((1920, 1080), panel), None);
    }

    /// A picture that fills glass of `mm`, with no monitor stated.
    fn picture(mm: (u16, u16)) -> Glass {
        Glass {
            picture: Some(mm),
            monitor: None,
        }
    }

    /// The default macOS gives each as a monitor.
    #[test]
    fn macos_draws_a_monitor_as_macos_does() {
        let cases = [
            ((598, 336), (3840, 2160), 2),  // 27-inch 4K
            ((708, 398), (3840, 2160), 2),  // 32-inch 4K: 4K is 2 at any size
            ((1210, 680), (3840, 2160), 2), // 55-inch TV
            ((929, 392), (5120, 2160), 2),  // 40-inch 5K2K
            ((597, 336), (5120, 2880), 2),  // 27-inch 5K
            ((262, 197), (2732, 2048), 2),  // 12.9-inch iPad Pro
            ((197, 262), (2048, 2732), 2),  // the same, upright
            ((286, 179), (2560, 1600), 2),  // 13-inch MacBook
            ((344, 215), (2560, 1600), 2),  // 16-inch portable, 189 pixels per inch
            ((465, 523), (2560, 2880), 1),  // 28-inch 16:18, 140 pixels per inch
            ((598, 336), (2560, 1440), 1),  // 27-inch 1440p
            ((880, 367), (3840, 1600), 1),  // 38-inch ultrawide: too short for 4K
            ((1193, 336), (5120, 1440), 1), // 49-inch ultrawide
            ((598, 336), (1920, 1080), 1),  // 27-inch 1080p
            ((294, 165), (1920, 1080), 1),  // 13-inch 1080p: dense, but 1080p stays whole
            ((262, 197), (2731, 2048), 1),  // an odd side has no whole half
        ];
        for (mm, px, want) in cases {
            assert_eq!(backing_for_panel(px, picture(mm)), want, "{px:?} on {mm:?}");
        }
    }

    /// A window is drawn as the monitor it is on, which holds more pixels than the window.
    #[test]
    fn macos_draws_a_window_as_its_monitor() {
        // (the window's pixels and millimetres, the monitor's millimetres, pixels to a point)
        let cases = [
            ((2400, 1350), (443, 249), (708, 398), 2), // on a 32-inch 4K
            ((2560, 1440), (465, 261), (929, 392), 2), // on a 40-inch 5K2K
            ((2400, 1350), (589, 331), (941, 529), 2), // on a 43-inch 4K, 104 pixels per inch
            ((1366, 2048), (131, 197), (262, 197), 2), // half an iPad Pro, upright
            ((1600, 900), (287, 162), (344, 194), 1),  // on a 15.6-inch 1080p laptop
            ((1600, 900), (245, 138), (294, 165), 1),  // on a 13-inch 1080p: 1080p stays whole
            ((1920, 1080), (395, 222), (527, 296), 1), // on a 24-inch 1440p
            ((2560, 1440), (596, 335), (597, 336), 1), // a 27-inch 1440p, a millimetre short
            ((2560, 1440), (708, 398), (708, 398), 1), // 1440p filling a 32-inch 4K
            ((2560, 1440), (708, 398), (354, 199), 1), // a monitor smaller than its picture
        ];
        for (px, mm, monitor, want) in cases {
            let glass = Glass {
                picture: Some(mm),
                monitor: Some(monitor),
            };
            assert_eq!(
                backing_for_panel(px, glass),
                want,
                "{px:?} {mm:?} on {monitor:?}"
            );
        }
    }

    /// 110 points per inch sits between 146 and 147 pixels per inch, halved or whole.
    #[test]
    fn macos_halves_a_monitor_from_147_pixels_per_inch() {
        let twenty_inches = picture((508, 286));
        assert_eq!(backing_for_panel((2920, 1642), twenty_inches), 1);
        assert_eq!(backing_for_panel((2940, 1654), twenty_inches), 2);
    }

    #[test]
    fn macos_draws_a_picture_with_no_size_as_a_monitor_with_none() {
        let none = Glass::default();
        assert_eq!(backing_for_panel((3840, 2160), none), 2);
        assert_eq!(backing_for_panel((3840, 2160), picture((0, 336))), 2);
        assert_eq!(backing_for_panel((2560, 1440), none), 1);
        assert_eq!(backing_for_panel((2732, 2048), none), 1);
        // A monitor's size says nothing without the picture's.
        let monitor_alone = Glass {
            picture: None,
            monitor: Some((262, 197)),
        };
        assert_eq!(backing_for_panel((2732, 2048), monitor_alone), 1);
    }

    /// Glass too small for macOS to read a size from keeps the fitted scale.
    #[test]
    fn macos_draws_glass_held_close_by_the_fitted_scale() {
        let cases = [
            ((161, 74), (2868, 1320), 2),  // 6.9-inch phone
            ((64, 142), (1080, 2400), 2),  // Pixel 6a
            ((142, 64), (1920, 1080), 2),  // a 1080p picture on that phone
            ((153, 115), (1600, 1200), 2), // a window on a tablet
            ((65, 129), (720, 1440), 1),   // Librem 5: 360x720 points is too little desktop
            ((150, 94), (1280, 800), 1),   // 7-inch handheld: 640x400 points is too
        ];
        for (mm, px, want) in cases {
            assert_eq!(backing_for_panel(px, picture(mm)), want, "{px:?} on {mm:?}");
        }
    }

    /// Pixels to a point follow the page's scale, to the nearer of 1 and 2.
    #[test]
    fn macos_draws_a_page_at_the_scale_nearest_its_own() {
        // (the window's pixels, the size the page states, the page's scale, pixels to a point)
        let cases = [
            ((1920, 970), (289, 146), 1.25, 1),
            ((1920, 970), (241, 122), 1.5, 2),
            ((1920, 970), (181, 91), 2.0, 2),
            ((1920, 1200), (289, 181), 1.25, 1),
            ((2560, 1600), (321, 201), 1.5, 2),
            ((2560, 1300), (473, 240), 1.25, 1), // read at a desk already
            ((3840, 1960), (591, 302), 1.5, 2),
            ((1920, 1080), (181, 102), 2.0, 1), // 1080p stays whole
        ];
        for (px, mm, page, want) in cases {
            assert_eq!(for_panel(px, Some(mm)), Some(page), "{px:?} on {mm:?}");
            let glass = picture(at_a_desk(mm));
            assert_eq!(backing_for_panel(px, glass), want, "{px:?} at {page}");
        }
    }

    #[test]
    fn a_screen_that_needs_no_scale_gets_none() {
        assert_eq!(for_panel((3840, 2160), None), None);
        assert_eq!(for_panel((3840, 2160), Some((0, 336))), None);
        assert_eq!(for_panel((1920, 1080), Some((509, 286))), None); // 23-inch 1080p
        assert_eq!(for_panel((2560, 1440), Some((700, 390))), None); // 31.5-inch 1440p
        assert_eq!(for_panel((640, 480), Some((65, 49))), None); // too small to scale
    }
}
