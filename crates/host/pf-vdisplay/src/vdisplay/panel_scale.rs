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
pub(crate) fn for_panel(px: (u32, u32), mm: Option<(u16, u16)>) -> Option<f64> {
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
#[cfg(any(target_os = "macos", test))]
const MAC_POINTS_PER_INCH: f64 = 110.0;
/// macOS reads a panel no longer than this as one with no size: a phone, a handheld.
#[cfg(any(target_os = "macos", test))]
const MAC_SIZED_ABOVE_INCHES: f64 = 6.5;

/// Pixels to a point for a macOS display of `px` on a `mm` panel: 1 or 2, the default macOS
/// gives a monitor with those pixels and that size (WindowServer's mode list, macOS 27.2).
///
/// - 3840x2160 or more: 2, at any size and with none.
/// - Fewer pixels: 2 where half the density is nearer [`MAC_POINTS_PER_INCH`] than all of
///   it, which is from 147 pixels per inch up. Never for 1920x1080.
/// - Fewer pixels and no size: 1, since macOS takes 72 pixels per inch.
///
/// A panel up to [`MAC_SIZED_ABOVE_INCHES`] long has no size to macOS, so it takes 2 from a
/// fitted scale of 1.5 up ([`for_panel`]) instead. The long side stands for the width: a
/// portrait picture counts as a turned monitor.
///
/// 2 needs both sides to halve to whole points and 800x450 points of desktop, the least
/// macOS makes a default.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn backing_for_panel(px: (u32, u32), mm: Option<(u16, u16)>) -> u32 {
    let (long, short) = (px.0.max(px.1), px.0.min(px.1));
    let halves = px.0 % 2 == 0 && px.1 % 2 == 0;
    let roomy = long / 2 >= 800 && short / 2 >= 450;
    let long_inches = mm
        .filter(|&(w, h)| w > 0 && h > 0)
        .map(|(w, h)| f64::from(w.max(h)) / 25.4);
    let four_k = long >= 3840 && short >= 2160;
    let dense = match long_inches {
        Some(inches) if inches > MAC_SIZED_ABOVE_INCHES => {
            let ppi = f64::from(long) / inches;
            let halved_is_nearer =
                (ppi / 2.0 - MAC_POINTS_PER_INCH).abs() <= (ppi - MAC_POINTS_PER_INCH).abs();
            halved_is_nearer && (long, short) != (1920, 1080)
        }
        Some(_) => for_panel(px, mm).is_some_and(|scale| scale >= 1.5),
        None => false,
    };
    if (four_k || dense) && halves && roomy {
        2
    } else {
        1
    }
}

/// Whether two scales are the same setting. Compositors report a scale in 1/120 or 1/256 steps.
#[cfg(target_os = "linux")]
pub(crate) fn same(a: f64, b: f64) -> bool {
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
            assert_eq!(backing_for_panel(px, Some(mm)), want, "{px:?} on {mm:?}");
        }
    }

    /// 110 points per inch sits between 146 and 147 pixels per inch, halved or whole.
    #[test]
    fn macos_halves_a_monitor_from_147_pixels_per_inch() {
        let twenty_inches = Some((508, 286));
        assert_eq!(backing_for_panel((2920, 1642), twenty_inches), 1);
        assert_eq!(backing_for_panel((2940, 1654), twenty_inches), 2);
    }

    #[test]
    fn macos_draws_a_picture_with_no_size_as_a_monitor_with_none() {
        assert_eq!(backing_for_panel((3840, 2160), None), 2);
        assert_eq!(backing_for_panel((3840, 2160), Some((0, 336))), 2);
        assert_eq!(backing_for_panel((2560, 1440), None), 1);
        assert_eq!(backing_for_panel((2732, 2048), None), 1);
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
            assert_eq!(backing_for_panel(px, Some(mm)), want, "{px:?} on {mm:?}");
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
