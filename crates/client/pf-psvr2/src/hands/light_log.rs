//! One log line a minute for each connected controller, and one when a search for its light ended,
//! so that a rough moment can be read from the log.

use std::fmt;

use crate::light_timing::HandLight;
use crate::Side;

const EVERY_NS: i64 = 60_000_000_000;

/// What each hand's last line said.
#[derive(Default)]
pub(super) struct LightLog {
    hands: [Option<Last>; 2],
}

struct Last {
    at_ns: i64,
    light: HandLight,
    /// Exposures that placed the hand, and exposures solved.
    seen: u64,
    of: u64,
    /// The way at this connection's first line.
    first_way_ns: Option<i64>,
}

/// One line. The counts and means are of the time since the hand's last line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Line {
    side: Side,
    delay_us: Option<i64>,
    found: bool,
    steps_back: u32,
    /// Lights an exposure: with the controller flashing at its delay, and before it was found.
    lights: Option<f32>,
    dark: f32,
    /// How far [`HandLight::way_ns`] moved since this connection's first line, and since the last
    /// line. What is not the clocks' even drift is the Bluetooth link.
    way_us: Option<i64>,
    way_moved_us: Option<i64>,
    seen: u64,
    of: u64,
    /// Exposures with the controller flashing at its delay: not searched for, and not dark for the
    /// other one's search.
    lit: u32,
    /// [`HandLight::looks`].
    looks: [u32; 2],
    /// [`HandLight::moved_ns`].
    flash_moved_us: Option<i64>,
    /// [`HandLight::link_ns`].
    link_off_us: Option<i64>,
    /// [`HandLight::clock_ppm`].
    clock_ppm: f64,
}

impl LightLog {
    /// The lines due at `now_ns`. `lights`: `None` for a hand without a controller. `seen`:
    /// exposures that placed each hand so far, `of` those solved.
    pub(super) fn lines(
        &mut self,
        now_ns: i64,
        lights: [Option<HandLight>; 2],
        seen: [u64; 2],
        of: u64,
    ) -> Vec<Line> {
        let mut lines = Vec::new();
        for (i, side) in [Side::Left, Side::Right].into_iter().enumerate() {
            let Some(light) = lights[i] else {
                self.hands[i] = None;
                continue;
            };
            let seen = seen[i];
            let last = self.hands[i].get_or_insert(Last {
                at_ns: now_ns,
                light,
                seen,
                of,
                first_way_ns: None,
            });
            if now_ns - last.at_ns < EVERY_NS && light.searches == last.light.searches {
                continue;
            }
            let first_way_ns = last.first_way_ns.or(light.way_ns);
            let since = |from: Option<i64>| Some((light.way_ns? - from?) / 1000);
            let exposures = light.exposures - last.light.exposures;
            lines.push(Line {
                side,
                delay_us: light.delay_ns.map(|ns| ns / 1000),
                found: light.found,
                steps_back: light.steps_back - last.light.steps_back,
                lights: (exposures > 0)
                    .then(|| (light.lights - last.light.lights) as f32 / exposures as f32),
                dark: light.dark,
                way_us: since(first_way_ns),
                way_moved_us: since(last.light.way_ns),
                seen: seen - last.seen,
                of: of - last.of,
                lit: exposures,
                looks: [0, 1].map(|n| light.looks[n] - last.light.looks[n]),
                flash_moved_us: light.moved_ns.map(|ns| ns / 1000),
                link_off_us: light.link_ns.map(|ns| ns / 1000),
                clock_ppm: light.clock_ppm,
            });
            *last = Last {
                at_ns: now_ns,
                light,
                seen,
                of,
                first_way_ns,
            };
        }
        lines
    }
}

/// A hand in a log line.
pub(super) fn name(side: Side) -> &'static str {
    match side {
        Side::Left => "left",
        Side::Right => "right",
    }
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let us = |v: Option<i64>| v.map_or("none".into(), |v| v.to_string());
        let lights = self.lights.map_or("none".into(), |l| format!("{l:.1}"));
        write!(
            f,
            "hand={} delay_us={} found={} steps_back={} lights={lights} dark={:.1} way_us={} \
             way_moved_us={} seen={} of={}",
            name(self.side),
            us(self.delay_us),
            u8::from(self.found),
            self.steps_back,
            self.dark,
            us(self.way_us),
            us(self.way_moved_us),
            self.seen,
            self.of
        )?;
        write!(
            f,
            " lit={} flash_moved_us={} link_off_us={} clock_ppm={:.1} looks={} looks_placed={}",
            self.lit,
            us(self.flash_moved_us),
            us(self.link_off_us),
            self.clock_ppm,
            self.looks[0],
            self.looks[1]
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000_000;

    fn texts(log: &mut LightLog, at: i64, light: HandLight, seen: u64, of: u64) -> Vec<String> {
        let lines = log.lines(at, [None, Some(light)], [0, seen], of);
        lines.iter().map(Line::to_string).collect()
    }

    #[test]
    fn a_line_comes_with_each_search_that_ends_and_each_minute() {
        let mut log = LightLog::default();
        let mut l = HandLight::default();
        assert!(texts(&mut log, 0, l, 0, 100).is_empty());
        l = HandLight {
            delay_ns: Some(-1_706_400),
            found: true,
            dark: 3.12,
            searches: 1,
            way_ns: Some(-7_000_000_000),
            ..l
        };
        assert_eq!(
            texts(&mut log, 5 * S, l, 40, 400),
            ["hand=right delay_us=-1706 found=1 steps_back=0 lights=none dark=3.1 way_us=0 way_moved_us=none seen=40 of=300 lit=0 flash_moved_us=none link_off_us=none clock_ppm=0.0 looks=0 looks_placed=0"]
        );
        l = HandLight {
            delay_ns: Some(-650_333),
            lights: 412,
            exposures: 10,
            steps_back: 2,
            way_ns: Some(-6_998_940_000),
            moved_ns: Some(-758_334),
            link_ns: Some(1_204_000),
            clock_ppm: -9.46,
            looks: [29, 2],
            ..l
        };
        assert!(texts(&mut log, 64 * S, l, 1_800, 3_900).is_empty());
        assert_eq!(
            texts(&mut log, 65 * S, l, 1_844, 3_996),
            ["hand=right delay_us=-650 found=1 steps_back=2 lights=41.2 dark=3.1 way_us=1060 way_moved_us=1060 seen=1804 of=3596 lit=10 flash_moved_us=-758 link_off_us=1204 clock_ppm=-9.5 looks=29 looks_placed=2"]
        );
        assert_eq!(
            texts(&mut log, 125 * S, l, 1_844, 7_592),
            ["hand=right delay_us=-650 found=1 steps_back=0 lights=none dark=3.1 way_us=1060 way_moved_us=0 seen=0 of=3596 lit=0 flash_moved_us=-758 link_off_us=1204 clock_ppm=-9.5 looks=0 looks_placed=0"]
        );
    }

    /// A controller that comes back starts its minute and its way anew.
    #[test]
    fn a_controller_that_left_starts_a_new_minute() {
        let mut log = LightLog::default();
        let l = HandLight::default();
        assert!(texts(&mut log, 0, l, 0, 0).is_empty());
        assert!(log.lines(59 * S, [None, None], [0; 2], 0).is_empty());
        assert!(texts(&mut log, 60 * S, l, 0, 0).is_empty());
        assert_eq!(texts(&mut log, 120 * S, l, 0, 0).len(), 1);
    }
}
