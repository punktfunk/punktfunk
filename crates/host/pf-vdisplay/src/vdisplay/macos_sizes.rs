//! The sizes a macOS virtual display offers in System Settings, as a monitor does: smaller
//! text at more desktop, larger text at less. The stream keeps its own size at each of them,
//! since capture scales the display to it.
//!
//! macOS draws a scaled size at two pixels to a point and scales the result, so 150 % of a
//! 2560x1600 picture is a 1707x1067 point desktop drawn at 3414x2134.

/// The scales offered beside the display's own: 1 draws a pixel to a point, the rest two.
const SCALES: [f64; 7] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];
/// The fewest points an offered desktop keeps, long side then short: the least macOS makes a
/// default.
const ROOMY: (u32, u32) = (800, 450);

/// One size of a display: its desktop in points, and the pixels that desktop is drawn at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Size {
    pub pixels: (u32, u32),
    pub points: (u32, u32),
}

impl Size {
    /// A desktop of `points` drawn at two pixels to a point.
    fn sharp(points: (u32, u32)) -> Size {
        Size {
            pixels: (points.0 * 2, points.1 * 2),
            points,
        }
    }
}

/// What one display offers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sizes {
    /// The size the display has without a choice: the picture's pixels, one or two to a point.
    pub native: Size,
    /// The size macOS brings the display up at and names the default.
    pub preferred: Size,
    pub others: Vec<Size>,
    /// The size to put the display at once it is up.
    pub start: Size,
}

impl Sizes {
    /// The one size of a `px` picture at `backing` pixels to a point.
    pub(crate) fn one(px: (u32, u32), backing: u32) -> Sizes {
        let native = Size {
            pixels: px,
            points: (px.0 / backing, px.1 / backing),
        };
        Sizes {
            native,
            preferred: native,
            others: Vec::new(),
            start: native,
        }
    }

    /// The sizes of a `px` picture that macOS draws at `backing` pixels to a point by default,
    /// starting at the one nearest `scale` picture pixels to a point.
    ///
    /// macOS lists sharp sizes only beside a sharp preferred one. So a display of one pixel to
    /// a point prefers its own desktop drawn sharp, and starts at the plain one: the points
    /// stay, and no window moves.
    pub(crate) fn offered(px: (u32, u32), backing: u32, scale: f64) -> Sizes {
        let one = Sizes::one(px, backing);
        let plain = Size {
            pixels: px,
            points: px,
        };
        let at = |scale: f64| {
            let side = |px: u32| (f64::from(px) / scale).round() as u32;
            (side(px.0), side(px.1))
        };
        let roomy = |(w, h): (u32, u32)| w.max(h) >= ROOMY.0 && w.min(h) >= ROOMY.1;
        let mut others: Vec<Size> = (SCALES.into_iter())
            .map(|s| if s == 1.0 { plain } else { Size::sharp(at(s)) })
            .filter(|s| *s != one.native && roomy(s.points))
            .collect();
        let off = |s: &Size| (f64::from(px.0) / f64::from(s.points.0) - scale).abs();
        let start = (others.iter().chain([&one.native]))
            .min_by(|a, b| off(a).total_cmp(&off(b)))
            .copied()
            .unwrap_or(one.native);
        let preferred = Size::sharp(one.native.points);
        others.retain(|s| *s != preferred);
        Sizes {
            preferred,
            others,
            start,
            ..one
        }
    }

    /// The same sizes for a display that changes while windows are on it: it passes through no
    /// desktop but the one it ends at.
    pub(crate) fn in_place(self) -> Sizes {
        if self.others.is_empty() {
            return self;
        }
        let preferred = Size::sharp(self.start.points);
        let mut others = self.others;
        others.retain(|s| *s != preferred);
        Sizes {
            preferred,
            others,
            ..self
        }
    }

    /// Whether the display offers a desktop of `points`.
    pub(crate) fn offers(&self, points: (u32, u32)) -> bool {
        ([&self.native, &self.preferred].into_iter())
            .chain(&self.others)
            .any(|s| s.points == points)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLET: (u32, u32) = (2560, 1600);

    /// A dense tablet keeps its default and offers 100 % and 150 % beside it.
    #[test]
    fn a_dense_picture_offers_more_and_less_desktop() {
        let sizes = Sizes::offered(TABLET, 2, 2.0);
        assert_eq!(sizes.native, Size::sharp((1280, 800)));
        assert_eq!(sizes.preferred, sizes.native);
        assert_eq!(sizes.start, sizes.native);
        let plain = Size {
            pixels: TABLET,
            points: TABLET,
        };
        assert!(sizes.others.contains(&plain));
        assert!(sizes.others.contains(&Size::sharp((1707, 1067))));
        assert!(!sizes.others.contains(&sizes.native));
    }

    /// A plain display starts at one pixel to a point, on the points it comes up at.
    #[test]
    fn a_plain_picture_starts_plain_on_the_preferred_points() {
        let sizes = Sizes::offered((1920, 1080), 1, 1.0);
        assert_eq!(sizes.start.pixels, (1920, 1080));
        assert_eq!(sizes.start.points, (1920, 1080));
        assert_eq!(sizes.preferred, Size::sharp((1920, 1080)));
        assert!(sizes.others.contains(&Size::sharp((1280, 720))));
    }

    /// A remembered scale picks the size nearest to it, and a change in place comes up on it.
    #[test]
    fn a_remembered_scale_starts_at_the_nearest_size() {
        let start = |scale| Sizes::offered(TABLET, 2, scale).start;
        assert_eq!(start(1.5), Size::sharp((1707, 1067)));
        assert_eq!(start(1.0).pixels, TABLET);
        assert_eq!(start(0.5).points, TABLET);
        assert_eq!(start(9.0), Size::sharp((853, 533)), "the largest text");
        let sizes = Sizes::offered(TABLET, 2, 1.0).in_place();
        assert_eq!(sizes.preferred, Size::sharp(TABLET));
        assert_eq!(sizes.start.pixels, TABLET);
        assert!(sizes.offers((1280, 800)) && sizes.offers((1707, 1067)));
        assert!(!sizes.offers((1920, 1080)));
    }

    /// A small screen offers only desktops macOS would make a default, and keeps its own.
    #[test]
    fn a_small_picture_keeps_its_own_size() {
        let phone = Sizes::offered((1320, 2868), 2, 2.0);
        assert_eq!(phone.start.points, (660, 1434));
        assert!(phone.others.iter().all(|s| s.points.0 >= 450));
        let tiny = Sizes::offered((640, 480), 1, 1.0);
        assert_eq!(tiny.start.pixels, (640, 480));
        assert!(tiny.others.is_empty());
    }
}
