//! Test-only check of how a screen moves. A test draws the screen in steps of a millisecond ([`DT`])
//! and hands [`Rules`] what each frame drew. They answer with what broke one:
//!
//! - Nothing jumps: no side of a thing changes its speed by more than a spring or a finger does. So
//!   a spring that gets a new goal keeps its speed.
//! - Nothing blinks, and no focus plate comes from nowhere, but with the thing that it lies on.
//! - Nothing but the end of the screen cuts a plate on its way from one scroll to another.
//! - A plate that has come to rest on a thing stays on it, wherever that thing goes.
//! - What rests stands on whole pixels.
//!
//! Under Reduce Motion a thing may change its place at once, so the first two rules look only at
//! the way across the screen, along which a row still glides.

use skia_safe::Rect;
use std::collections::BTreeMap;

/// The step between two frames, seconds.
pub(crate) const DT: f64 = 1.0 / 1000.0;

/// [`Rules::jolt`] of a plate: it goes 800 units at the most.
const PLATE_JOLT: f32 = 1.15;

/// One thing a frame drew: a name that stays its own between frames, where it is, its opacity.
pub(crate) type Drew = (String, Rect, f32);

/// What broke a rule and how, and by how much: px, or a share of its opacity.
pub(crate) type Broken = (String, f32);

/// What the rules remember of the frames before.
pub(crate) struct Rules {
    k: f32,
    reduced: bool,
    /// The most a side changes its speed by from one frame to the next, design units a frame. At
    /// least 0.3: a spring takes the last quarter of a unit at once.
    pub(crate) jolt: f32,
    was: [BTreeMap<String, (Rect, f32)>; 2],
    /// What the plate has come to rest on.
    rests: Option<String>,
}

impl Rules {
    pub(crate) fn new(k: f64, reduced: bool, jolt: f32) -> Rules {
        Rules {
            k: k as f32,
            reduced,
            jolt,
            was: Default::default(),
            rests: None,
        }
    }

    /// Takes what the next frame drew. The plates it adds itself: they are the ones drawn since
    /// [`crate::render::frame_begins`].
    pub(crate) fn frame(&mut self, drew: impl IntoIterator<Item = Drew>) -> Vec<Broken> {
        let mut now: BTreeMap<_, _> = (drew.into_iter())
            .map(|(name, rect, opacity)| (name, (rect, opacity)))
            .collect();
        for p in crate::render::drawn().iter().filter(|p| p.shown > 0.0) {
            now.insert(format!("plate {}", p.id), (p.rect, p.shown));
        }
        let mut broken = Vec::new();
        for p in crate::render::drawn() {
            if p.cut_on_its_way() {
                broken.push((format!("plate {} is cut on its way", p.id), p.shown));
            }
        }
        for (name, (rect, opacity)) in &now {
            let plate = name.starts_with("plate");
            let Some((last, had)) = self.was[1].get(name) else {
                let near = |(n, (r, _)): (&String, &(Rect, f32))| {
                    n.starts_with("plate").then(|| apart(*r, *rect))
                };
                let from = self.was[1].iter().filter_map(near).fold(f32::MAX, f32::min);
                // What it lies on was not to be seen before either: the two come together.
                let came = |(n, (r, _)): (&String, &(Rect, f32))| {
                    let there = self.was[1].get(n).is_some_and(|was| was.1 > 0.02);
                    !n.starts_with("plate") && !there && apart(*rect, *r) < 1.0
                };
                let alone = plate && !self.reduced && !now.iter().any(came);
                if alone && from < f32::MAX && from > 40.0 * self.k {
                    broken.push(("a plate comes from nowhere".into(), from));
                }
                continue;
            };
            if let Some((first, _)) = (self.was[0].get(name)).filter(|_| !self.reduced || !plate) {
                let [a, b, c] = [first, last, rect].map(|r| sides(*r));
                let jolt = (0..4).filter(|i| !self.reduced || i % 2 == 0);
                let jolt = most(jolt.map(|i| (c[i] - b[i]) - (b[i] - a[i])));
                // The front edge of a plate gains 0.0014 of its way in each frame.
                let most = if plate {
                    self.jolt.max(PLATE_JOLT)
                } else {
                    self.jolt
                };
                if jolt > most * self.k {
                    broken.push((format!("{name} jumps"), jolt));
                }
            }
            if !self.reduced && (opacity - had).abs() > 0.05 {
                broken.push((format!("{name} blinks"), opacity - had));
            }
        }
        self.was = [std::mem::take(&mut self.was[1]), now];
        broken
    }

    /// An input may take the plate elsewhere.
    pub(crate) fn acted(&mut self) {
        self.rests = None;
    }

    /// Whether the plate stands on `on`, what has focus, once it no longer travels (`busy`).
    pub(crate) fn plate(&mut self, on: Option<(String, Rect)>, busy: bool) -> Option<Broken> {
        let Some((name, at)) = on else {
            self.rests = None;
            return None;
        };
        let rested = self.rests.take().is_some_and(|r| r == name);
        let plates = crate::render::drawn();
        let off = plates.iter().map(|p| apart(p.rect, at));
        let off = off.fold(f32::MAX, f32::min);
        self.rests = (rested || !busy).then_some(name);
        (rested && off > 0.01).then(|| ("the plate leaves its card".into(), off))
    }

    /// Now that nothing moves, what stands off whole pixels, of the things whose name is `own`.
    pub(crate) fn rest(&self, own: impl Fn(&str) -> bool) -> Vec<Broken> {
        let own = self.was[1].iter().filter(|n| own(n.0));
        own.filter_map(|(name, (rect, _))| {
            let off = most(sides(*rect).map(|v| v - v.round()));
            (off > 0.001).then(|| (format!("{name} rests on {rect:?}"), off))
        })
        .collect()
    }
}

fn sides(r: Rect) -> [f32; 4] {
    [r.left, r.top, r.right, r.bottom]
}

fn most(by: impl IntoIterator<Item = f32>) -> f32 {
    by.into_iter().map(f32::abs).fold(0.0, f32::max)
}

/// How far the side furthest off is, px.
fn apart(a: Rect, b: Rect) -> f32 {
    most(sides(a).into_iter().zip(sides(b)).map(|(a, b)| a - b))
}
